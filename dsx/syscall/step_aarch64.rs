//! One instruction of an ARM64 program, run alone where the processor's own single step is not to
//! be had: the host's kernel keeps that for its debuggers, and takes the bit out of a program's
//! state ([`crate::aarch64::PSTATE_SS`]).
//!
//! An instruction that only says where the code goes on is worked out here. Every other one is
//! copied into a [`Slot`](SLOT) and run there, with a breakpoint instruction after it: when that
//! is met, the instruction is done. One that names a place by its distance from itself would name
//! another place from the slot, so it is changed: a conditional branch goes to the slot's second
//! breakpoint, which says that it was taken, and a load of a constant beside the code goes
//! through a register that holds the constant's address and gets its own value back.
//!
//! This file names no host's interface.

/// The instructions of a slot: the one that is stepped, the breakpoint after it, and the one a
/// branch that is taken goes to.
pub const SLOT: usize = 3;
/// Where in a slot the two breakpoints are, in bytes.
pub const PASSED: u64 = 4;
pub const TAKEN: u64 = 8;
/// `brk #0`.
const BRK: u32 = 0xD420_0000;

/// What runs one instruction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    /// `svc #0`: a system call.
    Call,
    /// The instruction is an exception of its own (a breakpoint among them), which comes to
    /// where it is.
    InPlace,
    /// Nothing but where the code goes on, and a register that was written.
    Done { next: u64, write: Option<Write> },
    /// The instruction is to be run in the slot.
    Copy(Copied),
}

/// A register and its new value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Write {
    pub register: usize,
    pub value: u64,
}

/// An instruction as it runs in the slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Copied {
    /// The slot's instruction, as it stands there.
    pub instruction: u32,
    /// Where the code goes on when the slot's second breakpoint is met.
    pub taken: Option<u64>,
    /// A register the slot's instruction needs another value in. It has its own back before
    /// anyone sees it.
    pub lent: Option<Write>,
    /// The instruction leaves where it returns to in x30.
    pub links: bool,
}

impl Copied {
    /// What the slot holds.
    pub fn slot(&self) -> [u32; SLOT] {
        [self.instruction, BRK, BRK]
    }

    fn plain(instruction: u32) -> Self {
        Self {
            instruction,
            taken: None,
            lent: None,
            links: false,
        }
    }
}

/// `value`'s lowest `bits` bits as a number with a sign.
fn signed(value: u32, bits: u32) -> i64 {
    i64::from((value << (32 - bits)) as i32 >> (32 - bits))
}

/// `instruction` with the distance in the field `mask` replaced by the one from the slot's
/// first instruction to its second breakpoint.
fn to_taken(instruction: u32, at: u32, mask: u32) -> u32 {
    instruction & !(mask << at) | (TAKEN as u32 / 4) << at
}

/// How the instruction at `pc` runs alone, by the thread's `registers` x0 to x30 as they are
/// before it. `slot` is the address the instruction is copied to when it has to be.
pub fn step(instruction: u32, pc: u64, registers: &[u64; 31], slot: u64) -> Step {
    let i = instruction;
    let next = pc.wrapping_add(4);
    let from_here = |distance: i64| pc.wrapping_add(distance as u64);
    // Register 31 is the one that reads as zero in all of these.
    let read = |number: u32| registers.get(number as usize).copied().unwrap_or(0);
    let link = Some(Write {
        register: 30,
        value: next,
    });
    let done = |next, write| Step::Done { next, write };
    let branch = |instruction, distance| {
        Step::Copy(Copied {
            taken: Some(from_here(distance)),
            ..Copied::plain(instruction)
        })
    };

    // The instructions that raise an exception: svc, hvc, smc, brk, hlt.
    if i >> 24 == 0xD4 {
        return if i & 0xFFE0_001F == 0xD400_0001 {
            Step::Call
        } else {
            Step::InPlace
        };
    }
    // b, bl.
    if i & 0x7C00_0000 == 0x1400_0000 {
        let to = from_here(signed(i, 26) * 4);
        return done(to, link.filter(|_| i >> 31 != 0));
    }
    // b.cond and bc.cond, then cbz and cbnz.
    if i & 0xFF00_0000 == 0x5400_0000 || i & 0x7E00_0000 == 0x3400_0000 {
        return branch(to_taken(i, 5, 0x7_FFFF), signed(i >> 5, 19) * 4);
    }
    // tbz, tbnz.
    if i & 0x7E00_0000 == 0x3600_0000 {
        return branch(to_taken(i, 5, 0x3FFF), signed(i >> 5, 14) * 4);
    }
    // cb<cc>, a comparison and a branch in one.
    if i & 0x7E00_0000 == 0x7400_0000 {
        return branch(to_taken(i, 5, 0x1FF), signed(i >> 5, 9) * 4);
    }
    // br, blr, ret.
    let through = read(i >> 5 & 31);
    match i & 0xFFFF_FC1F {
        0xD61F_0000 | 0xD65F_0000 => return done(through, None),
        0xD63F_0000 => return done(through, link),
        _ => {}
    }
    // The branches that authenticate their address first. A processor that has none takes them
    // for no instruction, so they run in the slot, with the slot's second breakpoint for an
    // address: braaz and brabz, braa and brab, and the same as calls, then the returns.
    let authenticated = |register: u32, links| {
        Step::Copy(Copied {
            taken: Some(read(register)),
            lent: (register < 31).then_some(Write {
                register: register as usize,
                value: slot + TAKEN,
            }),
            links,
            ..Copied::plain(i)
        })
    };
    if i & 0xFFFF_F81F == 0xD61F_081F || i & 0xFFFF_F800 == 0xD71F_0800 {
        return authenticated(i >> 5 & 31, false);
    }
    if i & 0xFFFF_F81F == 0xD63F_081F || i & 0xFFFF_F800 == 0xD73F_0800 {
        return authenticated(i >> 5 & 31, true);
    }
    if i & 0xFFFF_FBE0 == 0xD65F_0BE0 || i & 0xFFC0_001F == 0x5500_001F {
        return authenticated(30, false);
    }
    // adr, adrp.
    if i & 0x1F00_0000 == 0x1000_0000 {
        let distance = signed((i >> 5 & 0x7_FFFF) << 2 | i >> 29 & 3, 21);
        let value = if i >> 31 == 0 {
            from_here(distance)
        } else {
            (pc & !0xFFF).wrapping_add((distance << 12) as u64)
        };
        let write = Write {
            register: (i & 31) as usize,
            value,
        };
        return done(next, Some(write).filter(|write| write.register < 31));
    }
    // ldr of a constant beside the code: into a W, X or V register, ldrsw and prfm.
    if i & 0x3B00_0000 == 0x1800_0000 {
        let same = match (i >> 26 & 1, i >> 30) {
            (0, 0) => 0xB940_0000,
            (0, 1) => 0xF940_0000,
            (0, 2) => 0xB980_0000,
            (0, _) => 0xF980_0000,
            (_, 0) => 0xBD40_0000,
            (_, 1) => 0xFD40_0000,
            (_, 2) => 0x3DC0_0000,
            _ => return Step::Copy(Copied::plain(i)),
        };
        let into = i & 31;
        let base = u32::from(into == 0);
        return Step::Copy(Copied {
            lent: Some(Write {
                register: base as usize,
                value: from_here(signed(i >> 5, 19) * 4),
            }),
            ..Copied::plain(same | base << 5 | into)
        });
    }
    Step::Copy(Copied::plain(i))
}

#[cfg(test)]
mod tests {
    use super::*;

    const PC: u64 = 0x40_1234;
    const SLOT_AT: u64 = 0x7f00_0000_1000;

    fn of(instruction: u32) -> Step {
        let registers = std::array::from_fn(|number| 0x1000 * (number as u64 + 1));
        step(instruction, PC, &registers, SLOT_AT)
    }

    fn done(next: u64, write: Option<(usize, u64)>) -> Step {
        let write = write.map(|(register, value)| Write { register, value });
        Step::Done { next, write }
    }

    fn copied(instruction: u32) -> Copied {
        match of(instruction) {
            Step::Copy(copied) => copied,
            other => panic!("{instruction:#x} is not copied: {other:?}"),
        }
    }

    #[test]
    fn fr49_a_step_of_a_branch_is_where_the_branch_goes() {
        assert_eq!(of(0x1400_0004), done(PC + 16, None)); // b .+16
        assert_eq!(of(0x17FF_FFFF), done(PC - 4, None)); // b .-4
        assert_eq!(of(0x9400_0002), done(PC + 8, Some((30, PC + 4)))); // bl .+8
        assert_eq!(of(0xD61F_0220), done(0x12000, None)); // br x17
        assert_eq!(of(0xD63F_03C0), done(0x1F000, Some((30, PC + 4)))); // blr x30
        assert_eq!(of(0xD65F_03C0), done(0x1F000, None)); // ret
    }

    #[test]
    fn fr49_a_step_of_an_address_beside_the_code_is_from_where_the_code_is() {
        assert_eq!(of(0x1000_0041), done(PC + 4, Some((1, PC + 8)))); // adr x1, .+8
        assert_eq!(of(0x70FF_FFE1), done(PC + 4, Some((1, PC - 1)))); // adr x1, .-1
        assert_eq!(of(0xB000_0002), done(PC + 4, Some((2, 0x40_2000)))); // adrp x2, .+4096
        assert_eq!(of(0x1000_005F), done(PC + 4, None)); // adr xzr, .+8
    }

    #[test]
    fn fr49_a_step_of_a_conditional_branch_says_whether_it_was_taken() {
        for (instruction, there, distance) in [
            (0x5400_0080, 0x5400_0040, 16), // b.eq .+16
            (0x54FF_FFE1, 0x5400_0041, -4), // b.ne .-4
            (0xB400_0085, 0xB400_0045, 16), // cbz x5, .+16
            (0x35FF_FFE5, 0x3500_0045, -4), // cbnz w5, .-4
            (0x3718_0083, 0x3718_0043, 16), // tbnz w3, #3, .+16
            (0xB607_FFE3, 0xB600_0043, -4), // tbz x3, #32, .-4
            (0x7402_0081, 0x7402_0041, 16), // cbgt w1, w2, .+16
        ] {
            let copied = copied(instruction);
            assert_eq!(copied.instruction, there, "{instruction:#x}");
            assert_eq!(copied.taken, Some(PC.wrapping_add_signed(distance)));
            assert_eq!((copied.lent, copied.links), (None, false));
        }
    }

    #[test]
    fn fr49_a_step_of_an_authenticated_branch_comes_back_from_the_slot() {
        for (instruction, register, links) in [
            (0xD61F_0A3F, 17, false), // braaz x17
            (0xD71F_0E32, 17, false), // brab x17, x18
            (0xD63F_0BDF, 30, true),  // blraaz x30
            (0xD73F_0A32, 17, true),  // blraa x17, x18
            (0xD65F_0BFF, 30, false), // retaa
            (0xD65F_0FFF, 30, false), // retab
        ] {
            let copied = copied(instruction);
            assert_eq!(copied.instruction, instruction);
            assert_eq!(copied.taken, Some(0x1000 * (register as u64 + 1)));
            let value = SLOT_AT + TAKEN;
            assert_eq!(copied.lent, Some(Write { register, value }));
            assert_eq!(copied.links, links, "{instruction:#x}");
        }
    }

    #[test]
    fn fr49_a_step_of_a_load_beside_the_code_goes_through_a_lent_register() {
        for (instruction, there, register) in [
            (0x1800_0041, 0xB940_0001, 0), // ldr w1, .+8
            (0x5800_0040, 0xF940_0020, 1), // ldr x0, .+8
            (0x9800_0041, 0xB980_0001, 0), // ldrsw x1, .+8
            (0xD800_0040, 0xF980_0020, 1), // prfm pldl1keep, .+8
            (0x1C00_0041, 0xBD40_0001, 0), // ldr s1, .+8
            (0x5C00_0041, 0xFD40_0001, 0), // ldr d1, .+8
            (0x9C00_0041, 0x3DC0_0001, 0), // ldr q1, .+8
        ] {
            let copied = copied(instruction);
            assert_eq!(copied.instruction, there, "{instruction:#x}");
            let value = PC + 8;
            assert_eq!(copied.lent, Some(Write { register, value }));
            assert_eq!((copied.taken, copied.links), (None, false));
        }
    }

    #[test]
    fn fr49_a_step_runs_what_names_no_place_as_it_is() {
        assert_eq!(of(0xD400_0001), Step::Call); // svc #0
        assert_eq!(of(0xD420_00A0), Step::InPlace); // brk #5
        for instruction in [
            0xD503_201F, // nop
            0x8B02_0020, // add x0, x1, x2
            0xF940_0021, // ldr x1, [x1]
            0xD503_233F, // paciasp
            0x4E22_8420, // add v0.16b, v1.16b, v2.16b
            0xC85F_7C20, // ldxr x0, [x1]
            0xF840_0420, // ldr x0, [x1], #0
            0x0000_0000, // udf #0
        ] {
            assert_eq!(copied(instruction), Copied::plain(instruction));
        }
        assert_eq!(Copied::plain(7).slot(), [7, BRK, BRK]);
    }
}
