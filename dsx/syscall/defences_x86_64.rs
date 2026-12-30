//! Which of the ways of branching an x86-64 processor needs of ring 0's code in a compartment, beside a
//! program that nobody trusts: the choices of the kernel's own `arch/x86/kernel/cpu/bugs.c` for the same
//! processor. The ways themselves are [`crate::door`]'s.
//!
//! The kernel's image has its branches go by a few functions, and has those once for each of [`Branches`]
//! (`dsx/kernel/linux/arch/hosted/lib/branches_x86_64.S`). Whoever places the image picks one for all of
//! the guest's compartments. The way into the kernel is made for each compartment ([`Way`]).
//!
//! `dsx/kernel/linux/tests/defences.sh` fails when the kernel's own choices are other ones than those that
//! this was written for.

/// What of a processor decides it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Processor {
    pub maker: Maker,
    pub family: u32,
    pub model: u32,
    pub stepping: u32,
    /// Its control that keeps ring 3 from choosing where ring 0 branches to stays on for ring 3 too
    /// (`IBRS_ALL`), and the compartment has it.
    pub keeps_apart: bool,
    /// The compartment has that control, for whoever sets it on each way in (IBRS).
    pub can_keep_apart: bool,
    /// Its history of branches is a long one: those are the processors that have a control for it too
    /// (`BHI_CTRL`), which a compartment has not.
    pub long_history: bool,
    /// It hands on nothing of memory that ring 3 may not read, before it refuses the read (`RDCL_NO`).
    pub refuses_first: bool,
    /// Its buffers hand on nothing of what other code had in them: it says so of each of the ways there are
    /// (`MDS_NO`, `TAA_NO`, `SBDR_SSDP_NO`, `FBSDP_NO` and `PSDP_NO`).
    pub buffers_apart: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Maker {
    Intel,
    /// AMD and Hygon.
    Amd,
    Other,
}

/// Which of its sets of functions the kernel's image is to use. The numbers are the image's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Branches {
    /// The processor's own instructions, each in the upper half of a cache line: in the lower half, an indirect
    /// branch of some of Intel's processors may go to the target of another (ITS).
    Plain = 0,
    /// No indirect branch is foreseen.
    Unforeseen = 1,
    /// Nor is a return, but for one that the way in made safe, on Zen 1 and 2.
    SafeReturn17 = 2,
    /// The same, on Zen 3 and 4.
    SafeReturn19 = 3,
}

/// What the way into the kernel does before any code that branches indirectly.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Way {
    /// Nothing.
    Plain,
    /// Fills the history of branches, in so many rounds of so many.
    FillsHistory { rounds: u32, of: u32 },
    /// Turns the control on, and off again on the way back.
    KeepsApart,
    /// It goes to the kernel by no instruction that the processor foresees, a return either.
    Unforeseen,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Defences {
    pub branches: Branches,
    pub way: Way,
    /// The kernel's memory is to be in page tables that a program's code never runs with, not even as
    /// memory of ring 0's alone. Linux has it so on the same processors (`X86_BUG_CPU_MELTDOWN`). One where this
    /// is `false` may have both in one.
    pub tables_apart: bool,
    /// The way to the program empties the processor's buffers (`verw`).
    pub empties: bool,
}

impl Defences {
    pub fn of(it: &Processor) -> Self {
        // Linux's NO_MELTDOWN is all of AMD's and Hygon's. Of Intel's the processor says it, and whoever is not
        // known has them apart.
        let tables_apart =
            it.maker != Maker::Amd && !(it.maker == Maker::Intel && it.refuses_first);
        let of = |branches, way| Self {
            branches,
            way,
            tables_apart,
            empties: buffers_tell(it),
        };
        match (it.maker, it.family) {
            (Maker::Amd, 0x17 | 0x18) => of(Branches::SafeReturn17, Way::Unforeseen),
            (Maker::Amd, 0x19) => of(Branches::SafeReturn19, Way::Unforeseen),
            (Maker::Amd | Maker::Other, _) => of(Branches::Unforeseen, Way::Plain),
            (Maker::Intel, _) if it.keeps_apart => {
                let (rounds, each) = if it.long_history { (12, 7) } else { (5, 5) };
                of(Branches::Plain, Way::FillsHistory { rounds, of: each })
            }
            (Maker::Intel, _) if it.can_keep_apart && foresees_returns(it) => {
                of(Branches::Plain, Way::KeepsApart)
            }
            (Maker::Intel, _) => of(Branches::Unforeseen, Way::Plain),
        }
    }

    /// The same for a guest whose kernel has `command_line`: `pti=on` has the tables apart on every processor,
    /// as it has for Linux. Nothing there puts them together where they have to be apart.
    pub fn asked_by(self, command_line: &str) -> Self {
        let asked = command_line
            .split_ascii_whitespace()
            .rfind(|word| word.starts_with("pti="));
        Self {
            tables_apart: self.tables_apart || asked == Some("pti=on"),
            ..self
        }
    }

    /// Those of the processor that this runs on. `of_a_compartment` says what a compartment has of
    /// [`Processor::keeps_apart`], [`Processor::can_keep_apart`], [`Processor::refuses_first`] and
    /// [`Processor::buffers_apart`].
    #[cfg(target_arch = "x86_64")]
    pub fn here(of_a_compartment: [bool; 4]) -> Self {
        Self::of(&Processor::here(of_a_compartment))
    }
}

/// Whether the processor's buffers are to be emptied before a program runs, as Linux has it for these: MDS, TAA
/// and MMIO stale data (`X86_BUG_MDS` and the others) where Intel's processor does not say that it has none of
/// them, RFDS by the list of those that have it, and TSA for AMD's family of Zen 3 and 4.
fn buffers_tell(it: &Processor) -> bool {
    const RFDS: [u32; 12] = [
        0x97, 0x9A, 0xB7, 0xBA, 0xBF, 0xBE, 0x96, 0x86, 0x9C, 0x5C, 0x5F, 0x7A,
    ];
    match it.maker {
        Maker::Intel => !it.buffers_apart || it.family == 6 && RFDS.contains(&it.model),
        Maker::Amd => it.family == 0x19,
        Maker::Other => true,
    }
}

/// Intel's processors that foresee a return as any indirect branch once they have no call to it left (Skylake and
/// what was made of it), for which a way that is not foreseen is made of returns in vain.
fn foresees_returns(it: &Processor) -> bool {
    it.family == 6
        && matches!(
            it.model,
            0x4E | 0x5E | 0x55 | 0x8E | 0x9E | 0xA5 | 0xA6 | 0x66
        )
}

#[cfg(target_arch = "x86_64")]
impl Processor {
    fn here([keeps_apart, can_keep_apart, refuses_first, buffers_apart]: [bool; 4]) -> Self {
        use core::arch::x86_64::__cpuid_count;
        let first = __cpuid_count(0, 0);
        let maker = [first.ebx, first.edx, first.ecx].map(u32::to_le_bytes);
        let maker = match maker.as_flattened() {
            b"GenuineIntel" => Maker::Intel,
            b"AuthenticAMD" | b"HygonGenuine" => Maker::Amd,
            _ => Maker::Other,
        };
        const BHI_CTRL: u32 = 1 << 4;
        let long_history = first.eax >= 7
            && __cpuid_count(7, 0).eax >= 2
            && __cpuid_count(7, 2).edx & BHI_CTRL != 0;
        let (family, model, stepping) = named(__cpuid_count(1, 0).eax);
        Self {
            maker,
            family,
            model,
            stepping,
            keeps_apart,
            can_keep_apart,
            long_history,
            refuses_first,
            buffers_apart,
        }
    }
}

/// The family, the model and the stepping in what `cpuid` says of the processor in its leaf 1.
#[cfg(any(test, target_arch = "x86_64"))]
fn named(said: u32) -> (u32, u32, u32) {
    let (family, model) = (said >> 8 & 0xF, said >> 4 & 0xF);
    let more = said >> 16 & 0xF;
    match family {
        0xF => (0xF + (said >> 20 & 0xFF), more << 4 | model, said & 0xF),
        6 => (6, more << 4 | model, said & 0xF),
        _ => (family, model, said & 0xF),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn intel(model: u32, stepping: u32, keeps_apart: bool, long_history: bool) -> Processor {
        Processor {
            maker: Maker::Intel,
            family: 6,
            model,
            stepping,
            keeps_apart,
            can_keep_apart: true,
            long_history,
            refuses_first: keeps_apart,
            buffers_apart: long_history,
        }
    }

    fn amd(family: u32) -> Processor {
        Processor {
            maker: Maker::Amd,
            family,
            ..intel(0, 0, false, false)
        }
    }

    /// Each kind of processor has what its own Linux picks for it.
    #[test]
    fn x_fr33_each_processor_has_the_ways_of_branching_that_its_own_linux_picks() {
        const SHORT: Way = Way::FillsHistory { rounds: 5, of: 5 };
        const LONG: Way = Way::FillsHistory { rounds: 12, of: 7 };
        for (what, processor, branches, way) in [
            (
                "Meteor Lake",
                intel(0xAA, 4, true, true),
                Branches::Plain,
                LONG,
            ),
            (
                "Alder Lake",
                intel(0x97, 2, true, true),
                Branches::Plain,
                LONG,
            ),
            (
                "Ice Lake",
                intel(0x7E, 5, true, false),
                Branches::Plain,
                SHORT,
            ),
            (
                "Tiger Lake",
                intel(0x8C, 1, true, false),
                Branches::Plain,
                SHORT,
            ),
            (
                "Coffee Lake, the last",
                intel(0x9E, 0xD, true, false),
                Branches::Plain,
                SHORT,
            ),
            (
                "Coffee Lake, the first",
                intel(0x9E, 0xA, false, false),
                Branches::Plain,
                Way::KeepsApart,
            ),
            (
                "Skylake",
                intel(0x5E, 3, false, false),
                Branches::Plain,
                Way::KeepsApart,
            ),
            (
                "Broadwell",
                intel(0x3D, 4, false, false),
                Branches::Unforeseen,
                Way::Plain,
            ),
            ("Zen 2", amd(0x17), Branches::SafeReturn17, Way::Unforeseen),
            ("Hygon", amd(0x18), Branches::SafeReturn17, Way::Unforeseen),
            ("Zen 3", amd(0x19), Branches::SafeReturn19, Way::Unforeseen),
            ("Zen 5", amd(0x1A), Branches::Unforeseen, Way::Plain),
        ] {
            let found = Defences::of(&processor);
            assert_eq!((found.branches, found.way), (branches, way), "{what}");
        }
        // Without the control, a processor of the first kind is not left with nothing.
        let without = Processor {
            can_keep_apart: false,
            ..intel(0x5E, 3, false, false)
        };
        assert_eq!(Defences::of(&without).branches, Branches::Unforeseen);
    }

    /// The buffers are emptied for each processor that has something in them to tell, and for no other.
    #[test]
    fn x_fr33_the_buffers_are_emptied_where_linux_empties_them() {
        let has = |processor: &Processor| Defences::of(processor).empties;
        // Meteor Lake, Zen 2 and Zen 5.
        assert!(!has(&intel(0xAA, 4, true, true)) && !has(&amd(0x17)) && !has(&amd(0x1A)));
        // Ice Lake, Alder Lake, which says that it has none of the older ones, and Zen 3.
        assert!(has(&intel(0x7E, 5, true, false)) && has(&intel(0x97, 2, true, true)));
        assert!(has(&amd(0x19)));
        let other = Processor {
            maker: Maker::Other,
            ..intel(0xAA, 4, true, true)
        };
        assert!(has(&other));
    }

    #[test]
    fn x_fr33_the_kernels_tables_are_apart_where_linux_has_them_so() {
        let has = |processor: &Processor| Defences::of(processor).tables_apart;
        let new = intel(0xAA, 4, true, true);
        assert!(!has(&new) && !has(&amd(0x17)) && !has(&amd(0x1A)));
        let other = Processor {
            maker: Maker::Other,
            ..new
        };
        // One that keeps the branches apart need not refuse a read first.
        let reads = Processor {
            refuses_first: false,
            ..new
        };
        assert!(has(&reads) && has(&other) && has(&intel(0x5E, 3, false, false)));
        let asked =
            |processor: &Processor, line| Defences::of(processor).asked_by(line).tables_apart;
        assert!(asked(&new, "quiet pti=on") && asked(&new, "pti=off pti=on"));
        for line in [
            "",
            "pti=off",
            "nopti",
            "mitigations=off",
            "pti=on pti=auto",
            "xpti=on",
        ] {
            assert!(!asked(&new, line), "{line}");
            assert!(asked(&reads, line), "{line}");
        }
    }

    #[test]
    fn x_fr33_the_processor_is_named_as_its_maker_does() {
        // Meteor Lake, Zen 3, and an old one with no more than four bits of each.
        assert_eq!(named(0x000A_06A4), (6, 0xAA, 4));
        assert_eq!(named(0x00A2_0F12), (0x19, 0x21, 2));
        assert_eq!(named(0x0000_0543), (5, 4, 3));
    }
}
