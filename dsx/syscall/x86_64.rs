//! What an x86-64 processor needs before it runs 64-bit user code with no kernel beside it.
//!
//! A compartment holds one guest process and nothing of a kernel. The processor still wants
//! page tables and a system call target before it runs 64-bit code in ring 3, so the
//! compartment gets the smallest ones that work, and they are the same under every hypervisor:
//!
//! - Page tables that map every user address to itself. The guest's kernel decides which pages
//!   a process has; the host carries that out by attaching and detaching memory, so the second
//!   level translation the hypervisor keeps is the process's real page table and these tables
//!   never change. The first 2 MiB are left unmapped: the fixed pages sit there, where user
//!   code cannot reach them, and a null pointer faults as it should.
//! - A system call target: two instructions in ring 0, `hlt` and `sysretq`. `hlt` leaves the
//!   compartment, which is how the call reaches the host, and `sysretq` goes back to the
//!   caller when the host resumes the thread.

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
}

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

/// The registers a system call's number and six arguments are in, in that order.
pub const SYSCALL: [Reg; 7] = [
    Reg::Rax,
    Reg::Rdi,
    Reg::Rsi,
    Reg::Rdx,
    Reg::R10,
    Reg::R8,
    Reg::R9,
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

/// Where the fixed pages sit: the top level page table, the table of 1 GiB pages for user
/// code, the same for ring 0, the table of 2 MiB pages for the first gigabyte, and the system
/// call target. Page 0 is never attached.
pub const TOP_TABLE: u64 = 0x1000;
pub const USER_TABLE: u64 = 0x2000;
pub const RING0_TABLE: u64 = 0x3000;
pub const FIRST_GIB_TABLE: u64 = 0x4000;
pub const ENTRY_PAGE: u64 = 0x5000;
/// The length of the fixed pages together, from address 0.
pub const FIXED_LEN: u64 = 0x6000;
/// The page tables among the fixed pages: where they start and how long they are. The
/// processor writes to them (it treats every use of a page table as a write under second level
/// translation), so they are attached for reading and writing.
pub const TABLES: (u64, u64) = (TOP_TABLE, ENTRY_PAGE - TOP_TABLE);

/// The lowest address user code can use: the first 2 MiB are not mapped.
pub const USER_START: u64 = 2 << 20;
// The fixed pages fit below it.
const _: () = assert!(FIXED_LEN <= USER_START);

/// The address ring 0 reaches the fixed pages at: the last 512 GiB of the address space, one
/// 1 GiB page onto address 0.
pub const RING0_BASE: u64 = 0xFFFF_FF80_0000_0000;

/// The address of the system call target.
pub const SYSCALL_ENTRY: u64 = RING0_BASE + ENTRY_PAGE;
/// Where a thread stands after the target's `hlt`: the address of its `sysretq`.
pub const SYSCALL_RETURN: u64 = SYSCALL_ENTRY + 1;

/// The highest address user code can use, exclusive: 512 GiB, what one top level entry of
/// 1 GiB pages maps.
pub const USER_END: u64 = 512 << 30;

const PRESENT: u64 = 1;
const WRITABLE: u64 = 1 << 1;
const USER: u64 = 1 << 2;
const ACCESSED: u64 = 1 << 5;
const DIRTY: u64 = 1 << 6;
const LARGE: u64 = 1 << 7;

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
    put(TOP_TABLE, USER_TABLE | PRESENT | WRITABLE | USER | ACCESSED);
    put(
        TOP_TABLE + 511 * 8,
        RING0_TABLE | PRESENT | WRITABLE | ACCESSED,
    );
    put(
        USER_TABLE,
        FIRST_GIB_TABLE | PRESENT | WRITABLE | USER | ACCESSED,
    );
    for gib in 1..512u64 {
        put(
            USER_TABLE + gib * 8,
            (gib << 30) | PRESENT | WRITABLE | USER | ACCESSED | DIRTY | LARGE,
        );
    }
    for piece in 1..512u64 {
        put(
            FIRST_GIB_TABLE + piece * 8,
            (piece << 21) | PRESENT | WRITABLE | USER | ACCESSED | DIRTY | LARGE,
        );
    }
    put(RING0_TABLE, PRESENT | ACCESSED | DIRTY | LARGE);
    // hlt; sysretq
    pages[ENTRY_PAGE as usize..ENTRY_PAGE as usize + 4].copy_from_slice(&[0xF4, 0x48, 0x0F, 0x07]);
    pages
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fr48_the_fixed_tables_map_every_user_address_to_itself() {
        let pages = fixed_pages();
        let entry =
            |at: u64| u64::from_le_bytes(pages[at as usize..at as usize + 8].try_into().unwrap());
        assert_eq!(entry(TOP_TABLE) & !0xFFF, USER_TABLE);
        assert_eq!(entry(USER_TABLE) & !0xFFF, FIRST_GIB_TABLE);
        for gib in [1u64, 255, 511] {
            let e = entry(USER_TABLE + gib * 8);
            assert_eq!(e & !0xFFF, gib << 30);
            assert_eq!(e & (USER | LARGE | PRESENT), USER | LARGE | PRESENT);
        }
        for piece in [1u64, 2, 511] {
            let e = entry(FIRST_GIB_TABLE + piece * 8);
            assert_eq!(e & !0xFFF, piece << 21);
            assert_eq!(e & (USER | LARGE | PRESENT), USER | LARGE | PRESENT);
        }
    }

    #[test]
    fn fr52_user_code_has_no_mapping_of_the_first_2_mib_where_the_fixed_pages_sit() {
        let pages = fixed_pages();
        let entry =
            |at: u64| u64::from_le_bytes(pages[at as usize..at as usize + 8].try_into().unwrap());
        assert_eq!(entry(FIRST_GIB_TABLE), 0);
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
}
