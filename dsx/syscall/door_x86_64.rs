//! The way of a guest thread into the kernel's code in its own compartment, and back, on an x86-64
//! processor.
//!
//! A `syscall` lands in a few instructions of ring 0 beside the system call target. They are at the
//! same address in the process's page tables and in the kernel's, change from one to the other, and
//! put the thread's registers on its kernel stack as the kernel's `struct pt_regs` before the first
//! function of the kernel runs. The way back takes them from there.
//!
//! A touch of memory that the process does not have comes in beside them ([`Doorway::touch`]). The
//! host writes into the slot what the processor would push for an exception, and has the thread begin
//! there in ring 0. The kernel's function is the same for both and hears of a touch by its error code,
//! as a table of interrupts would bring it too. A thread that the host stopped in its own code for an
//! interrupt of the kernel's processor comes in the same way, with a code that no touch has.
//!
//! What they hold while they run:
//!
//! - No lock, and nothing that another thread has, changes. The thread's [`Slot`] and its own kernel
//!   stack are all they write to, and the one word that says where the thread is.
//! - That word says [`INSIDE`] from when the registers and the stack are in the kernel's memory until
//!   the kernel's last function has returned. Outside of that the thread has nothing of the kernel's
//!   to finish.
//! - Before it says that, the word on the kernel stack where the kernel's code notes how far it is
//!   ([`NOTE`]) is made empty. Whoever finishes the work of a thread that ended goes by it, and would
//!   take what work that is over has left there for this one's.
//! - The kernel's code leaves the compartment from the middle of its work by one function
//!   ([`Doorway::out`]), which writes every register into the kernel's memory before the word says
//!   [`OUTSIDE`]: whoever has that memory can go on from there.
//! - The way back can begin again from the kernel stack at any of its instructions, since it only
//!   reads there. So a thread that is stopped on it needs nothing undone.

use crate::x86_64::{ENTRY_PAGE, PAGE, RING0_BASE};
use std::sync::OnceLock;

/// What the word in the kernel's memory says of where a thread is: in its own code, in the kernel's
/// code in its compartment, or gone from there in the middle of the kernel's work, with its
/// registers in the kernel's memory.
pub const USER: u32 = 0;
pub const INSIDE: u32 = 1;
pub const OUTSIDE: u32 = 2;

/// The words [`Doorway::out`] writes, in this order: the registers in the order of
/// [`crate::x86_64::FRAME`] up to the flags, the address of the last page fault (CR2), and the
/// error code of an exception, which is 0 there.
pub const OUTSIDE_WORDS: usize = 20;

/// The length of the kernel's `struct pt_regs`.
pub const REGISTERS_LEN: u64 = 21 * 8;

/// The kernel's own words of what the two have in common.
const KERNELS_DOOR: &str = include_str!("../kernel/linux/arch/hosted/include/asm/door.h");

/// Where the kernel's code notes how far it is with its work, from [`Door::stack`]: a word near the end
/// of the kernel stack. The kernel says where both are.
pub(crate) const NOTE: u64 = {
    let door = KERNELS_DOOR;
    let stack = include_str!("../kernel/linux/arch/hosted/include/asm/stack.h");
    let from_end = said(stack, "HOSTED_STACK_NOTE");
    assert!(
        from_end <= said(stack, "HOSTED_STACK_WORDS"),
        "the kernel's functions use the word for the note as stack"
    );
    let below_end = said(door, "HOSTED_DOOR_STACK");
    assert!(
        from_end * 8 <= below_end,
        "the note lies where the thread's registers go"
    );
    below_end - from_end * 8
};

/// The number that `header` defines `name` as: one alone, or a sum of some.
const fn said(header: &str, name: &str) -> u64 {
    const DEFINES: &[u8] = b"#define ";
    let (header, name) = (header.as_bytes(), name.as_bytes());
    let mut line = 0;
    while line + DEFINES.len() + name.len() < header.len() {
        let mut same = 0;
        while same < DEFINES.len() && header[line + same] == DEFINES[same] {
            same += 1;
        }
        while same >= DEFINES.len()
            && same < DEFINES.len() + name.len()
            && header[line + same] == name[same - DEFINES.len()]
        {
            same += 1;
        }
        let mut at = line + same;
        if same == DEFINES.len() + name.len() && matches!(header[at], b' ' | b'\t') {
            let (mut sum, mut number, mut digits) = (0, 0, 0);
            while at < header.len() && !matches!(header[at], b'\r' | b'\n') {
                match header[at] {
                    digit @ b'0'..=b'9' => {
                        number = number * 10 + (digit - b'0') as u64;
                        digits += 1;
                    }
                    b'+' => {
                        sum += number;
                        number = 0;
                    }
                    b' ' | b'\t' | b'(' | b')' => {}
                    _ => panic!("the kernel's header has more than a sum of numbers there"),
                }
                at += 1;
            }
            assert!(digits > 0, "the kernel's header has no number there");
            return sum + number;
        }
        while line < header.len() && header[line] != b'\n' {
            line += 1;
        }
        line += 1;
    }
    panic!("the kernel's header does not define it")
}

/// Where a thread's kernel work begins. The addresses are the kernel's own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Door {
    /// The end of the thread's registers on its kernel stack: `struct pt_regs` is right below it.
    /// The kernel's functions need its last digit to be 8.
    pub stack: u64,
    /// The 32-bit word that says where the thread is.
    pub state: u64,
    /// The function the thread enters, with the address of its registers as the argument. The
    /// thread goes back to its own code when the function returns, with what the registers say then.
    /// The second argument is 0 for a call. For a touch of memory it is the processor's error code,
    /// which is never 0 for a thread's own code, and the third is the address.
    /// For a thread that was stopped for an interrupt it is the highest bit alone.
    pub enter: u64,
}

/// What the instructions need of one thread, in a page that ring 0 alone reaches, under the
/// process's tables too. GS leads to it while they run.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Slot {
    /// What `iretq` takes: where the thread goes on, with which flags and which stack, and ring 3's
    /// selectors. The stack pointer is here on every way in and out.
    pub ip: u64,
    pub cs: u64,
    pub flags: u64,
    pub sp: u64,
    pub ss: u64,
    /// Where that is for ring 0: the slot's own address.
    pub here: u64,
    pub kernel_tables: u64,
    pub user_tables: u64,
    pub stack: u64,
    pub state: u64,
    pub enter: u64,
    /// Not 0 when the thread is to leave its compartment before its own code goes on.
    pub asked: u64,
    /// Always 0: the selector that `verw` is given.
    pub none: u64,
    /// The address of the thread's own that it touched, and the processor's error code of that, for a
    /// way in that begins with a touch.
    pub address: u64,
    pub code: u64,
    pub rest: u64,
}

/// The second argument of [`Door::enter`] for a thread that was stopped in its own code, for an interrupt
/// of the kernel's processor. No error code of a page fault has the bit.
pub(crate) const INTERRUPTED: u64 = 1 << 63;

/// What [`Slot::asked`] says: somebody has the thread stop, or a touch is done with ([`Slot::code`])
/// and the host has something to do in the thread's process before its code goes on.
pub(crate) const ASKED_STOP: u64 = 1;
pub(crate) const ASKED_TOUCH: u64 = 2;
/// The kernel's code set it (`inside_x86_64.S`): a call took something of the process's memory away,
/// and no other thread's code runs, so the thread does it itself before its own code goes on.
pub(crate) const ASKED_CHANGES: u64 = said(KERNELS_DOOR, "HOSTED_ASKED_CHANGES");

/// The length of a slot, and where the slots are: in the compartment, and for ring 0.
pub(crate) const SLOT: u64 = size_of::<Slot>() as u64;
pub(crate) const SLOTS: u64 = 512 << 10;
pub(crate) const SLOTS_BASE: u64 = RING0_BASE + (1 << 30);
/// How many slots there is room for before the kernel's page tables.
pub(crate) const SLOT_COUNT: usize = ((crate::inside::TOP - SLOTS) / SLOT) as usize;
pub(crate) const SLOTS_IN_PAGE: usize = (PAGE / SLOT) as usize;

const _: () = assert!(crate::stop::PLACES <= SLOT_COUNT);
// The kernel's code writes it there.
const _: () = assert!(
    std::mem::offset_of!(Slot, asked) as u64 == said(KERNELS_DOOR, "HOSTED_SLOT_ASKED"),
    "the kernel writes elsewhere that a thread is to leave"
);
const _: () = assert!(ASKED_CHANGES & (ASKED_STOP | ASKED_TOUCH) == 0);
// What `iretq` takes begins where `here` says.
const _: () = assert!(std::mem::offset_of!(Slot, ip) == 0);

/// The flags a program can have. The others are the kernel's to change, and it never does.
pub(crate) const USER_FLAGS: u64 = 0x25_0FD5;
/// The one that always reads as 1.
pub(crate) const FLAGS_FIXED: u64 = 1 << 1;

/// Ring 3's selectors, as every thread has them.
pub(crate) const USER_CS: u64 = crate::x86_64::SELECTOR_USER_CODE as u64;
pub(crate) const USER_SS: u64 = crate::x86_64::SELECTOR_USER_DATA as u64;

/// Where the instructions are in the page of the system call target.
const AT: u64 = 0x100;
const BASE: u64 = RING0_BASE + ENTRY_PAGE + AT;

core::arch::global_asm!(
    ".section .rdata,\"dr\"",
    // The compiler may put what names them in another object file than this.
    ".globl dsx_door_begin",
    ".globl dsx_door_leave",
    ".globl dsx_door_last",
    ".globl dsx_door_last_whole",
    ".globl dsx_door_parting",
    ".globl dsx_door_left",
    ".globl dsx_door_out",
    ".globl dsx_door_gone",
    ".globl dsx_door_touch",
    ".globl dsx_door_end",
    ".balign 16",
    "dsx_door_begin:",
    // The processor changed neither the stack nor GS, and no page of the kernel's is there yet.
    "swapgs",
    "mov gs:[{sp}], rsp",
    "mov rsp, gs:[{kernel_tables}]",
    "mov cr3, rsp",
    "mov rsp, gs:[{stack}]",
    "mov qword ptr [rsp + {note}], 0",
    // `struct pt_regs`, from its end.
    "push {ss}",
    "push qword ptr gs:[{sp}]",
    "push r11",
    "push {cs}",
    "push rcx",
    "push rax",
    "push rdi",
    "push rsi",
    "push rdx",
    "push rcx",
    "push rax",
    "push r8",
    "push r9",
    "push r10",
    "push r11",
    "push rbx",
    "push rbp",
    "push r12",
    "push r13",
    "push r14",
    "push r15",
    "mov rdi, rsp",
    "mov rdx, gs:[{enter}]",
    "mov rax, gs:[{state}]",
    "mov dword ptr [rax], {inside}",
    "lea rax, [rip + dsx_door_leave]",
    "push rax",
    // Nothing the thread chose is left in a register for the kernel's code to go wrong with.
    "xor eax, eax",
    "xor ecx, ecx",
    // The second argument: it is a call, and no touch.
    "xor esi, esi",
    "xor r8d, r8d",
    "xor r9d, r9d",
    "xor r10d, r10d",
    "xor r11d, r11d",
    "xor ebx, ebx",
    "xor ebp, ebp",
    "xor r12d, r12d",
    "xor r13d, r13d",
    "xor r14d, r14d",
    "xor r15d, r15d",
    // To the function by a return, which the processor cannot foresee from what the thread did.
    "call 3f",
    "2:",
    "pause",
    "lfence",
    "jmp 2b",
    "3:",
    "mov [rsp], rdx",
    "ret",
    ".balign 16",
    "dsx_door_leave:",
    // `sysretq` takes the address from rcx and the flags from r11, and no trap or resume flag. It is
    // the shorter way for a call that leaves the rest as it was.
    "cmp qword ptr gs:[{asked}], 0",
    "jne 4f",
    "mov rcx, [rsp + 16 * 8]",
    "cmp rcx, [rsp + 11 * 8]",
    "jne 4f",
    "mov r11, [rsp + 18 * 8]",
    "cmp r11, [rsp + 6 * 8]",
    "jne 4f",
    "test r11d, 0x10100",
    "jnz 4f",
    // At an address that is not a process's it would fail in ring 0.
    "shr rcx, 47",
    "jnz 4f",
    "mov rax, gs:[{state}]",
    "mov dword ptr [rax], {user}",
    "pop r15",
    "pop r14",
    "pop r13",
    "pop r12",
    "pop rbp",
    "pop rbx",
    "pop r11",
    "pop r10",
    "pop r9",
    "pop r8",
    "pop rax",
    "pop rcx",
    "pop rdx",
    "pop rsi",
    "mov rdi, [rsp + 5 * 8]",
    "mov gs:[{sp}], rdi",
    "pop rdi",
    "mov rsp, gs:[{user_tables}]",
    "mov cr3, rsp",
    "mov rsp, gs:[{sp}]",
    // Clears what the kernel's code left in the processor's buffers, where they can be read.
    "verw word ptr gs:[{none}]",
    "swapgs",
    "dsx_door_last:",
    "sysretq",
    // `iretq` takes everything from memory: a signal's handler begins and ends this way, and so does
    // a new program.
    "4:",
    "mov rax, [rsp + 16 * 8]",
    "mov gs:[{ip}], rax",
    "mov rax, [rsp + 18 * 8]",
    "and eax, {user_flags}",
    "or eax, {flags_fixed}",
    "mov gs:[{flags}], rax",
    "mov rax, gs:[{state}]",
    "mov dword ptr [rax], {user}",
    "pop r15",
    "pop r14",
    "pop r13",
    "pop r12",
    "pop rbp",
    "pop rbx",
    "pop r11",
    "pop r10",
    "pop r9",
    "pop r8",
    "pop rax",
    "pop rcx",
    "pop rdx",
    "pop rsi",
    "mov rdi, [rsp + 5 * 8]",
    "mov gs:[{sp}], rdi",
    "pop rdi",
    // It would fail in ring 0 for an address that is not a process's too.
    "cmp qword ptr gs:[{asked}], 0",
    "jne 5f",
    "cmp dword ptr gs:[{ip} + 4], 0x7fff",
    "ja 5f",
    "mov rsp, gs:[{user_tables}]",
    "mov cr3, rsp",
    "mov rsp, gs:[{here}]",
    "verw word ptr gs:[{none}]",
    "swapgs",
    "dsx_door_last_whole:",
    "iretq",
    // The host takes the thread back to its code. GS is the thread's own from here on, so that the
    // host need not ask for it.
    "5:",
    "swapgs",
    "dsx_door_parting:",
    "hlt",
    "dsx_door_left:",
    "ud2",
    ".balign 16",
    "dsx_door_out:",
    "mov [rdi], rax",
    "mov [rdi + 1 * 8], rcx",
    "mov [rdi + 2 * 8], rdx",
    "mov [rdi + 3 * 8], rbx",
    "mov [rdi + 5 * 8], rbp",
    "mov [rdi + 6 * 8], rsi",
    "mov [rdi + 7 * 8], rdi",
    "mov [rdi + 8 * 8], r8",
    "mov [rdi + 9 * 8], r9",
    "mov [rdi + 10 * 8], r10",
    "mov [rdi + 11 * 8], r11",
    "mov [rdi + 12 * 8], r12",
    "mov [rdi + 13 * 8], r13",
    "mov [rdi + 14 * 8], r14",
    "mov [rdi + 15 * 8], r15",
    // Whoever goes on does so behind the call that got here.
    "pushfq",
    "pop qword ptr [rdi + 17 * 8]",
    "pop qword ptr [rdi + 16 * 8]",
    "mov [rdi + 4 * 8], rsp",
    "mov rax, cr2",
    "mov [rdi + 18 * 8], rax",
    "mov qword ptr [rdi + 19 * 8], 0",
    "mov rax, gs:[{state}]",
    "mov dword ptr [rax], {outside}",
    "hlt",
    "dsx_door_gone:",
    "ud2",
    // The registers are those of the thread's own code but for the instruction, the flags and the
    // segments. The stack is not used before it is the kernel's.
    ".balign 16",
    "dsx_door_touch:",
    "swapgs",
    "mov gs:[{sp}], rsp",
    "mov rsp, gs:[{kernel_tables}]",
    "mov cr3, rsp",
    "mov rsp, gs:[{stack}]",
    "mov qword ptr [rsp + {note}], 0",
    "push {ss}",
    "push qword ptr gs:[{sp}]",
    "push qword ptr gs:[{flags}]",
    "push {cs}",
    "push qword ptr gs:[{ip}]",
    // It is no call.
    "push -1",
    "push rdi",
    "push rsi",
    "push rdx",
    "push rcx",
    "push rax",
    "push r8",
    "push r9",
    "push r10",
    "push r11",
    "push rbx",
    "push rbp",
    "push r12",
    "push r13",
    "push r14",
    "push r15",
    "mov rdi, rsp",
    "mov rsi, gs:[{code}]",
    "mov rdx, gs:[{address}]",
    "mov rax, gs:[{state}]",
    "mov dword ptr [rax], {inside}",
    "lea rax, [rip + dsx_door_leave]",
    "push rax",
    "mov rax, gs:[{enter}]",
    "xor ecx, ecx",
    "xor r8d, r8d",
    "xor r9d, r9d",
    "xor r10d, r10d",
    "xor r11d, r11d",
    "xor ebx, ebx",
    "xor ebp, ebp",
    "xor r12d, r12d",
    "xor r13d, r13d",
    "xor r14d, r14d",
    "xor r15d, r15d",
    "call 7f",
    "6:",
    "pause",
    "lfence",
    "jmp 6b",
    "7:",
    "mov [rsp], rax",
    "ret",
    "dsx_door_end:",
    ".text",
    sp = const std::mem::offset_of!(Slot, sp),
    kernel_tables = const std::mem::offset_of!(Slot, kernel_tables),
    user_tables = const std::mem::offset_of!(Slot, user_tables),
    stack = const std::mem::offset_of!(Slot, stack),
    note = const NOTE,
    state = const std::mem::offset_of!(Slot, state),
    enter = const std::mem::offset_of!(Slot, enter),
    asked = const std::mem::offset_of!(Slot, asked),
    ip = const std::mem::offset_of!(Slot, ip),
    flags = const std::mem::offset_of!(Slot, flags),
    none = const std::mem::offset_of!(Slot, none),
    address = const std::mem::offset_of!(Slot, address),
    code = const std::mem::offset_of!(Slot, code),
    here = const std::mem::offset_of!(Slot, here),
    user_flags = const USER_FLAGS,
    flags_fixed = const FLAGS_FIXED,
    ss = const USER_SS,
    cs = const USER_CS,
    user = const USER,
    inside = const INSIDE,
    outside = const OUTSIDE,
);

extern "C" {
    static dsx_door_begin: u8;
    static dsx_door_leave: u8;
    static dsx_door_last: u8;
    static dsx_door_last_whole: u8;
    static dsx_door_parting: u8;
    static dsx_door_left: u8;
    static dsx_door_out: u8;
    static dsx_door_gone: u8;
    static dsx_door_touch: u8;
    static dsx_door_end: u8;
}

/// The addresses of the instructions, for ring 0.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Doorway {
    /// Where `syscall` lands.
    pub(crate) begin: u64,
    /// Where the way back begins, with the stack pointer at the thread's registers.
    pub(crate) leave: u64,
    /// The way back's last instruction: `sysretq`, with everything as the thread has it.
    pub(crate) last: u64,
    /// The last one of the way for every other thread: `iretq`, with the general registers as the
    /// thread has them and the rest in its slot.
    pub(crate) last_whole: u64,
    /// The `hlt` with which the host takes over the rest of the way back, with the general registers
    /// and GS as the thread has them.
    pub(crate) parting: u64,
    /// Behind it.
    pub(crate) left: u64,
    /// A function of the kernel's code in a compartment: it leaves the compartment, with every
    /// register written where its argument says, [`OUTSIDE_WORDS`] words of the kernel's memory.
    pub out: u64,
    /// Behind its `hlt`.
    pub(crate) gone: u64,
    /// Where a thread begins in ring 0 that touched memory it does not have, with its slot saying
    /// where it was and what it touched.
    pub(crate) touch: u64,
}

impl Doorway {
    pub fn get() -> &'static Self {
        static FOUND: OnceLock<Doorway> = OnceLock::new();
        FOUND.get_or_init(|| {
            // Only the addresses of the names are taken.
            let begin = &raw const dsx_door_begin as u64;
            let at = |name: *const u8| BASE + (name as u64 - begin);
            Doorway {
                begin: BASE,
                leave: at(&raw const dsx_door_leave),
                last: at(&raw const dsx_door_last),
                last_whole: at(&raw const dsx_door_last_whole),
                parting: at(&raw const dsx_door_parting),
                left: at(&raw const dsx_door_left),
                out: at(&raw const dsx_door_out),
                gone: at(&raw const dsx_door_gone),
                touch: at(&raw const dsx_door_touch),
            }
        })
    }

    /// Whether `at` is on the way back, where it can begin again.
    pub(crate) fn is_leaving(&self, at: u64) -> bool {
        (self.leave..self.left).contains(&at)
            && ![self.last, self.last_whole, self.parting].contains(&at)
    }
}

/// Where the segments' table is in the page of the system call target, and what is in it: nothing
/// but ring 3's two, which `iretq` looks up there. They are marked as used, so that the processor
/// writes nothing to the page.
const SEGMENTS_AT: u64 = 0x40;
const SEGMENTS: [u64; 5] = [0, 0, 0, 0x00CF_F300_0000_FFFF, 0x00AF_FB00_0000_FFFF];

/// The segments' table as bytes, and where it goes in the page of the system call target.
pub(crate) fn segments() -> (usize, Vec<u8>) {
    let bytes = SEGMENTS.iter().flat_map(|one| one.to_le_bytes()).collect();
    (SEGMENTS_AT as usize, bytes)
}

/// The address of the segments' table for ring 0, and its last byte's place: what a processor's
/// GDTR holds.
pub(crate) const SEGMENTS_REGISTER: (u64, u16) = (
    RING0_BASE + ENTRY_PAGE + SEGMENTS_AT,
    size_of::<[u64; SEGMENTS.len()]>() as u16 - 1,
);
const _: () = assert!(SEGMENTS_AT + SEGMENTS_REGISTER.1 as u64 <= AT);

/// The bytes of the instructions, and where they go in the page of the system call target.
pub(crate) fn instructions() -> (usize, &'static [u8]) {
    // SAFETY: the bytes between the two names are this program's, and never written.
    let bytes = unsafe {
        let begin = &raw const dsx_door_begin;
        let len = &raw const dsx_door_end as usize - begin as usize;
        std::slice::from_raw_parts(begin, len)
    };
    assert!(AT as usize + bytes.len() <= PAGE as usize);
    (AT as usize, bytes)
}

/// The bits of CR4 that keep ring 0 from running a process's pages, and from using them by
/// mistake, as far as this processor has them.
pub(crate) fn guards() -> u64 {
    const SMEP: (u32, u64) = (1 << 7, 1 << 20);
    const SMAP: (u32, u64) = (1 << 20, 1 << 21);
    let has = core::arch::x86_64::__cpuid_count(7, 0).ebx;
    [SMEP, SMAP]
        .iter()
        .filter(|(told, _)| has & told != 0)
        .map(|(_, guard)| guard)
        .sum()
}

/// The flags `syscall` turns off: every one that means something to the code that runs next.
pub(crate) const FLAGS_OFF: u64 = 0x25_7FD5;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::x86_64::{Reg, Value};

    #[test]
    fn x_fr2_the_way_in_is_beside_the_system_call_target_and_in_order() {
        let (at, bytes) = instructions();
        // The target's own four bytes come first.
        assert!(at >= 4 && !bytes.is_empty());
        let way = Doorway::get();
        let order = [
            way.begin,
            way.leave,
            way.last,
            way.last_whole,
            way.parting,
            way.left,
            way.out,
            way.gone,
            way.touch,
        ];
        assert!(order.is_sorted(), "{order:x?}");
        let byte = |at: u64| bytes[(at - way.begin) as usize];
        // swapgs, sysretq, iretq, and the two hlt.
        for begins in [way.begin, way.touch] {
            assert_eq!([0, 1, 2].map(|n| byte(begins + n)), [0x0F, 0x01, 0xF8]);
        }
        assert_eq!([0, 1, 2].map(|n| byte(way.last + n)), [0x48, 0x0F, 0x07]);
        assert_eq!([0, 1].map(|n| byte(way.last_whole + n)), [0x48, 0xCF]);
        assert_eq!([way.left, way.gone].map(|at| byte(at - 1)), [0xF4; 2]);
        assert_eq!(way.parting, way.left - 1);
        // GS is the thread's own again before the first of them.
        let own = [3, 2, 1].map(|n| byte(way.parting - n));
        assert_eq!(own, [0x0F, 0x01, 0xF8]);
    }

    /// `iretq` gives the thread the segments that `sysretq` and the host give it.
    #[test]
    fn x_fr1_the_segments_table_has_what_a_thread_starts_with() {
        let start = crate::x86_64::user_start(0, 0, true, 0);
        for (register, selector) in [(Reg::Cs, USER_CS), (Reg::Ss, USER_SS)] {
            let held = start.iter().find(|(one, _)| *one == register).unwrap().1;
            let Value::Segment(held) = held else { panic!() };
            assert_eq!(u64::from(held.selector), selector);
            let entry = SEGMENTS[selector as usize / 8];
            // The base is 0 and the length the longest.
            assert_eq!(entry & 0xFF0F_00FF_FFFF_FFFF, 0x000F_0000_0000_FFFF);
            assert_eq!((entry >> 40) as u16 & 0xF0FF, held.attributes);
        }
    }

    #[test]
    fn x_fr2_only_the_last_instruction_of_either_way_back_cannot_begin_again() {
        let way = Doorway::get();
        assert!(way.is_leaving(way.leave) && way.is_leaving(way.last - 1));
        assert!(way.is_leaving(way.last_whole - 1) && way.is_leaving(way.parting - 3));
        for at in [
            way.begin,
            way.last,
            way.last_whole,
            way.parting,
            way.left,
            way.out,
            way.touch,
        ] {
            assert!(!way.is_leaving(at), "{at:#x}");
        }
    }
}
