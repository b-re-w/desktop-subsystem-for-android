//! The guest's kernel inside a compartment: where its memory is there, and the page tables its code runs
//! with.
//!
//! There is one copy of the kernel's memory. The kernel's process has it, and a compartment is
//! given the same pieces of it, each once the kernel's code there reaches for it. The kernel's code
//! and every pointer in its data hold the addresses the kernel's process has them at, so the
//! compartment has it at those addresses too, in page tables that are the kernel's alone. The
//! process's own tables have no entry for it, whatever its code tries.
//!
//! Which pieces a compartment has is decided by what is attached. So the tables need not follow it:
//! they lead to all of the kernel's memory from the start, in entries of 1 GiB, and byte `x` of it
//! is at the same place in every compartment. Only where the image is, whose code may be run and
//! not written, and at the ends of the memory do they go down to smaller pages. That is a few pages
//! for each compartment, however much memory the kernel has.
//!
//! What the kernel maps at other addresses (vmalloc) changes all the time, and is the same for all
//! compartments. So there is one set of tables for it, which the kernel writes in its own memory
//! ([`Maps`]): the tables of each compartment only lead there. Those addresses hold nothing of the
//! kernel's memory, so they have no place in the compartment, and what lies behind them follows what
//! lies before them. A processor may have fewer addresses there than a program has.
//!
//! x86-64 and ARM64 processors walk the same four levels of tables of 512 entries. What an entry holds,
//! and which tables beside the kernel's the way between a program and the kernel needs, is each one's own
//! ([`Entries`]): `inside_x86_64.rs` and `inside_aarch64.rs`. Both are built and tested on every
//! processor, since nothing here runs on the one it is for.

use std::marker::PhantomData;
use std::ops::Range;

#[path = "inside_aarch64.rs"]
pub(crate) mod aarch64;
#[path = "inside_x86_64.rs"]
pub(crate) mod x86_64;

/// The size of a page, and of a table.
const PAGE: u64 = 0x1000;

/// The kernel's memory is attached in pieces of this size, as its process has it.
pub const PIECE: u64 = 64 << 10;

/// Where the kernel's page tables sit in a compartment: behind the fixed pages.
pub(crate) const TOP: u64 = 1 << 20;

/// Where the threads' slots begin, which are up to the kernel's page tables.
pub(crate) const SLOTS: u64 = 512 << 10;

/// One table.
pub(crate) type Table = [u64; 512];

/// What the kernel may do with a part of its memory.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Rights {
    /// Run it and read it.
    Code,
    /// Read it.
    Constants,
    /// Read it and write it.
    Data,
}

/// What one kind of processor finds in the kernel's page tables.
pub(crate) trait Entries {
    /// Where the room for the page tables of the process's addresses ends.
    const TABLES_END: u64;

    /// The entry of a table above the last one that leads to the table at `table`.
    fn table(table: u64) -> u64;

    /// The entry of a table of `level`, 1 for one whose entries cover 1 GiB each up to 3 for the last,
    /// for the kernel's memory at `place`, all of what the entry covers.
    fn memory(place: u64, level: usize, rights: Rights) -> u64;

    /// Puts the tables behind the kernel's in `tables` that lead to the fixed pages, to the threads'
    /// slots and to the process's memory. They are at [`TOP`], one after the other.
    fn beside(tables: &mut Vec<Table>);
}

/// Where the kernel's page tables lead to the process's memory: which of their entries say what the
/// process's own tables say, by where they are in the bytes of [`Inside::tables`]. The tables below those
/// are the same ones.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Shown {
    /// The entry for the process's first 512 GiB. Those for the next ones follow it.
    pub first: usize,
    /// How many there are. The next 512 GiB have a table of their own, whose entries are of 1 GiB.
    pub parts: u64,
    /// Where that is.
    pub last: usize,
    /// Which entries of that one are for something else, so that the process's memory there is not shown.
    pub left_out: Range<u64>,
}

/// The entries of the processor this is built for.
#[cfg(target_arch = "aarch64")]
pub(crate) type Native = crate::aarch64::Arm64;
#[cfg(not(target_arch = "aarch64"))]
pub(crate) type Native = crate::x86_64::X64;

/// What one entry covers, from the top table down to the last one.
const COVERS: [u64; 4] = [1 << 39, 1 << 30, 1 << 21, 1 << 12];
const GIB: u64 = 1 << 30;
/// How many bytes of the kernel's memory have their addresses attached at once ([`Inside::around`]):
/// what one entry of the last table but one leads to.
const NEAR: u64 = COVERS[2];

/// The guest kernel's memory, as its process has it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Kernel {
    /// The address of its first byte, and how long it is.
    pub base: u64,
    pub len: u64,
    /// The kernel's code and its read-only data, counted from the first byte. The code is never
    /// written, the data neither written nor run, and nothing else is run.
    pub code: Range<u64>,
    pub constants: Range<u64>,
    /// `None` where its code is to leave the compartment for what it mapped.
    pub maps: Option<Maps>,
}

/// The kernel's own mappings: `count` GiB of addresses from `start` on, a whole GiB behind all of its
/// memory or in it. From byte `tables` of its memory on there is a table for each, one after the
/// other, whose entries are of 2 MiB.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Maps {
    pub start: u64,
    pub count: u64,
    pub tables: u64,
}

impl Maps {
    /// The address behind the last. `None` when they are no whole GiB, or nowhere.
    fn end(&self) -> Option<u64> {
        let end = self.count.checked_mul(GIB)?.checked_add(self.start)?;
        (self.start % GIB == 0 && self.count != 0 && end <= 1 << 47).then_some(end)
    }

    /// Where all their tables are, counted from the first byte of the kernel's memory.
    fn tables(&self) -> Option<Range<u64>> {
        let end = (self.count.checked_mul(PAGE)?).checked_add(self.tables)?;
        (self.tables % PAGE == 0).then_some(self.tables..end)
    }
}

/// What the kernel's memory costs one compartment.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Cost {
    /// The bytes of the kernel's memory whose addresses are attached. They are not the compartment's
    /// own, and there need not be memory at all of them.
    pub attached: u64,
    /// The memory of the kernel's page tables, which each compartment has for itself.
    pub tables: u64,
    /// How many different ranges of 2 MiB, and of 1 GiB, the attached pieces are in. The host and
    /// its hypervisor each keep a page of their own tables for every one of them, at the least.
    pub ranges: u64,
    pub wide_ranges: u64,
}

/// The kernel's memory in one compartment.
pub(crate) struct Inside<E = Native> {
    kernel: Kernel,
    /// Where its first byte is in the compartment.
    at: u64,
    /// The part of `kernel`, counted from its first byte, that is addresses of [`Maps`] alone and has
    /// no place in the compartment. Where anything follows it, it is whole GiB long.
    left_out: Range<u64>,
    entries: PhantomData<E>,
}

impl<E: Entries> Inside<E> {
    /// Where `kernel` goes in a compartment whose addresses end at `end`: as high as it can, so that
    /// the process's memory grows towards it from below. `None` when the compartment has too few
    /// addresses, and the process would have less room than the kernel, or when the memory is not
    /// one that tables can lead to.
    pub(crate) fn new(kernel: Kernel, end: u64) -> Option<Self> {
        let within = |part: &Range<u64>| part.start <= part.end && part.end <= kernel.len;
        let whole = |at: u64| at % PAGE == 0;
        let parts = [&kernel.code, &kernel.constants];
        let ends = kernel.base.checked_add(kernel.len)?;
        let mut left_out = kernel.len..kernel.len;
        if let Some(maps) = &kernel.maps {
            let within = |at: u64| at.checked_sub(kernel.base).map(|at| at.min(kernel.len));
            left_out = within(maps.start)?..within(maps.end()?)?;
            let tables = maps.tables()?;
            let there = tables.end <= left_out.start || tables.start >= left_out.end;
            if tables.end > kernel.len || !there {
                return None;
            }
        }
        if kernel.len == 0
            || kernel.base % PIECE != 0
            || kernel.len % PIECE != 0
            || ends > 1 << 47
            || !parts
                .iter()
                .all(|part| within(part) && whole(part.start) && whole(part.end))
        {
            return None;
        }
        // As far into 1 GiB as its address is, so that an entry of 1 GiB leads to it.
        let held = kernel.len - (left_out.end - left_out.start);
        let highest = end.checked_sub(held)?;
        let at = highest.checked_sub(highest.wrapping_sub(kernel.base) % GIB)?;
        (at >= E::TABLES_END + held).then_some(Inside {
            kernel,
            at,
            left_out,
            entries: PhantomData,
        })
    }

    /// How many addresses of the compartment the kernel's memory takes.
    fn held(&self) -> u64 {
        self.kernel.len - self.gap()
    }

    /// How many addresses of the kernel's have no place in the compartment.
    fn gap(&self) -> u64 {
        self.left_out.end - self.left_out.start
    }

    /// Where byte `from` of the kernel's memory is in the compartment, which has a place for it.
    fn place_of(&self, from: u64) -> u64 {
        match from < self.left_out.start {
            true => self.at + from,
            false => self.at + from - self.gap(),
        }
    }

    /// Where the kernel's memory begins in the compartment.
    pub(crate) fn at(&self) -> u64 {
        self.at
    }

    /// Whether the kernel's memory is at `at` of the compartment.
    pub(crate) fn has(&self, at: u64) -> bool {
        at >= self.at && at - self.at < self.held()
    }

    /// Which byte of the kernel's memory is at `at` of the compartment, where some of it is
    /// ([`Inside::has`]).
    pub(crate) fn byte_at(&self, at: u64) -> u64 {
        let from = at - self.at;
        match from < self.left_out.start {
            true => from,
            false => from + self.gap(),
        }
    }

    /// Where the `len` bytes from byte `from` of the kernel's memory are in the compartment. `None`
    /// for what is not whole pieces of it, and for addresses that only what the kernel maps has.
    pub(crate) fn place(&self, from: u64, len: u64) -> Option<u64> {
        let whole = from % PIECE == 0 && len % PIECE == 0 && len != 0;
        let end = from.checked_add(len)?;
        let there =
            end <= self.left_out.start || (from >= self.left_out.end && end <= self.kernel.len);
        (whole && there).then(|| self.place_of(from))
    }

    /// The bytes that are attached at once with the piece from byte `from`: those of the same
    /// [`NEAR`] that are data as it is and have a place too. Code and constants are a piece by
    /// themselves here, since they are attached to read alone.
    pub(crate) fn around(&self, from: u64) -> Option<Range<u64>> {
        self.place(from, PIECE)?;
        let near = from - from % NEAR;
        let mut all = near..(near + NEAR).min(self.kernel.len);
        for part in [&self.kernel.code, &self.kernel.constants, &self.left_out] {
            let (start, end) = (
                part.start - part.start % PIECE,
                part.end.next_multiple_of(PIECE),
            );
            if part.is_empty() {
                continue;
            } else if end <= from {
                all.start = all.start.max(end);
            } else if start > from {
                all.end = all.end.min(start);
            } else {
                return Some(from..from + PIECE);
            }
        }
        Some(all)
    }

    /// Whether any of the `len` bytes from byte `from` is code or read-only data.
    pub(crate) fn is_constant(&self, from: u64, len: u64) -> bool {
        [&self.kernel.code, &self.kernel.constants]
            .iter()
            .any(|part| from < part.end && part.start < from + len)
    }

    /// The kernel's page tables, the top one first, which are at [`TOP`] of the compartment.
    ///
    /// Behind them are those that each kind of processor needs beside ([`Entries::beside`]).
    pub(crate) fn tables(&self) -> Vec<u8> {
        let mut tables = vec![[0u64; 512]];
        self.fill(&mut tables, 0, 0, 0);
        E::beside(&mut tables);
        tables
            .iter()
            .flatten()
            .flat_map(|entry| entry.to_le_bytes())
            .collect()
    }

    /// Writes the entries of table `table`, of level `level`, which begins at address `from`.
    fn fill(&self, tables: &mut Vec<Table>, table: usize, level: usize, from: u64) {
        let covers = COVERS[level];
        let (first, end) = (self.kernel.base, self.kernel.base + self.kernel.len);
        let maps = self.kernel.maps;
        let last = maps
            .and_then(|maps| maps.end())
            .map_or(end, |it| it.max(end));
        for index in 0..512 {
            let start = from + index as u64 * covers;
            // The rest of the addresses are not the kernel's.
            if start >= last {
                break;
            }
            if start + covers <= first {
                continue;
            }
            let shared = maps.filter(|maps| {
                level == 1 && (maps.start..maps.start + maps.count * GIB).contains(&start)
            });
            if let Some(maps) = shared {
                let there = self.place_of(maps.tables) + (start - maps.start) / GIB * PAGE;
                tables[table][index] = E::table(there);
                continue;
            }
            // Between its memory and what it maps there is nothing.
            if level > 0 && start >= end {
                continue;
            }
            tables[table][index] = match self.whole(start, covers) {
                Some(rights) if level > 0 => E::memory(self.place_of(start - first), level, rights),
                _ => {
                    let below = tables.len();
                    tables.push([0; 512]);
                    self.fill(tables, below, level + 1, start);
                    E::table(TOP + below as u64 * PAGE)
                }
            };
        }
    }

    /// What the kernel may do with all of the `len` bytes at address `start`, as an entry says it.
    /// `None` when it may not do the same with each, or when not all are its memory.
    fn whole(&self, start: u64, len: u64) -> Option<Rights> {
        let from = start.checked_sub(self.kernel.base)?;
        let to = from + len;
        if to > self.kernel.len {
            return None;
        }
        for (part, rights) in [
            (&self.kernel.code, Rights::Code),
            (&self.kernel.constants, Rights::Constants),
        ] {
            if part.start <= from && to <= part.end {
                return Some(rights);
            }
            if from < part.end && part.start < to {
                return None;
            }
        }
        Some(Rights::Data)
    }

    /// What it costs to have the pieces attached that are at `pieces` of the compartment, each with
    /// its length, in order.
    pub(crate) fn cost(&self, pieces: impl Iterator<Item = (u64, u64)>) -> Cost {
        let mut cost = Cost {
            tables: self.tables().len() as u64,
            ..Cost::default()
        };
        // Up to which range each kind is counted.
        let (mut counted, mut counted_wide) = (0, 0);
        for (at, len) in pieces {
            cost.attached += len;
            for (covers, counted, ranges) in [
                (COVERS[2], &mut counted, &mut cost.ranges),
                (COVERS[1], &mut counted_wide, &mut cost.wide_ranges),
            ] {
                let first = (at / covers).max(*counted);
                let end = (at + len).div_ceil(covers);
                *ranges += end.saturating_sub(first);
                *counted = end;
            }
        }
        cost
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::aarch64::Arm64;
    use crate::x86_64::X64;

    /// How a processor reads an entry that it finds.
    pub(super) trait Reads: Entries {
        /// Where `entry` of a table of `level` leads to, and what the kernel may do there where that is
        /// memory and no table. `None` for one that leads nowhere. Panics where the program could use it.
        fn read(entry: u64, level: usize) -> Option<(u64, Option<Rights>)>;
    }

    /// Each test is for either processor, whichever it runs on.
    macro_rules! on_both {
        ($($(#[$about:meta])* fn $name:ident<E>() $body:block)*) => {$(
            $(#[$about])*
            #[test]
            fn $name() {
                fn on<E: Reads>() $body
                on::<X64>();
                on::<Arm64>();
            }
        )*};
    }

    const MIB: u64 = 1 << 20;
    const END: u64 = 1 << 39;

    fn kernel() -> Kernel {
        Kernel {
            // Neither at a multiple of 1 GiB nor of 2 MiB.
            base: 0x1_2345_0000,
            len: 8 * GIB,
            code: 0..20 * MIB,
            constants: 20 * MIB..27 * MIB + PIECE,
            maps: None,
        }
    }

    /// Where the processor gets to from `address` by `tables`, and what the entry allows.
    fn walk<E: Reads>(tables: &[u8], address: u64) -> Option<(u64, Rights)> {
        let mut table = TOP;
        for (level, covers) in COVERS.into_iter().enumerate() {
            let at = (table - TOP + address / covers % 512 * 8) as usize;
            let entry = u64::from_le_bytes(tables[at..at + 8].try_into().unwrap());
            match E::read(entry, level)? {
                (leads_to, Some(rights)) => {
                    // An entry of a large page is refused unless what it leads to is as aligned.
                    assert_eq!(leads_to % covers, 0);
                    return Some((leads_to + address % covers, rights));
                }
                (leads_to, None) => table = leads_to,
            }
        }
        unreachable!("the last level leads to a page");
    }

    on_both! {
        fn x_fr33_what_is_attached_with_a_piece_is_data_near_it_that_has_a_place<E>() {
            let mut kernel = kernel();
            kernel.maps = Some(Maps {
                start: (kernel.base + 4 * GIB).next_multiple_of(GIB),
                count: 2,
                tables: 30 * MIB,
            });
            let inside = Inside::<E>::new(kernel, END).unwrap();
            let gap = inside.left_out.clone();
            assert_eq!(gap.end - gap.start, 2 * GIB);
            // The constants end one piece into this range.
            let data = 27 * MIB + PIECE;
            for from in [data, 28 * MIB - PIECE] {
                assert_eq!(inside.around(from), Some(data..28 * MIB));
            }
            assert_eq!(inside.around(29 * MIB), Some(28 * MIB..30 * MIB));
            // Where the constants are not attached at once, each piece of them is by itself.
            assert_eq!(inside.around(27 * MIB), Some(27 * MIB..data));
            assert_eq!(inside.around(PIECE), Some(PIECE..2 * PIECE));
            let before = inside.around(gap.start - PIECE).unwrap();
            assert_eq!(before.end, gap.start);
            assert_eq!(inside.around(gap.end).unwrap().start, gap.end);
            let last = inside.around(8 * GIB - PIECE).unwrap();
            assert_eq!(last, 8 * GIB - 2 * MIB..8 * GIB);
            assert_eq!(inside.around(gap.start), None);
            assert_eq!(inside.around(8 * GIB), None);
            assert_eq!(inside.around(28 * MIB + 1), None);
        }

        fn x_fr2_the_kernels_memory_is_at_its_own_addresses_and_nothing_else_is<E>() {
            let kernel = kernel();
            let inside = Inside::<E>::new(kernel.clone(), END).unwrap();
            let tables = inside.tables();
            for from in [
                0,
                PAGE,
                20 * MIB - PAGE,
                27 * MIB,
                28 * MIB,
                GIB,
                8 * GIB - 1,
            ] {
                let (place, _) = walk::<E>(&tables, kernel.base + from).unwrap();
                assert_eq!(place, inside.at() + from);
                assert!(inside.has(place));
            }
            for outside in [
                0,
                kernel.base - 1,
                kernel.base + kernel.len,
                kernel.base + (1 << 39),
            ] {
                assert_eq!(walk::<E>(&tables, outside), None, "{outside:#x}");
            }
        }

        fn x_fr2_the_kernels_code_is_not_written_and_nothing_else_is_run<E>() {
            let kernel = kernel();
            let inside = Inside::<E>::new(kernel.clone(), END).unwrap();
            let tables = inside.tables();
            for (from, rights) in [
                (0, Rights::Code),
                (kernel.code.end - PAGE, Rights::Code),
                (kernel.constants.start, Rights::Constants),
                (kernel.constants.end - PAGE, Rights::Constants),
                (kernel.constants.end, Rights::Data),
                (GIB, Rights::Data),
                (kernel.len - PAGE, Rights::Data),
            ] {
                assert_eq!(walk::<E>(&tables, kernel.base + from).unwrap().1, rights);
            }
        }

        fn x_fr33_what_the_kernel_maps_is_found_by_the_one_set_of_tables_it_writes<E>() {
            // Its memory ends in the first GiB of the first.
            for start in [12 * GIB, 16 * GIB, 600 * GIB] {
                let maps = Maps {
                    start,
                    count: 3,
                    tables: 64 * MIB,
                };
                let kernel = Kernel {
                    maps: Some(maps),
                    ..kernel()
                };
                let inside = Inside::<E>::new(kernel.clone(), END).unwrap();
                let tables = inside.tables();
                let entry = |table: u64, index: u64| {
                    let at = (table - TOP + index * 8) as usize;
                    u64::from_le_bytes(tables[at..at + 8].try_into().unwrap())
                };
                for gib in 0..3 {
                    let address = start + gib * GIB;
                    let (top, _) = E::read(entry(TOP, address / COVERS[0]), 0).unwrap();
                    let found = entry(top, address / GIB % 512);
                    let table = inside.at() + maps.tables + gib * PAGE;
                    assert_eq!(found, E::table(table));
                    assert!(inside.has(table));
                }
                // Its memory before them is where it was, and nothing is behind or between.
                let place = |at| walk::<E>(&tables, at).map(|(place, _)| place);
                assert_eq!(place(kernel.base), Some(inside.at()));
                assert_eq!(place(start + 3 * GIB), None);
                if start > 12 * GIB {
                    assert_eq!(place(start - GIB), None);
                }
            }
        }

        /// The host's own tables for the kernel lie behind the kernel's mappings, in its memory.
        fn x_fr33_what_is_behind_the_kernels_mappings_is_found_where_it_is<E>() {
            let maps = Maps {
                start: 8 * GIB,
                count: 3,
                tables: 64 * MIB,
            };
            let kernel = Kernel {
                maps: Some(maps),
                ..kernel()
            };
            let inside = Inside::<E>::new(kernel.clone(), END).unwrap();
            let tables = inside.tables();
            for address in [8 * GIB - PAGE, 11 * GIB, kernel.base + kernel.len - PAGE] {
                let (place, _) = walk::<E>(&tables, address).unwrap();
                let from = address - kernel.base;
                let gap = if address < maps.start { 0 } else { 3 * GIB };
                assert_eq!(place, inside.at() + from - gap);
                assert_eq!((inside.has(place), inside.byte_at(place)), (true, from));
                let piece = from - from % PIECE;
                assert_eq!(inside.place(piece, PIECE), Some(place - from % PIECE));
            }
            // What the kernel maps has no place of its own there.
            for address in [8 * GIB, 11 * GIB - PIECE] {
                assert_eq!(inside.place(address - kernel.base, PIECE), None);
            }
            assert!(!inside.has(inside.at() + kernel.len - 3 * GIB));
        }

        /// Of a window of addresses only what holds memory counts: 512 GiB of them are all that a
        /// processor with 39 bits of them has.
        fn x_fr33_a_window_wider_than_the_processors_addresses_has_a_place<E>() {
            let maps = Maps {
                start: 13 * GIB,
                count: 512,
                tables: 64 * MIB,
            };
            let memory = kernel();
            // The rest of a GiB before the window, and the host's own tables behind it.
            let len = maps.start + maps.count * GIB + 16 * MIB - memory.base;
            let kernel = Kernel {
                len,
                maps: Some(maps),
                ..memory
            };
            let inside = Inside::<E>::new(kernel.clone(), 1 << 39).unwrap();
            let held = len - 512 * GIB;
            assert!(inside.at() + held <= 1 << 39);
            assert!(inside.at() - E::TABLES_END >= held);
            let tables = inside.tables();
            let last = kernel.base + len - PAGE;
            let (place, _) = walk::<E>(&tables, last).unwrap();
            assert_eq!(place, inside.at() + held - PAGE);
            assert_eq!(inside.byte_at(place), len - PAGE);
            // The same addresses with memory behind each have none.
            assert!(Inside::<E>::new(
                Kernel {
                    maps: None,
                    ..kernel
                },
                1 << 39
            )
            .is_none());
        }

        fn x_fr2_mappings_that_no_table_can_lead_to_have_no_place<E>() {
            let place = |start, count, tables| {
                let maps = Some(Maps {
                    start,
                    count,
                    tables,
                });
                Inside::<E>::new(Kernel { maps, ..kernel() }, END).is_some()
            };
            assert!(place(9 * GIB, 2, PAGE));
            for (start, count, tables) in [
                (9 * GIB + PAGE, 2, PAGE),
                (9 * GIB, 0, PAGE),
                (9 * GIB, u64::MAX, PAGE),
                (9 * GIB, 2, 8),
                (9 * GIB, 2, 8 * GIB - PAGE),
                // Before the kernel's memory.
                (0, 1, PAGE),
                // Tables at addresses that only what the kernel maps has.
                (9 * GIB, 2, 5 * GIB),
            ] {
                assert!(
                    !place(start, count, tables),
                    "{start:#x} {count} {tables:#x}"
                );
            }
        }

        fn x_nfr5_the_kernels_tables_do_not_grow_with_its_memory<E>() {
            let sizes = [8, 64].map(|gib| {
                let len = gib * GIB;
                let inside = Inside::<E>::new(Kernel { len, ..kernel() }, 1 << 42).unwrap();
                inside.tables().len()
            });
            assert_eq!(sizes[0], sizes[1]);
            assert!(sizes[0] <= 48 << 10, "{sizes:?}");
        }

        fn x_fr2_the_kernel_leaves_the_process_as_much_room_as_it_takes<E>() {
            let inside = Inside::<E>::new(kernel(), 1 << 36).unwrap();
            assert!(inside.at() - E::TABLES_END >= kernel().len);
            assert!(inside.at() + kernel().len <= 1 << 36);
            // The process would have less than the kernel.
            let len = 40 * GIB;
            assert!(Inside::<E>::new(Kernel { len, ..kernel() }, 1 << 36).is_none());
        }

        fn x_fr2_only_whole_pieces_of_the_kernels_memory_have_a_place<E>() {
            let inside = Inside::<E>::new(kernel(), END).unwrap();
            assert_eq!(inside.place(PIECE, PIECE), Some(inside.at() + PIECE));
            for (from, len) in [
                (PAGE, PIECE),
                (0, PAGE),
                (0, 0),
                (8 * GIB, PIECE),
                (u64::MAX - PIECE + 1, PIECE),
            ] {
                assert_eq!(inside.place(from, len), None, "{from:#x} {len:#x}");
            }
            assert!(inside.is_constant(27 * MIB, PIECE));
            assert!(!inside.is_constant(27 * MIB + PIECE, PIECE));
        }

        fn x_nfr2_the_cost_counts_each_range_once<E>() {
            let kernel = Kernel {
                base: 4 * GIB,
                ..kernel()
            };
            let inside = Inside::<E>::new(kernel, END).unwrap();
            let at = inside.at();
            let pieces = [
                (at, PIECE),
                (at + PIECE, PIECE),
                // Over the end of a range into the next one.
                (at + 4 * MIB - PIECE, 2 * PIECE),
                (at + 4 * MIB + PIECE, PIECE),
                (at + 3 * GIB, PIECE),
            ];
            let cost = inside.cost(pieces.into_iter());
            assert_eq!(cost.attached, 6 * PIECE);
            assert_eq!(cost.tables, inside.tables().len() as u64);
            assert_eq!((cost.ranges, cost.wide_ranges), (4, 2));
        }
    }
}
