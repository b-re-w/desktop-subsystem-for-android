//! What the kernel's page tables hold on an ARM64 processor.
//!
//! The kernel's memory is at the addresses it has in its own process, which a program uses too. So the
//! lower half of the addresses (TTBR0) has other tables while the kernel's code runs, and an address
//! space number of its own ([`KERNEL_SPACE`]): an entry of either is not found by the other, and nothing
//! has to be forgotten on the way in and out.
//!
//! The upper half (TTBR1) leads to the program's memory then ([`window_top`]): address `u` of the program is
//! at [`WINDOW`]` + u`, by the program's own tables below the top one. The last 2 GiB are not shown. There
//! are the threads' slots, and behind those the fixed pages, where the program's tables have them too. While
//! the program's code runs the upper half has those two alone.

use super::{Entries, Rights, Shown, Table, PAGE, SLOTS, TOP};
use crate::aarch64::{self, Arm64, TABLES_END};

/// Where the kernel's code finds the program's memory: at this and the program's address.
#[allow(dead_code)]
pub(crate) const WINDOW: u64 = 0xFFFF_0000_0000_0000;
/// The number of the kernel's tables in TTBR0 (its ASID). The program's is 0.
#[allow(dead_code)]
pub(crate) const KERNEL_SPACE: u64 = 1;
/// Where the threads' slots are for EL1: the last GiB but one.
#[allow(dead_code)]
pub(crate) const SLOTS_BASE: u64 = aarch64::EL1_BASE - (1 << 30);

impl Entries for Arm64 {
    const TABLES_END: u64 = TABLES_END;

    fn table(table: u64) -> u64 {
        aarch64::table_entry(table)
    }

    fn memory(place: u64, level: usize, rights: Rights) -> u64 {
        let kind = if level == 3 {
            aarch64::VALID
        } else {
            aarch64::BLOCK
        };
        let rights = match rights {
            Rights::Code => aarch64::AP_EL1_READ,
            Rights::Constants => aarch64::AP_EL1_READ | aarch64::PXN,
            Rights::Data => aarch64::PXN,
        };
        // Of the kernel's space alone: the program has other memory at the same address.
        let held = aarch64::SHAREABLE | aarch64::ACCESSED | aarch64::NOT_GLOBAL;
        place | kind | rights | held | aarch64::UXN
    }

    /// The top table of the upper half ([`window_top`]), and the one for its last entry ([`shown`]),
    /// which leads to the fixed pages, to the slots and to the end of the program's memory
    /// ([`crate::tables::Tables::show_in`]). The last two lead to the slots, and are for the upper half
    /// that a program's code runs with too ([`slots_entry`]).
    fn beside(tables: &mut Vec<Table>) {
        let top = TOP + tables.len() as u64 * PAGE;
        let [own, slots, last] = [1, 2, 3].map(|further| top + further * PAGE);
        let mut beside = [[0u64; 512]; 4];
        beside[0][511] = Self::table(own);
        beside[1][511] = aarch64::FIXED_BLOCK;
        beside[1][510] = Self::table(slots);
        beside[2][0] = Self::table(last);
        // They are in both upper halves, so an entry of one may serve for the other.
        let held = aarch64::VALID | aarch64::SHAREABLE | aarch64::ACCESSED;
        for (slot, place) in beside[3]
            .iter_mut()
            .zip((SLOTS..TOP).step_by(PAGE as usize))
        {
            *slot = place | held | aarch64::PXN | aarch64::UXN;
        }
        tables.extend(beside);
    }
}

/// Where the top table of the upper half is for the kernel's code, in kernel's tables of `len` bytes.
#[allow(dead_code)]
pub(crate) fn window_top(len: usize) -> usize {
    len - 4 * PAGE as usize
}

/// Where those lead to the process's memory.
#[allow(dead_code)]
pub(crate) fn shown(len: usize) -> Shown {
    Shown {
        first: window_top(len),
        parts: 511,
        last: len - 3 * PAGE as usize,
        left_out: 510..512,
    }
}

/// The entry that leads to the slots in the table with the fixed pages' block, in the same: the last but
/// one of [`aarch64::EL1_BLOCKS`].
#[allow(dead_code)]
pub(crate) fn slots_entry(len: usize) -> u64 {
    Arm64::table(TOP + len as u64 - 2 * PAGE)
}

#[cfg(test)]
impl super::tests::Reads for Arm64 {
    fn read(entry: u64, level: usize) -> Option<(u64, Option<Rights>)> {
        let leads_to = aarch64::leads_to(entry);
        let kind = entry & aarch64::VALID;
        if kind & 1 == 0 {
            return None;
        }
        if level < 3 && kind == aarch64::VALID {
            return Some((leads_to, None));
        }
        // A block at the last level is none, and one at the first is more than there is.
        assert_eq!(kind == aarch64::VALID, level == 3);
        assert_ne!(level, 0);
        assert_ne!(entry & aarch64::ACCESSED, 0, "the first use of it faults");
        assert_eq!(entry & aarch64::AP_EL0_WRITE, 0, "the program may use it");
        assert_ne!(entry & aarch64::UXN, 0, "the program may run it");
        let read_only = entry & aarch64::AP_EL1_READ != 0;
        let rights = match (read_only, entry & aarch64::PXN != 0) {
            (true, false) => Rights::Code,
            (true, true) => Rights::Constants,
            (false, true) => Rights::Data,
            (false, false) => panic!("it is written and run"),
        };
        Some((leads_to, Some(rights)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::inside::{Inside, Kernel};

    fn tables() -> Vec<u8> {
        let kernel = Kernel {
            base: 0x1_2345_0000,
            len: 1 << 30,
            code: 0..1 << 20,
            constants: 1 << 20..2 << 20,
            maps: None,
        };
        Inside::<Arm64>::new(kernel, 1 << 39).unwrap().tables()
    }

    /// Where `address` of the upper half leads from the top table at `top` of `tables`, which are at
    /// [`TOP`], with the entry that says so. Those that are elsewhere are asked of `other`.
    fn leads(
        tables: &[u8],
        top: u64,
        address: u64,
        other: impl Fn(u64, u64) -> u64,
    ) -> Option<(u64, u64)> {
        let mut table = top;
        for covers in [39, 30, 21, 12] {
            let index = address >> covers & 511;
            let inside = table
                .checked_sub(TOP)
                .filter(|at| *at < tables.len() as u64);
            let entry = match inside {
                Some(at) => {
                    let at = (at + index * 8) as usize;
                    u64::from_le_bytes(tables[at..at + 8].try_into().unwrap())
                }
                None => other(table, index),
            };
            match entry & aarch64::VALID {
                aarch64::VALID if covers != 12 => table = aarch64::leads_to(entry),
                0 => return None,
                _ => {
                    let within = address & ((1 << covers) - 1);
                    return Some((aarch64::leads_to(entry) + within, entry));
                }
            }
        }
        unreachable!("the last level leads to a page")
    }

    /// The way in changes from the one upper half to the other, and runs on in the middle of it.
    #[test]
    fn x_fr33_the_fixed_pages_and_the_slots_are_at_the_same_addresses_for_program_and_kernel() {
        let tables = tables();
        let fixed = aarch64::fixed_pages();
        let of_programs = |table: u64, index: u64| {
            if table == aarch64::EL1_BLOCKS && index == 510 {
                return slots_entry(tables.len());
            }
            let at = (table + index * 8) as usize;
            u64::from_le_bytes(fixed[at..at + 8].try_into().unwrap())
        };
        let top = TOP + window_top(tables.len()) as u64;
        for address in [
            aarch64::VECTORS,
            aarch64::FORGET,
            SLOTS_BASE,
            SLOTS_BASE + (TOP - SLOTS) - 8,
        ] {
            let of_kernel = leads(&tables, top, address, |_, _| unreachable!());
            let of_program = leads(&tables, aarch64::EL1_TOP_TABLE, address, of_programs);
            assert!(
                of_kernel.is_some() && of_kernel == of_program,
                "{address:#x}"
            );
        }
        let at = |address| leads(&tables, top, address, |_, _| unreachable!());
        let (place, entry) = at(SLOTS_BASE + 0x40).unwrap();
        assert_eq!(place, SLOTS + 0x40);
        // EL1 writes there and never runs it, and EL0 has nothing of it.
        assert_eq!(entry & (0b11 << 6), 0);
        assert_eq!(
            entry & (aarch64::PXN | aarch64::UXN),
            aarch64::PXN | aarch64::UXN
        );
        assert_eq!(at(SLOTS_BASE + (TOP - SLOTS)), None);
        // A program that has no memory shows none.
        for address in [WINDOW, WINDOW + 0x1234_5000, SLOTS_BASE - PAGE] {
            assert_eq!(at(address), None, "{address:#x}");
        }
    }
}
