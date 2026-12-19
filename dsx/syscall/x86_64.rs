//! What an x86-64 processor needs before it runs 64-bit user code with no kernel beside it.
//!
//! A compartment holds one guest process and nothing of a kernel. The processor still wants
//! page tables and a system call target before it runs 64-bit code in ring 3, so the
//! compartment gets the smallest ones that work, and they are the same under every hypervisor:
//!
//! - Page tables for the process's addresses. The guest's kernel decides which pages a process
//!   has, and the host writes an entry for each ([`crate::tables`]). A process has the whole
//!   range of addresses a host program has, which is wider than the compartment's own (a
//!   processor may have no more than 39 bits of those), and the entries lead from any of them
//!   to where the page is in the compartment. No user address leads to the tables themselves
//!   or to the fixed pages.
//! - A system call target: two instructions in ring 0, `hlt` and `sysretq`. `hlt` leaves the
//!   compartment, which is how the call reaches the host, and `sysretq` goes back to the
//!   caller when the host resumes the thread.

use dsx_memory::Access;

/// A register of an x86-64 processor, by the name every hypervisor's interface maps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reg {
    Rax,
    Rcx,
    Rdx,
    Rbx,
    Rsp,
    Rbp,
    Rsi,
    Rdi,
    R8,
    R9,
    R10,
    R11,
    R12,
    R13,
    R14,
    R15,
    Rip,
    Rflags,
    Cr0,
    Cr3,
    Cr4,
    Efer,
    Star,
    Lstar,
    Sfmask,
    Cs,
    Ss,
    /// The base address of FS: where a thread's own data is (its thread pointer).
    FsBase,
    /// The base address of GS.
    GsBase,
    /// Which parts of the extended state the processor keeps: XCR0.
    Xcr0,
    /// The addresses of the four breakpoints the processor watches for.
    Dr0,
    Dr1,
    Dr2,
    Dr3,
    /// What the processor says of the last debug exception.
    Dr6,
    /// Which of the four breakpoints are on, and what each watches.
    Dr7,
}

/// The debug registers a thread's debugger sets, in the order the kernel gives them: the four
/// breakpoints' addresses, and which are on. A thread starts with them at 0, and has them
/// wherever it runs.
pub const DEBUG: [Reg; 5] = [Reg::Dr0, Reg::Dr1, Reg::Dr2, Reg::Dr3, Reg::Dr7];

/// What DR7 holds when no breakpoint is on: its bit 10 always reads as 1.
pub const DR7_FIXED: u64 = 1 << 10;
/// What DR6 holds before a debug exception says anything: the bits that read as 1.
pub const DR6_FIXED: u64 = 0xFFFF_0FF0;
/// The bits of DR6 that say why a debug exception came: B0 to B3, BD, BS and BT.
pub const DR6_CAUSES: u64 = 0xE00F;

/// The registers a thread's code can see and change: what the kernel saves and restores when
/// it delivers a signal or switches what a thread runs. A frame holds their values in this
/// order.
pub const FRAME: [Reg; 20] = [
    Reg::Rax,
    Reg::Rcx,
    Reg::Rdx,
    Reg::Rbx,
    Reg::Rsp,
    Reg::Rbp,
    Reg::Rsi,
    Reg::Rdi,
    Reg::R8,
    Reg::R9,
    Reg::R10,
    Reg::R11,
    Reg::R12,
    Reg::R13,
    Reg::R14,
    Reg::R15,
    Reg::Rip,
    Reg::Rflags,
    Reg::FsBase,
    Reg::GsBase,
];
/// Where the instruction pointer and the flags are in a frame.
pub const FRAME_RIP: usize = 16;
pub const FRAME_RFLAGS: usize = 17;
/// Where the bases of FS and GS are in a frame. Each thread has its own: the kernel sets them
/// when the thread asks (`arch_prctl`) or is made with its thread pointer given (`clone`).
pub const FRAME_FS_BASE: usize = 18;
pub const FRAME_GS_BASE: usize = 19;

/// The registers a system call's number and six arguments are in, in that order, and behind
/// them the one where the processor put the address of the next instruction.
pub const SYSCALL: [Reg; 8] = [
    Reg::Rax,
    Reg::Rdi,
    Reg::Rsi,
    Reg::Rdx,
    Reg::R10,
    Reg::R8,
    Reg::R9,
    Reg::Rcx,
];

/// A segment register as the processor holds it once loaded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Segment {
    pub selector: u16,
    /// Type, S, DPL, P in the low byte; AVL, L, D/B, G in bits 12 to 15.
    pub attributes: u16,
}

/// The value of a register.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Value {
    Word(u64),
    Segment(Segment),
}

/// The size of a page.
pub const PAGE: u64 = 0x1000;

/// Where the fixed pages sit: the top level page table, the table of 1 GiB pages for ring 0,
/// and the system call target. Page 0 is never attached.
pub const TOP_TABLE: u64 = 0x1000;
pub const RING0_TABLE: u64 = 0x2000;
pub const ENTRY_PAGE: u64 = 0x3000;
/// The length of the fixed pages together, from address 0.
pub const FIXED_LEN: u64 = 0x4000;
/// The page tables among the fixed pages: where they start and how long they are. The
/// processor writes to them (it treats every use of a page table as a write under second level
/// translation), so they are attached for reading and writing.
pub const TABLES: (u64, u64) = (TOP_TABLE, ENTRY_PAGE - TOP_TABLE);

/// Where the page tables for the process's addresses sit, and where the room for them ends.
pub const TABLES_AT: u64 = 1 << 30;
pub const TABLES_END: u64 = 2 << 30;
// They are behind the fixed pages, where no entry of ring 0's leads either.
const _: () = assert!(FIXED_LEN <= TABLES_AT);

/// The lowest address user code can use. Which of the first ones a process may have is the
/// guest kernel's rule (its `mmap_min_addr`), and a null pointer faults as long as it has none.
pub const USER_START: u64 = 0;

/// The address ring 0 reaches the fixed pages at: the last 512 GiB of the address space, one
/// 1 GiB page onto address 0.
pub const RING0_BASE: u64 = 0xFFFF_FF80_0000_0000;

/// The address of the system call target.
pub const SYSCALL_ENTRY: u64 = RING0_BASE + ENTRY_PAGE;
/// Where a thread stands after the target's `hlt`: the address of its `sysretq`.
pub const SYSCALL_RETURN: u64 = SYSCALL_ENTRY + 1;

/// The highest address user code can use, exclusive: 47 bits without the last page, as a
/// process on this processor has.
pub const USER_END: u64 = 0x7FFF_FFFF_F000;

const PRESENT: u64 = 1;
const WRITABLE: u64 = 1 << 1;
const USER: u64 = 1 << 2;
const ACCESSED: u64 = 1 << 5;
const DIRTY: u64 = 1 << 6;
const LARGE: u64 = 1 << 7;
const NO_EXECUTE: u64 = 1 << 63;
const ADDRESS: u64 = 0x000F_FFFF_FFFF_F000;

const SELECTOR_RING0_CODE: u16 = 0x08;
const SELECTOR_USER_DATA: u16 = 0x1B;
const SELECTOR_USER_CODE: u16 = 0x23;

const EFER_SCE: u64 = 1;
const EFER_LME: u64 = 1 << 8;
const EFER_LMA: u64 = 1 << 10;
const EFER_NXE: u64 = 1 << 11;

/// The bytes of the fixed pages, from address 0: `FIXED_LEN` of them.
pub fn fixed_pages() -> Vec<u8> {
    let mut pages = vec![0u8; FIXED_LEN as usize];
    let mut put = |at: u64, value: u64| {
        let at = at as usize;
        pages[at..at + 8].copy_from_slice(&value.to_le_bytes());
    };
    put(
        TOP_TABLE + 511 * 8,
        RING0_TABLE | PRESENT | WRITABLE | ACCESSED,
    );
    put(RING0_TABLE, PRESENT | ACCESSED | DIRTY | LARGE);
    // The same first GiB once more, writable and never run, behind the first: where ring 0
    // keeps a processor's stack when the processor itself delivers an exception
    // ([`exception_pages`]). No user address leads here either.
    put(
        RING0_TABLE + 8,
        PRESENT | WRITABLE | ACCESSED | DIRTY | LARGE | NO_EXECUTE,
    );
    // hlt; sysretq
    pages[ENTRY_PAGE as usize..ENTRY_PAGE as usize + 4].copy_from_slice(&[0xF4, 0x48, 0x0F, 0x07]);
    pages
}

/// The entry of a table above the last one that leads to the table at `table`. What the code may
/// do is in the last one's entries.
pub fn table_entry(table: u64) -> u64 {
    table | PRESENT | WRITABLE | USER | ACCESSED
}

/// The entry of a last table for the page at `page` of the compartment, which the code may use as
/// `access` says. A processor has no pages that can be written or run and not read.
pub fn page_entry(page: u64, access: Access) -> u64 {
    let mut entry = page | PRESENT | USER | ACCESSED | DIRTY;
    if access.write {
        entry |= WRITABLE;
    }
    if !access.execute {
        entry |= NO_EXECUTE;
    }
    entry
}

/// The page or the table `entry` leads to.
pub fn leads_to(entry: u64) -> u64 {
    entry & ADDRESS
}

/// Whether code that still goes by `before` reaches what it may not by `now`.
pub fn takes_away(before: u64, now: u64) -> bool {
    let moved = now & PRESENT == 0 || leads_to(before) != leads_to(now);
    moved || before & !now & WRITABLE != 0 || now & !before & NO_EXECUTE != 0
}

/// The registers a thread starts with so that it runs 64-bit code in ring 3 at `entry` with its
/// stack at `stack`. With `syscall_enabled`, `syscall` goes to the system call target; without
/// it the instruction is undefined and raises the invalid opcode exception. `features` names
/// the parts of the extended state the code may use (XCR0), as a kernel turns them on for its
/// processes.
pub fn user_start(
    entry: u64,
    stack: u64,
    syscall_enabled: bool,
    features: u64,
) -> Vec<(Reg, Value)> {
    let mut efer = EFER_LME | EFER_LMA | EFER_NXE;
    if syscall_enabled {
        efer |= EFER_SCE;
    }
    vec![
        // PE, MP, ET, NE, WP, PG
        (Reg::Cr0, Value::Word(0x8001_0033)),
        (Reg::Cr3, Value::Word(TOP_TABLE)),
        // PAE, OSFXSR, OSXMMEXCPT, OSXSAVE
        (Reg::Cr4, Value::Word(0x4_0620)),
        (Reg::Xcr0, Value::Word(features)),
        (Reg::Efer, Value::Word(efer)),
        // `syscall` loads ring 0's code selector from bits 32 to 47; `sysretq` loads user
        // selectors from bits 48 to 63 (data at +8, code at +16, both with ring 3 requested).
        (
            Reg::Star,
            Value::Word(
                ((SELECTOR_RING0_CODE as u64) << 32)
                    | (((SELECTOR_USER_DATA - 8 - 3) as u64) << 48),
            ),
        ),
        (Reg::Lstar, Value::Word(SYSCALL_ENTRY)),
        // Interrupts, direction, trap and alignment check are off inside the target.
        (Reg::Sfmask, Value::Word(0x4_0700)),
        (
            Reg::Cs,
            Value::Segment(Segment {
                selector: SELECTOR_USER_CODE,
                attributes: 0xA0FB,
            }),
        ),
        (
            Reg::Ss,
            Value::Segment(Segment {
                selector: SELECTOR_USER_DATA,
                attributes: 0xC0F3,
            }),
        ),
        (Reg::Rflags, Value::Word(0x2)),
        (Reg::Rip, Value::Word(entry)),
        (Reg::Rsp, Value::Word(stack)),
    ]
}

/// The two bytes of the `syscall` instruction.
pub const SYSCALL_INSTRUCTION: [u8; 2] = [0x0F, 0x05];
/// The one byte of the breakpoint instruction. The other form, `int 3`, has two.
pub const BREAKPOINT: u8 = 0xCC;
/// The flag that keeps an instruction from raising a debug exception twice.
pub const RESUME_FLAG: u64 = 1 << 16;

/// Where ring 0 writes: the second GiB of ring 0's addresses, onto address 0 like the first.
pub const RING0_WRITABLE: u64 = RING0_BASE + (1 << 30);

/// Where the pages sit that a processor needs when it delivers an exception itself, as one does
/// under a hypervisor that does not take each exception out of the compartment before the
/// processor sees it (KVM). An interrupt descriptor table leads every exception to a `hlt` of
/// its own in ring 0, so the exception leaves the compartment with its vector in the address
/// the thread stands at; the processor's frame of the exception is on a stack of the
/// processor's own. The pages are behind the fixed pages, below the page tables.
pub const EXCEPTIONS_AT: u64 = 0x10_0000;
// The table of 32 gates, the descriptor table its gates name, and the `hlt`s.
const IDT: u64 = 0;
const GDT: u64 = 0x200;
const HALTS: u64 = 0x400;
/// How many exception vectors there are: the processor's own, 0 to 31.
pub const VECTORS: u64 = 32;
/// Where the descriptor tables are, as ring 0 addresses them, and their limits.
pub const IDT_BASE: u64 = RING0_BASE + EXCEPTIONS_AT + IDT;
pub const IDT_LIMIT: u16 = (VECTORS * 16 - 1) as u16;
pub const GDT_BASE: u64 = RING0_BASE + EXCEPTIONS_AT + GDT;
pub const GDT_LIMIT: u16 = 5 * 8 - 1;
/// Where the `hlt` of each vector is: vector `n` at `HALTS_BASE + n`.
pub const HALTS_BASE: u64 = RING0_BASE + EXCEPTIONS_AT + HALTS;
/// Each processor's task state and stack: one piece of this length for each, behind the first
/// page. The task state is at the start of a piece and the stack ends at its end.
pub const PROCESSOR_PIECE: u64 = 0x100;
const PIECES_AT: u64 = PAGE;
/// The length of a task state.
pub const TASK_STATE_LEN: u64 = 104;
const _: () = assert!(EXCEPTIONS_AT >= FIXED_LEN && EXCEPTIONS_AT < TABLES_AT);

/// The length of the exception pages for `processors` processors.
pub fn exception_pages_len(processors: u64) -> u64 {
    (PIECES_AT + processors * PROCESSOR_PIECE).next_multiple_of(PAGE)
}

/// The vectors whose exceptions put an error code on the stack.
const WITH_CODE: u32 = 1 << 8 | 1 << 10 | 1 << 11 | 1 << 12 | 1 << 13 | 1 << 14 | 1 << 17 | 1 << 21;

/// The exception pages for `processors` processors, from [`EXCEPTIONS_AT`]: the descriptor
/// tables, the `hlt`s and each processor's task state, which names the end of its stack.
pub fn exception_pages(processors: u64) -> Vec<u8> {
    let mut pages = vec![0u8; exception_pages_len(processors) as usize];
    let mut put = |at: u64, value: u64| {
        let at = at as usize;
        pages[at..at + 8].copy_from_slice(&value.to_le_bytes());
    };
    for vector in 0..VECTORS {
        let target = HALTS_BASE + vector;
        // A breakpoint and an overflow check are instructions user code may give itself; any
        // other vector from user code by `int` is a general protection fault, as under Linux.
        let dpl = if matches!(vector, 3 | 4) { 3 } else { 0 };
        // Present, the privilege level, a 64-bit interrupt gate (14).
        let kind = (1u64 << 15) | (dpl << 13) | (0xE << 8);
        let low = (target & 0xFFFF)
            | (u64::from(SELECTOR_RING0_CODE) << 16)
            | (kind << 32)
            | (((target >> 16) & 0xFFFF) << 48);
        put(IDT + vector * 16, low);
        put(IDT + vector * 16 + 8, target >> 32);
    }
    // Null, ring 0's 64-bit code, ring 0's data, the user's data and the user's 64-bit code,
    // each marked as used already so that the processor has nothing to write to them.
    let descriptors = [
        0,
        0x00AF_9B00_0000_FFFF,
        0x00CF_9300_0000_FFFF,
        0x00CF_F300_0000_FFFF,
        0x00AF_FB00_0000_FFFF,
    ];
    for (index, descriptor) in (0..).zip(descriptors) {
        put(GDT + index * 8, descriptor);
    }
    for vector in 0..VECTORS {
        pages[(HALTS + vector) as usize] = 0xF4;
    }
    for processor in 0..processors {
        let piece = PIECES_AT + processor * PROCESSOR_PIECE;
        // The stack ring 0 starts at (RSP0), at offset 4 of a 64-bit task state.
        let top = RING0_WRITABLE + EXCEPTIONS_AT + piece + PROCESSOR_PIECE;
        let at = piece as usize + 4;
        pages[at..at + 8].copy_from_slice(&top.to_le_bytes());
        // No I/O permission map: its offset is the task state's length.
        let at = piece as usize + 102;
        pages[at..at + 2].copy_from_slice(&(TASK_STATE_LEN as u16).to_le_bytes());
    }
    pages
}

/// Where processor `index`'s task state is, as ring 0 addresses it.
pub fn task_state(index: u32) -> u64 {
    RING0_BASE + EXCEPTIONS_AT + PIECES_AT + u64::from(index) * PROCESSOR_PIECE
}

/// An exception a processor delivered itself, as its frame on the processor's stack says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Delivered {
    pub vector: u8,
    /// The error code, for the vectors that have one.
    pub code: u32,
    /// Where the user code stood, and its stack and flags.
    pub rip: u64,
    pub rsp: u64,
    pub rflags: u64,
}

/// The exception processor `index` delivered, when it stands at `at` behind one of the `hlt`s.
/// `pages` are the exception pages as the processor left them. `None` when `at` is not behind
/// one of them.
pub fn delivered(pages: &[u8], index: u32, at: u64) -> Option<Delivered> {
    let vector = at
        .checked_sub(HALTS_BASE + 1)
        .filter(|&vector| vector < VECTORS)?;
    let top = (PIECES_AT + (u64::from(index) + 1) * PROCESSOR_PIECE) as usize;
    let word = |below: usize| {
        let at = top.checked_sub(below * 8)?;
        pages
            .get(at..at + 8)
            .map(|bytes| u64::from_le_bytes(bytes.try_into().expect("eight bytes")))
    };
    // The processor pushed SS, RSP, RFLAGS, CS and RIP, and the error code below them.
    let code = if WITH_CODE & (1 << vector) != 0 {
        word(6)? as u32
    } else {
        0
    };
    Some(Delivered {
        vector: vector as u8,
        code,
        rip: word(5)?,
        rsp: word(2)?,
        rflags: word(3)?,
    })
}

/// The registers that take a thread out of ring 0 back to its user code, where an exception
/// it delivered itself left it: its instruction pointer, stack and flags, and the user's
/// selectors.
pub fn back_to_user(rip: u64, rsp: u64, rflags: u64) -> [(Reg, Value); 5] {
    [
        (Reg::Rip, Value::Word(rip)),
        (Reg::Rsp, Value::Word(rsp)),
        (Reg::Rflags, Value::Word(rflags)),
        (
            Reg::Cs,
            Value::Segment(Segment {
                selector: SELECTOR_USER_CODE,
                attributes: 0xA0FB,
            }),
        ),
        (
            Reg::Ss,
            Value::Segment(Segment {
                selector: SELECTOR_USER_DATA,
                attributes: 0xC0F3,
            }),
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fr52_an_entry_allows_what_the_kernel_allows_and_no_more() {
        let page = 0x12_3456_7000;
        let read = page_entry(page, Access::READ);
        let write = page_entry(page, Access::READ_WRITE);
        let execute = page_entry(page, Access::READ_EXECUTE);
        for entry in [read, write, execute] {
            assert_eq!(leads_to(entry), page);
            assert_eq!(entry & (PRESENT | USER), PRESENT | USER);
        }
        assert_eq!(read & (WRITABLE | NO_EXECUTE), NO_EXECUTE);
        assert_eq!(write & (WRITABLE | NO_EXECUTE), WRITABLE | NO_EXECUTE);
        assert_eq!(execute & (WRITABLE | NO_EXECUTE), 0);
        // More of the same page takes nothing away; less of it, another page or none does.
        assert!(!takes_away(read, write) && !takes_away(read, execute));
        assert!(takes_away(write, read) && takes_away(execute, read));
        assert!(takes_away(read, page_entry(page + PAGE, Access::READ)));
        assert!(takes_away(read, 0));
    }

    #[test]
    fn fr52_no_user_address_leads_anywhere_before_the_process_has_memory() {
        let pages = fixed_pages();
        let user = &pages[TOP_TABLE as usize..(TOP_TABLE + 256 * 8) as usize];
        assert!(user.iter().all(|&byte| byte == 0));
    }

    #[test]
    fn fr48_user_code_cannot_reach_the_ring_0_mapping() {
        let pages = fixed_pages();
        let entry =
            |at: u64| u64::from_le_bytes(pages[at as usize..at as usize + 8].try_into().unwrap());
        assert_eq!(entry(TOP_TABLE + 511 * 8) & USER, 0);
        assert_eq!(entry(RING0_TABLE) & USER, 0);
    }

    #[test]
    fn fr48_sysretq_returns_to_the_user_selectors() {
        let start = user_start(0x10_0000, 0x20_0000, true, 7);
        let star = start.iter().find(|(r, _)| *r == Reg::Star).unwrap().1;
        let Value::Word(star) = star else { panic!() };
        let base = (star >> 48) as u16;
        assert_eq!((base + 16) | 3, SELECTOR_USER_CODE);
        assert_eq!((base + 8) | 3, SELECTOR_USER_DATA);
        assert_eq!((star >> 32) as u16, SELECTOR_RING0_CODE);
    }

    #[test]
    fn fr48_every_exception_a_processor_delivers_itself_reaches_its_own_hlt() {
        let pages = exception_pages(2);
        let word =
            |at: u64| u64::from_le_bytes(pages[at as usize..at as usize + 8].try_into().unwrap());
        for vector in 0..VECTORS {
            let (low, high) = (word(IDT + vector * 16), word(IDT + vector * 16 + 8));
            let target = (low & 0xFFFF) | ((low >> 48) << 16) | (high << 32);
            assert_eq!(target, HALTS_BASE + vector);
            assert_eq!(pages[(HALTS + vector) as usize], 0xF4);
            assert_eq!((low >> 16) as u16, SELECTOR_RING0_CODE);
            // Only a breakpoint and an overflow check may be asked for from user code.
            let dpl = (low >> 45) & 3;
            assert_eq!(dpl, if matches!(vector, 3 | 4) { 3 } else { 0 });
        }
        // Each processor's stack ends at its own piece, through ring 0's writable view.
        for index in 0..2u32 {
            let state = task_state(index) - RING0_BASE - EXCEPTIONS_AT;
            let top = word(state + 4);
            assert_eq!(
                top,
                RING0_WRITABLE + EXCEPTIONS_AT + state + PROCESSOR_PIECE
            );
        }
    }

    #[test]
    fn fr48_the_frame_of_an_exception_says_where_the_user_code_stood() {
        let mut pages = exception_pages(2);
        let top = (PIECES_AT + 2 * PROCESSOR_PIECE) as usize;
        // A page fault on processor 1: error code, RIP, CS, RFLAGS, RSP, SS.
        for (slot, value) in [6u64, 0x40_1000, 0x23, 0x246, 0x7FFF_0000, 0x1B]
            .into_iter()
            .enumerate()
        {
            let at = top - (6 - slot) * 8;
            pages[at..at + 8].copy_from_slice(&value.to_le_bytes());
        }
        let delivered = delivered(&pages, 1, HALTS_BASE + 14 + 1).unwrap();
        assert_eq!(
            delivered,
            Delivered {
                vector: 14,
                code: 6,
                rip: 0x40_1000,
                rsp: 0x7FFF_0000,
                rflags: 0x246,
            }
        );
        // A breakpoint has no error code.
        assert_eq!(delivered_vector(&pages, 3), Some((3, 0)));
        // Nowhere near a `hlt`: not an exception.
        assert!(super::delivered(&pages, 1, SYSCALL_RETURN).is_none());
    }

    fn delivered_vector(pages: &[u8], vector: u64) -> Option<(u8, u32)> {
        let one = delivered(pages, 1, HALTS_BASE + vector + 1)?;
        Some((one.vector, one.code))
    }

    #[test]
    fn fr48_ring_0_writes_through_its_own_view_only() {
        let pages = fixed_pages();
        let entry =
            |at: u64| u64::from_le_bytes(pages[at as usize..at as usize + 8].try_into().unwrap());
        let writable = entry(RING0_TABLE + 8);
        assert_eq!(
            writable & (USER | WRITABLE | NO_EXECUTE),
            WRITABLE | NO_EXECUTE
        );
        assert_eq!(entry(RING0_TABLE) & WRITABLE, 0);
    }
}
