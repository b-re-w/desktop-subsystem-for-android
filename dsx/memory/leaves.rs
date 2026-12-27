//! The runs of a process's address space in little memory, for a process that may ask its allocator
//! for it.
//!
//! A process keeps one run for each piece of what its guest maps, and a large one has tens of
//! thousands. The standard library's map ([`std::collections::BTreeMap`]) has room for eleven in
//! each node and leaves close to half of it empty when they come in order, as mappings do, so a run
//! takes about 70 bytes there. Here a run is [`Packed`] into 20, side by side with those next to it
//! in leaves that are nearly full, and one record of 32 bytes leads to each leaf. To find one is
//! two searches by halves, over the leaves and in one of them.

use crate::access::Access;
use crate::space::{Run, Source};
use crate::PAGE;

/// The most runs in a leaf. To put one in moves half of these at most half the time: 1 KiB.
const MOST: usize = 128;
/// How many more runs a leaf has room for once it has to grow.
const STEP: usize = 16;

/// A run and where it starts, in 157 bits: the page of the guest's address, of which an address has
/// 48 bits, in 36, the page in what it comes from in 52, how many pages in 32, the file in 32, and
/// 5 for what it comes from and the access.
#[derive(Clone, Copy)]
struct Packed {
    guest: u32,
    /// From the lowest bit: 4 more bits of the guest's page, 20 more of `at`, 2 for the source, and
    /// one each for reading, writing and executing.
    rest: u32,
    at: u32,
    pages: u32,
    file: u32,
}

const POOL: u32 = 0;
const OWN: u32 = 1;
const FILE: u32 = 2;

impl Packed {
    /// `run` at `start`, both in whole pages.
    fn of(start: u64, run: Run) -> Self {
        let (guest, at) = (start / PAGE, run.at / PAGE);
        assert!(guest >> 36 == 0, "no guest has the address {start:#x}");
        let pages = u32::try_from(run.pages).expect("a run is no longer than Runs::LONGEST");
        let (kind, file) = match run.from {
            Source::Pool => (POOL, 0),
            Source::Own => (OWN, 0),
            Source::File(file) => (FILE, file),
        };
        let Access {
            read,
            write,
            execute,
        } = run.access;
        Packed {
            guest: guest as u32,
            rest: (guest >> 32) as u32
                | ((at >> 32) as u32) << 4
                | kind << 24
                | u32::from(read) << 26
                | u32::from(write) << 27
                | u32::from(execute) << 28,
            at: at as u32,
            pages,
            file,
        }
    }

    fn start(&self) -> u64 {
        (u64::from(self.rest & 0xF) << 32 | u64::from(self.guest)) * PAGE
    }

    fn run(&self) -> Run {
        let bit = |bit: u32| self.rest >> bit & 1 == 1;
        Run {
            pages: self.pages.into(),
            from: match self.rest >> 24 & 3 {
                POOL => Source::Pool,
                OWN => Source::Own,
                _ => Source::File(self.file),
            },
            at: (u64::from(self.rest >> 4 & 0xF_FFFF) << 32 | u64::from(self.at)) * PAGE,
            access: Access {
                read: bit(26),
                write: bit(27),
                execute: bit(28),
            },
        }
    }

    fn both(&self) -> (u64, Run) {
        (self.start(), self.run())
    }
}

/// Runs that follow each other, at least one, and where the first starts.
struct Leaf {
    first: u64,
    runs: Vec<Packed>,
}

impl Leaf {
    fn of(runs: Vec<Packed>) -> Self {
        Leaf {
            first: runs[0].start(),
            runs,
        }
    }

    /// How many of its runs start before `key`.
    fn before(&self, key: u64) -> usize {
        self.runs.partition_point(|run| run.start() < key)
    }

    /// Puts `run` in at `place`. There is room in the leaf.
    fn put(&mut self, place: usize, run: Packed) {
        if self.runs.len() == self.runs.capacity() {
            self.runs.reserve_exact(STEP);
        }
        self.runs.insert(place, run);
        self.first = self.runs[0].start();
    }
}

/// Runs by where they start, no two at one place.
#[derive(Default)]
pub(crate) struct Leaves(Vec<Leaf>);

impl Leaves {
    /// How many leaves start at `key` or before it. The last of them is where `key` is, if it is
    /// anywhere.
    fn up_to(&self, key: u64) -> usize {
        self.0.partition_point(|leaf| leaf.first <= key)
    }

    /// How many bytes of this process's memory the runs take.
    pub(crate) fn bytes(&self) -> usize {
        let runs = |leaf: &Leaf| leaf.runs.capacity() * size_of::<Packed>();
        self.0.capacity() * size_of::<Leaf>() + self.0.iter().map(runs).sum::<usize>()
    }

    /// Joins leaf `index` with the one after it, if both together leave room for more.
    fn join(&mut self, index: usize) -> bool {
        let Some([one, next]) = self.0.get(index..index + 2) else {
            return false;
        };
        if one.runs.len() + next.runs.len() > MOST * 3 / 4 {
            return false;
        }
        let next = self.0.remove(index + 1);
        let one = &mut self.0[index].runs;
        one.reserve_exact(next.runs.len());
        one.extend(next.runs);
        true
    }

    /// Every run, by where it starts.
    pub(crate) fn all(&self) -> impl Iterator<Item = (u64, Run)> + '_ {
        (self.0.iter()).flat_map(|leaf| leaf.runs.iter().map(Packed::both))
    }

    /// The run that starts last of those at or before `key`, with where it starts.
    pub(crate) fn floor(&self, key: u64) -> Option<(u64, Run)> {
        let leaf = &self.0[self.up_to(key).checked_sub(1)?];
        let place = leaf.runs.partition_point(|run| run.start() <= key);
        // The leaf's first run starts at `key` or before it.
        Some(leaf.runs[place - 1].both())
    }

    /// The run that starts first of those at or after `key`, with where it starts.
    pub(crate) fn ceiling(&self, key: u64) -> Option<(u64, Run)> {
        let next = self.up_to(key);
        if let Some(leaf) = next.checked_sub(1).map(|index| &self.0[index]) {
            if let Some(run) = leaf.runs.get(leaf.before(key)) {
                return Some(run.both());
            }
        }
        Some(self.0.get(next)?.runs[0].both())
    }

    /// Puts `run` in at `key`, in place of one that starts there.
    pub(crate) fn insert(&mut self, key: u64, run: Run) {
        let run = Packed::of(key, run);
        if self.0.is_empty() {
            let mut runs = Vec::new();
            runs.reserve_exact(STEP);
            runs.push(run);
            self.0.push(Leaf::of(runs));
            return;
        }
        let index = self.up_to(key).saturating_sub(1);
        let leaf = &mut self.0[index];
        let place = leaf.before(key);
        if let Some(there) = leaf.runs.get_mut(place) {
            if there.start() == key {
                *there = run;
                return;
            }
        }
        if leaf.runs.len() < MOST {
            leaf.put(place, run);
            return;
        }
        if place == MOST {
            // Behind a full leaf: what comes in order fills one after the other.
            match self.0.get_mut(index + 1) {
                Some(next) if next.runs.len() < MOST => next.put(0, run),
                _ => {
                    let mut runs = Vec::new();
                    runs.reserve_exact(STEP);
                    runs.push(run);
                    self.0.insert(index + 1, Leaf::of(runs));
                }
            }
            return;
        }
        let half = MOST / 2;
        // A list of its own length, and the first half gives up what the second took.
        let second = leaf.runs[half..].to_vec();
        leaf.runs.truncate(half);
        leaf.runs.shrink_to(half + STEP);
        let mut second = Leaf::of(second);
        match place.checked_sub(half) {
            Some(place) if place > 0 => second.put(place, run),
            _ => leaf.put(place, run),
        }
        self.0.insert(index + 1, second);
    }

    /// Takes out the run that starts at `key`.
    pub(crate) fn remove(&mut self, key: u64) -> Option<Run> {
        let index = self.up_to(key).checked_sub(1)?;
        let leaf = &mut self.0[index];
        let place = leaf.before(key);
        if leaf.runs.get(place)?.start() != key {
            return None;
        }
        let removed = leaf.runs.remove(place).run();
        let Some(first) = leaf.runs.first() else {
            self.0.remove(index);
            return Some(removed);
        };
        leaf.first = first.start();
        let few = leaf.runs.len() < MOST / 4;
        if few && (self.join(index) || index > 0 && self.join(index - 1)) {
            return Some(removed);
        }
        let runs = &mut self.0[index].runs;
        if runs.capacity() - runs.len() > 2 * STEP {
            runs.shrink_to(runs.len() + STEP);
        }
        Some(removed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    /// Some run, another for each `seed`, as large as they come.
    fn run(seed: u64) -> Run {
        let bit = |bit: u32| seed >> bit & 1 == 1;
        Run {
            pages: (seed >> 32).max(1),
            from: match seed % 3 {
                0 => Source::Pool,
                1 => Source::Own,
                _ => Source::File(!(seed as u32)),
            },
            at: seed.rotate_left(17) & !(PAGE - 1),
            access: Access {
                read: bit(3),
                write: bit(4),
                execute: bit(5),
            },
        }
    }

    #[test]
    fn nfr1_the_leaves_keep_the_same_runs_as_the_hosts_own_map() {
        let (mut leaves, mut map) = (Leaves::default(), BTreeMap::new());
        let mut seed = 12345u64;
        for step in 0..60_000 {
            seed = (seed.wrapping_mul(6364136223846793005)).wrapping_add(1442695040888963407);
            // Up to the last page an address has bits for.
            let place = |seed: u64| ((1 << 36) - 1 - (seed >> 33) % 3000) * PAGE;
            let key = place(seed);
            // More come than go at first, then the other way round, so that leaves split and join.
            if (seed >> 20) % 8 < if step < 30_000 { 6 } else { 2 } {
                leaves.insert(key, run(seed));
                map.insert(key, run(seed));
            } else {
                assert_eq!(leaves.remove(key), map.remove(&key));
            }
            let probe = place(seed.rotate_left(9));
            let floor = map.range(..=probe).next_back();
            assert_eq!(leaves.floor(probe), floor.map(|(&key, &run)| (key, run)));
            let ceiling = map.range(probe..).next();
            assert_eq!(leaves.ceiling(probe), ceiling.map(|(&at, &run)| (at, run)));
        }
        let kept: usize = leaves.0.iter().map(|leaf| leaf.runs.len()).sum();
        assert_eq!(kept, map.len());
        for key in map.into_keys() {
            assert!(leaves.remove(key).is_some());
        }
        assert_eq!((leaves.0.len(), leaves.floor(u64::MAX)), (0, None));
    }

    #[test]
    fn nfr1_a_run_takes_a_third_of_what_the_hosts_own_map_takes() {
        let mut leaves = Leaves::default();
        for page in 0..10_000 {
            leaves.insert(2 * page * PAGE, run(page));
        }
        assert!(leaves.bytes() < 10_000 * 24, "{} bytes", leaves.bytes());
        // Every tenth stays, and they give back what the others took.
        for page in (0..10_000).filter(|page| page % 10 != 0) {
            leaves.remove(2 * page * PAGE).unwrap();
        }
        assert!(leaves.bytes() < 1_000 * 60, "{} bytes", leaves.bytes());
    }
}
