//! Numbers that a program's code chose, which come with its way out of the compartment.
//!
//! An address that a program touched, where its code is and with which flags are whatever the program
//! made them. They are the processor's to have again and the guest's kernel's to judge. This process does
//! neither: to it they name no memory of its own and count nothing. So such a number is a type that no
//! memory is reached by and that nothing is counted with. It can be held against the places this process knows,
//! and it goes on to one of those two, by a function that says to which.

use std::cmp::Ordering;
use std::fmt;

/// A number that a program's code chose.
#[derive(Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
#[repr(transparent)]
pub struct Chosen(u64);

impl Chosen {
    /// `number`, as the processor or the hypervisor says it of a program's code.
    pub const fn of(number: u64) -> Self {
        Self(number)
    }

    /// The number, for a register that the program's code goes on with.
    pub const fn for_register(self) -> u64 {
        self.0
    }

    /// The number, for the guest's kernel, which looks at it as at every other word of a program's.
    pub const fn for_kernel(self) -> u64 {
        self.0
    }

    /// Whether it is one of the places that `known` knows.
    pub(crate) fn is_in(self, known: impl FnOnce(u64) -> bool) -> bool {
        known(self.0)
    }

    /// The place `length` bytes further, behind an instruction that this process answers.
    pub(crate) const fn behind(self, length: u64) -> Self {
        Self(self.0.wrapping_add(length))
    }
}

impl PartialEq<u64> for Chosen {
    fn eq(&self, place: &u64) -> bool {
        self.0 == *place
    }
}

impl PartialOrd<u64> for Chosen {
    fn partial_cmp(&self, place: &u64) -> Option<Ordering> {
        self.0.partial_cmp(place)
    }
}

impl fmt::Debug for Chosen {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:#x}", self.0)
    }
}

impl fmt::LowerHex for Chosen {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::LowerHex::fmt(&self.0, f)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn x_fr2_a_number_of_a_programs_is_held_against_places_and_wraps_as_the_processors_does() {
        let chosen = Chosen::of(0x4010);
        assert!(chosen == 0x4010 && chosen < 0x5000 && chosen > 0x4000);
        assert!(!chosen.is_in(|at| (0x4011..0x5000).contains(&at)));
        assert!(chosen.is_in(|at| at % 16 == 0));
        assert_eq!(chosen.behind(2), 0x4012);
        assert_eq!(Chosen::of(u64::MAX).behind(2), 1);
        assert_eq!(format!("{chosen:?} {chosen:x}"), "0x4010 4010");
        // It takes no more room than the word it is, where a processor writes one too.
        assert_eq!(size_of::<Chosen>(), 8);
    }
}
