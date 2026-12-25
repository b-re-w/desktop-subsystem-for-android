//! Where in a compartment the host's memory is that a guest process has pages of.
//!
//! The host's memory is attached in blocks, and the process's page tables lead to the pages in
//! them ([`crate::tables`]). A block is there from the first page the process has in it until
//! the host lets go of the memory, so a process has far fewer blocks than pages, and what the
//! hypervisor does for each stays cheap. The code reaches no more of a block than the pages the
//! tables lead to.

use std::collections::BTreeMap;

/// The most a block holds.
pub const BLOCK: u64 = 2 << 20;
/// The places of small blocks lie close together: the hypervisor's own tables have a page for
/// each 2 MiB of the compartment that anything is in.
const SMALL: u64 = 64 << 10;

/// The blocks of one compartment.
pub struct Blocks {
    /// Where each is and its length, by the memory it is of and its number in that. An
    /// ordered map: one that hashes would have every guest process load the host's library of
    /// random numbers.
    places: BTreeMap<(usize, u64), (u64, u64)>,
    /// The places with no block that no processor remembers, the small ones apart.
    free: Vec<u64>,
    free_small: Vec<u64>,
    /// What blocks gave up and a processor may still remember the way to, with its length.
    left: Vec<(u64, u64)>,
    /// The lowest place that no block had yet, and the end of the last one.
    next: u64,
    end: u64,
}

impl Blocks {
    /// No blocks yet, and room for them from `from` to `end`.
    pub fn new(from: u64, end: u64) -> Self {
        debug_assert!(from % BLOCK == 0);
        Self {
            places: BTreeMap::new(),
            free: Vec::new(),
            free_small: Vec::new(),
            left: Vec::new(),
            next: from,
            end: end - end % BLOCK,
        }
    }

    /// Where block `index` of the memory at `base` is, and whether it is new there: the caller
    /// then attaches its `len` bytes. `None` when there is no room left.
    pub fn place(&mut self, base: usize, index: u64, len: u64) -> Option<(u64, bool)> {
        if let Some(&(at, there)) = self.places.get(&(base, index)) {
            debug_assert_eq!(there, len, "the memory was not released");
            return Some((at, false));
        }
        let at = match len <= SMALL {
            true => self.small()?,
            false => self.large()?,
        };
        self.places.insert((base, index), (at, len));
        Some((at, true))
    }

    fn large(&mut self) -> Option<u64> {
        self.free.pop().or_else(|| {
            let at = self.next;
            (at < self.end).then(|| self.next += BLOCK)?;
            Some(at)
        })
    }

    fn small(&mut self) -> Option<u64> {
        if self.free_small.is_empty() {
            let at = self.large()?;
            let places = (0..BLOCK / SMALL).rev();
            self.free_small
                .extend(places.map(|place| at + place * SMALL));
        }
        self.free_small.pop()
    }

    /// The first `count` blocks of the memory at `base` are not there any more: where those that
    /// were are, and the length of each, for the caller to detach.
    pub fn release(&mut self, base: usize, count: u64) -> Vec<(u64, u64)> {
        let released: Vec<(u64, u64)> = (0..count)
            .filter_map(|index| self.places.remove(&(base, index)))
            .collect();
        self.left.extend(&released);
        released
    }

    /// No processor remembers the way to what was released before.
    pub fn forgotten(&mut self) {
        for (at, len) in self.left.drain(..) {
            match len <= SMALL {
                true => self.free_small.push(at),
                false => self.free.push(at),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FROM: u64 = 1 << 30;

    #[test]
    fn fr52_a_place_is_another_blocks_only_once_the_first_is_forgotten() {
        let mut blocks = Blocks::new(FROM, FROM + 2 * BLOCK);
        let (first, new) = blocks.place(0x1000, 3, BLOCK).unwrap();
        assert!(new);
        assert_eq!(blocks.place(0x1000, 3, BLOCK), Some((first, false)));
        let (second, new) = blocks.place(0x1000, 4, BLOCK).unwrap();
        assert!(new && second != first);
        assert_eq!(blocks.place(0x2000, 0, BLOCK), None, "there is no room");
        assert_eq!(blocks.release(0x1000, 4), [(first, BLOCK)]);
        assert_eq!(blocks.place(0x2000, 0, BLOCK), None);
        blocks.forgotten();
        assert_eq!(blocks.place(0x2000, 0, BLOCK), Some((first, true)));
    }

    #[test]
    fn nfr1_small_blocks_share_what_the_hypervisor_keeps_for_a_large_one() {
        let mut blocks = Blocks::new(FROM, FROM + 2 * BLOCK);
        for n in 0..32 {
            let (at, _) = blocks.place(n, 0, SMALL).unwrap();
            assert_eq!(at / BLOCK, FROM / BLOCK);
        }
        for n in 32..64 {
            assert!(blocks.place(n, 0, SMALL).is_some());
        }
        assert_eq!(blocks.place(64, 0, SMALL), None);
        assert_eq!(blocks.release(1, 1), [(FROM + SMALL, SMALL)]);
        blocks.forgotten();
        assert_eq!(blocks.place(64, 0, SMALL), Some((FROM + SMALL, true)));
    }
}
