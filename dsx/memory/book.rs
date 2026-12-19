//! Ordered maps from an address to a small value, for what an address space keeps of its runs.
//!
//! [`Ordered`] is what the bookkeeping asks of such a map. The host's own map
//! ([`std::collections::BTreeMap`]) is one, and [`Book`] is another, which keeps its entries in
//! memory its owner gives it and never asks the program's allocator for any: a host whose guest
//! code reaches its address space from a signal handler keeps its books there, since the handler
//! may not take anything from the allocator.
//!
//! A [`Book`] is a treap: a binary search tree by key whose nodes are also a heap by a priority
//! that looks random (a hash of the node's place), so that it is balanced however the keys come.
//! Its nodes are entries of an array in the given memory, and a node that is let go of goes on a
//! list of free ones that the next entry takes first: the memory touched is as much as the most
//! entries it held at once.

use std::collections::BTreeMap;
use std::io::{ErrorKind, Result};

/// What an address space asks of an ordered map from an address to a value.
pub(crate) trait Ordered<V: Copy> {
    /// The entry with the greatest key at or below `key`.
    fn floor(&self, key: u64) -> Option<(u64, V)>;
    /// The entry with the least key at or above `key`.
    fn ceiling(&self, key: u64) -> Option<(u64, V)>;
    /// Has `key` hold `value`, whatever it held. An error when there is no room for it.
    fn insert(&mut self, key: u64, value: V) -> Result<()>;
    /// Takes away the entry of `key`, and returns its value.
    fn remove(&mut self, key: u64) -> Option<V>;
    /// Takes away every entry.
    fn clear(&mut self);
}

impl<V: Copy> Ordered<V> for BTreeMap<u64, V> {
    fn floor(&self, key: u64) -> Option<(u64, V)> {
        (self.range(..=key).next_back()).map(|(&key, &value)| (key, value))
    }

    fn ceiling(&self, key: u64) -> Option<(u64, V)> {
        self.range(key..).next().map(|(&key, &value)| (key, value))
    }

    fn insert(&mut self, key: u64, value: V) -> Result<()> {
        BTreeMap::insert(self, key, value);
        Ok(())
    }

    fn remove(&mut self, key: u64) -> Option<V> {
        BTreeMap::remove(self, &key)
    }

    fn clear(&mut self) {
        BTreeMap::clear(self)
    }
}

/// No node.
const NONE: u32 = u32::MAX;

/// One entry of a [`Book`], and its place in the tree.
#[derive(Clone, Copy)]
pub(crate) struct Node<V> {
    key: u64,
    value: V,
    left: u32,
    right: u32,
}

/// An ordered map in memory its owner gives it, of as many entries as it was made for.
pub(crate) struct Book<V> {
    nodes: *mut Node<V>,
    capacity: u32,
    /// How many nodes were ever taken: those above are untouched.
    used: u32,
    /// The first of the nodes that were let go of, each naming the next in `left`.
    free: u32,
    root: u32,
}

// SAFETY: the book's memory is its own, reached only through `&self` and `&mut self`.
unsafe impl<V: Send> Send for Book<V> {}

impl<V: Copy> Book<V> {
    /// The most entries a book holds: its places are below [`NONE`].
    pub(crate) const MOST: u64 = NONE as u64;

    /// How many bytes a book of `capacity` entries takes.
    pub(crate) fn bytes_for(capacity: u32) -> u64 {
        std::mem::size_of::<Node<V>>() as u64 * u64::from(capacity)
    }

    /// An empty book of up to `capacity` entries in the memory at `at`.
    ///
    /// # Safety
    ///
    /// The [`Book::bytes_for`] bytes at `at` may be read and written, are aligned for a node,
    /// and are the book's alone for as long as it lives.
    pub(crate) unsafe fn new(at: *mut u8, capacity: u32) -> Self {
        debug_assert!(at as usize % std::mem::align_of::<Node<V>>() == 0);
        Self {
            nodes: at.cast(),
            capacity,
            used: 0,
            free: NONE,
            root: NONE,
        }
    }

    /// The memory the book has touched: where it begins, and how many bytes.
    pub(crate) fn touched(&self) -> (*mut u8, u64) {
        (self.nodes.cast(), Self::bytes_for(self.used))
    }

    fn node(&self, index: u32) -> &Node<V> {
        debug_assert!(index < self.used);
        // SAFETY: a node the book took, in its memory.
        unsafe { &*self.nodes.add(index as usize) }
    }

    fn node_mut(&mut self, index: u32) -> &mut Node<V> {
        debug_assert!(index < self.used);
        // SAFETY: as above, and the book is borrowed mutably.
        unsafe { &mut *self.nodes.add(index as usize) }
    }

    /// The priority of the node at `index`: a hash of the place (murmur3's finalizer).
    fn priority(index: u32) -> u32 {
        let mut x = index ^ 0x9e37_79b9;
        x ^= x >> 16;
        x = x.wrapping_mul(0x85eb_ca6b);
        x ^= x >> 13;
        x = x.wrapping_mul(0xc2b2_ae35);
        x ^ (x >> 16)
    }

    /// A node for `key` and `value`, from those let go of first.
    fn take_node(&mut self, key: u64, value: V) -> Result<u32> {
        let index = if self.free != NONE {
            let index = self.free;
            self.free = self.node(index).left;
            index
        } else if self.used < self.capacity {
            self.used += 1;
            self.used - 1
        } else {
            return Err(ErrorKind::OutOfMemory.into());
        };
        let node = Node {
            key,
            value,
            left: NONE,
            right: NONE,
        };
        // SAFETY: the node is the book's, and nobody reads it while it is written.
        unsafe { self.nodes.add(index as usize).write(node) };
        Ok(index)
    }

    fn let_go(&mut self, index: u32) {
        let free = self.free;
        self.node_mut(index).left = free;
        self.free = index;
    }

    /// The tree `tree` in two: the keys below `key`, and those at or above it.
    fn split(&mut self, tree: u32, key: u64) -> (u32, u32) {
        if tree == NONE {
            return (NONE, NONE);
        }
        if self.node(tree).key < key {
            let (left, right) = self.split(self.node(tree).right, key);
            self.node_mut(tree).right = left;
            (tree, right)
        } else {
            let (left, right) = self.split(self.node(tree).left, key);
            self.node_mut(tree).left = right;
            (left, tree)
        }
    }

    /// One tree of `low` and `high`, every key of `low` being below every key of `high`.
    fn merge(&mut self, low: u32, high: u32) -> u32 {
        if low == NONE {
            return high;
        }
        if high == NONE {
            return low;
        }
        if Self::priority(low) > Self::priority(high) {
            let right = self.merge(self.node(low).right, high);
            self.node_mut(low).right = right;
            low
        } else {
            let left = self.merge(low, self.node(high).left);
            self.node_mut(high).left = left;
            high
        }
    }

    fn find(&self, key: u64) -> u32 {
        let mut tree = self.root;
        while tree != NONE {
            let node = self.node(tree);
            if key == node.key {
                return tree;
            }
            tree = if key < node.key {
                node.left
            } else {
                node.right
            };
        }
        NONE
    }
}

impl<V: Copy> Ordered<V> for Book<V> {
    fn floor(&self, key: u64) -> Option<(u64, V)> {
        let (mut tree, mut found) = (self.root, None);
        while tree != NONE {
            let node = self.node(tree);
            if node.key <= key {
                found = Some((node.key, node.value));
                tree = node.right;
            } else {
                tree = node.left;
            }
        }
        found
    }

    fn ceiling(&self, key: u64) -> Option<(u64, V)> {
        let (mut tree, mut found) = (self.root, None);
        while tree != NONE {
            let node = self.node(tree);
            if node.key >= key {
                found = Some((node.key, node.value));
                tree = node.left;
            } else {
                tree = node.right;
            }
        }
        found
    }

    fn insert(&mut self, key: u64, value: V) -> Result<()> {
        let there = self.find(key);
        if there != NONE {
            self.node_mut(there).value = value;
            return Ok(());
        }
        let node = self.take_node(key, value)?;
        let (low, high) = self.split(self.root, key);
        let low = self.merge(low, node);
        self.root = self.merge(low, high);
        Ok(())
    }

    fn remove(&mut self, key: u64) -> Option<V> {
        let (low, rest) = self.split(self.root, key);
        let (found, high) = match key.checked_add(1) {
            Some(next) => self.split(rest, next),
            None => (rest, NONE),
        };
        self.root = self.merge(low, high);
        if found == NONE {
            return None;
        }
        let value = self.node(found).value;
        self.let_go(found);
        Some(value)
    }

    fn clear(&mut self) {
        self.root = NONE;
        self.free = NONE;
        self.used = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A book of `capacity` entries in memory of the test's.
    fn book(capacity: u32) -> (Vec<Node<u64>>, Book<u64>) {
        let mut memory: Vec<Node<u64>> = Vec::with_capacity(capacity as usize);
        // SAFETY: the vector's memory is the book's while the test keeps both.
        let book = unsafe { Book::new(memory.as_mut_ptr().cast(), capacity) };
        (memory, book)
    }

    #[test]
    fn fr49_a_book_keeps_the_same_entries_as_the_hosts_own_map() {
        let (_memory, mut book) = book(512);
        let mut map = BTreeMap::new();
        let mut seed = 12345u64;
        for _ in 0..20_000 {
            seed = (seed.wrapping_mul(6364136223846793005)).wrapping_add(1442695040888963407);
            let key = (seed >> 33) % 600;
            match (seed >> 20) % 3 {
                0 | 1 if map.len() < 512 || map.contains_key(&key) => {
                    Ordered::insert(&mut book, key, seed).unwrap();
                    Ordered::insert(&mut map, key, seed).unwrap();
                }
                _ => assert_eq!(Ordered::remove(&mut book, key), map.remove(&key)),
            }
            let probe = (seed >> 7) % 620;
            assert_eq!(book.floor(probe), Ordered::floor(&map, probe));
            assert_eq!(book.ceiling(probe), Ordered::ceiling(&map, probe));
        }
    }

    #[test]
    fn fr49_a_full_book_refuses_a_new_entry_and_takes_one_again_once_one_goes() {
        let (_memory, mut book) = book(2);
        book.insert(1, 1).unwrap();
        book.insert(2, 2).unwrap();
        book.insert(2, 3).unwrap();
        assert!(book.insert(3, 3).is_err());
        assert_eq!(book.remove(1), Some(1));
        book.insert(3, 3).unwrap();
        assert_eq!(book.floor(u64::MAX), Some((3, 3)));
        book.clear();
        assert_eq!(book.ceiling(0), None);
    }
}
