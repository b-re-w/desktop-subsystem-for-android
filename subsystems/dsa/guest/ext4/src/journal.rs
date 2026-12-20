//! An ext4 journal replayed as the kernel's recovery (jbd2) replays it, without writing the disk.
//!
//! A file system that was not unmounted keeps the last changes to its metadata in its journal
//! only. [`replay`] reads the journal from where its superblock says the log starts, as the
//! kernel does: one transaction after another while each block carries the journal's magic
//! number and the next sequence number, a transaction counting only once its commit block is
//! there (and, with the journal's checksums, every checksum holds). Blocks a later transaction
//! revoked are left out. What it finds is where the newest copy of each block is in the journal:
//! a reader takes those blocks from there ([`Replay::block`]), and the disk is never written.

use std::collections::HashMap;

use crate::files::{extents, inode_offset, Extent, Inode};
use crate::{crc32c, u32_at, Group, Layout, ReadDevice, SB_CHECKSUM};

/// The magic number a journal block starts with.
pub const JOURNAL_MAGIC: u32 = 0xC03B_3998;
const DESCRIPTOR: u32 = 1;
const COMMIT: u32 = 2;
const SUPERBLOCK_V1: u32 = 3;
const SUPERBLOCK_V2: u32 = 4;
const REVOKE: u32 = 5;
const FEATURE_64BIT: u32 = 0x2;
const FEATURE_CSUM_V2: u32 = 0x8;
const FEATURE_CSUM_V3: u32 = 0x10;
const FEATURE_FAST_COMMIT: u32 = 0x20;
/// The fast commit blocks a journal has when its superblock names no number.
const DEFAULT_FAST_COMMIT_BLOCKS: u64 = 256;
const TAG_ESCAPE: u32 = 0x1;
const TAG_SAME_UUID: u32 = 0x2;
const TAG_LAST: u32 = 0x8;
/// The journal superblock's size, which its checksum covers.
const JOURNAL_SUPERBLOCK_BYTES: usize = 1024;
/// Where the journal superblock keeps its checksum.
const JOURNAL_SB_CHECKSUM: usize = 0xFC;
/// ext4's `INCOMPAT_RECOVER`: the journal has to be replayed.
pub const INCOMPAT_RECOVER: u32 = 0x0004;
/// ext4's `RO_COMPAT_METADATA_CSUM`.
const METADATA_CSUM: u32 = 0x0400;

fn be32(b: &[u8], at: usize) -> u32 {
    u32::from_be_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

fn be16(b: &[u8], at: usize) -> u32 {
    u32::from(u16::from_be_bytes([b[at], b[at + 1]]))
}

/// Whether the file system whose superblock is `sb` has a journal to replay.
pub fn needs_replay(sb: &[u8]) -> bool {
    u32_at(sb, 0x60) & INCOMPAT_RECOVER != 0
}

/// The superblock `sb` as it is once its journal was replayed: without `INCOMPAT_RECOVER`, its
/// checksum made again when it has one.
pub fn mark_replayed(sb: &mut [u8]) {
    let incompat = u32_at(sb, 0x60) & !INCOMPAT_RECOVER;
    sb[0x60..0x64].copy_from_slice(&incompat.to_le_bytes());
    if u32_at(sb, 0x64) & METADATA_CSUM != 0 {
        let sum = crc32c(!0, &sb[..SB_CHECKSUM]);
        sb[SB_CHECKSUM..SB_CHECKSUM + 4].copy_from_slice(&sum.to_le_bytes());
    }
}

/// What a journal's replay leaves: the blocks the journal holds the newest copy of.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Replay {
    /// For each block of the file system: the offset of its copy on the device, and whether
    /// its first four bytes were escaped (they are the journal's magic number then).
    blocks: HashMap<u64, (u64, bool)>,
    /// Where the journal's superblock is on the device.
    superblock: u64,
    /// The sequence number the journal goes on from.
    next_sequence: u32,
    /// The transactions replayed.
    pub transactions: u32,
}

impl Replay {
    /// Where the newest copy of the file system's block `block` is, if the journal holds one:
    /// its offset on the device and whether its first four bytes are to be put back
    /// ([`Replay::restore`]).
    pub fn block(&self, block: u64) -> Option<(u64, bool)> {
        self.blocks.get(&block).copied()
    }

    /// The blocks the journal holds copies of.
    pub fn len(&self) -> usize {
        self.blocks.len()
    }

    pub fn is_empty(&self) -> bool {
        self.blocks.is_empty()
    }

    /// Puts back the first four bytes of a block the journal escaped.
    pub fn restore(bytes: &mut [u8]) {
        bytes[..4].copy_from_slice(&JOURNAL_MAGIC.to_be_bytes());
    }

    /// Where the journal's superblock is on the device.
    pub fn superblock_offset(&self) -> u64 {
        self.superblock
    }

    /// The journal superblock `jsb` as the kernel leaves it after a replay: no log to replay,
    /// the next transaction numbered after the last one replayed, its checksum made again.
    pub fn clean_superblock(&self, jsb: &mut [u8]) {
        jsb[0x18..0x1C].copy_from_slice(&self.next_sequence.to_be_bytes());
        jsb[0x1C..0x20].copy_from_slice(&0u32.to_be_bytes());
        if be32(jsb, 4) == SUPERBLOCK_V2
            && be32(jsb, 0x28) & (FEATURE_CSUM_V2 | FEATURE_CSUM_V3) != 0
        {
            jsb[JOURNAL_SB_CHECKSUM..JOURNAL_SB_CHECKSUM + 4].fill(0);
            let sum = crc32c(!0, &jsb[..JOURNAL_SUPERBLOCK_BYTES]);
            jsb[JOURNAL_SB_CHECKSUM..JOURNAL_SB_CHECKSUM + 4].copy_from_slice(&sum.to_be_bytes());
        }
    }
}

/// One committed transaction: the blocks it wrote (the file system's block, where its copy is
/// in the log, escaped, the checksum held) and those it revoked.
struct Transaction {
    sequence: u32,
    writes: Vec<(u64, u64, bool, bool)>,
}

/// Whether `a` comes after `b`, as transaction numbers wrap.
fn after(a: u32, b: u32) -> bool {
    (a.wrapping_sub(b) as i32) > 0
}

/// Replays the journal of the file system whose superblock is `sb`, with its group
/// descriptors `groups`, on the device read with `read`.
pub fn replay(
    layout: &Layout,
    sb: &[u8],
    groups: &[Group],
    read: &mut ReadDevice,
) -> Result<Replay, String> {
    let bs = layout.block_bytes;
    let number = u64::from(u32_at(sb, 0xE0));
    if number == 0 {
        return Err("its journal is on another device".into());
    }
    let mut raw = vec![0u8; layout.inode_bytes as usize];
    read(inode_offset(layout, groups, number)?, &mut raw)
        .map_err(|e| format!("the journal's inode could not be read: {e}"))?;
    let map = extents(layout, Inode(&raw), read).map_err(|why| format!("the journal: {why}"))?;
    // Where the journal's block `n` is on the device.
    let place = |n: u64| -> Result<u64, String> {
        let at = map.partition_point(|e: &Extent| e.logical + e.len <= n);
        match map.get(at) {
            Some(e) if e.logical <= n => Ok((e.start + n - e.logical) * bs),
            _ => Err(format!("the journal has no block {n}")),
        }
    };
    let mut jsb = vec![0u8; bs as usize];
    let superblock = place(0)?;
    read(superblock, &mut jsb).map_err(|e| format!("the journal could not be read: {e}"))?;
    let kind = be32(&jsb, 4);
    if be32(&jsb, 0) != JOURNAL_MAGIC || !matches!(kind, SUPERBLOCK_V1 | SUPERBLOCK_V2) {
        return Err("the journal has no superblock".into());
    }
    if u64::from(be32(&jsb, 0xC)) != bs {
        return Err("the journal's blocks are not the file system's".into());
    }
    let (maxlen, first) = (u64::from(be32(&jsb, 0x10)), u64::from(be32(&jsb, 0x14)));
    let (mut sequence, start) = (be32(&jsb, 0x18), u64::from(be32(&jsb, 0x1C)));
    let incompat = if kind == SUPERBLOCK_V2 {
        be32(&jsb, 0x28)
    } else {
        0
    };
    let mut last = maxlen;
    if incompat & FEATURE_FAST_COMMIT != 0 {
        let fast = match u64::from(be32(&jsb, 0x54)) {
            0 => DEFAULT_FAST_COMMIT_BLOCKS,
            n => n,
        };
        last = maxlen.saturating_sub(fast);
    }
    if first == 0 || first >= last || maxlen > map.last().map_or(0, |e| e.logical + e.len) {
        return Err("the journal's superblock does not fit the journal".into());
    }
    let mut replayed = Replay {
        blocks: HashMap::new(),
        superblock,
        next_sequence: sequence,
        transactions: 0,
    };
    if start == 0 {
        // Nothing was left in the log.
        return Ok(replayed);
    }
    if start < first || start >= last {
        return Err("the journal's log starts outside it".into());
    }
    if incompat & FEATURE_FAST_COMMIT != 0 {
        // A fast commit is replayed by ext4 itself, from what it knows of its inodes.
        return Err("its journal keeps fast commits, which only the guest's kernel replays".into());
    }
    let v3 = incompat & FEATURE_CSUM_V3 != 0;
    let checked = incompat & (FEATURE_CSUM_V2 | FEATURE_CSUM_V3) != 0;
    let wide = incompat & FEATURE_64BIT != 0;
    let seed = crc32c(!0, &jsb[0x30..0x40]);
    let tag_bytes = if v3 {
        16
    } else {
        12 + if checked { 2 } else { 0 } - if wide { 0 } else { 4 }
    };
    let next = |b: u64| if b + 1 >= last { first } else { b + 1 };
    // The checksum of a block whose own checksum is the four bytes at `at`, taken as zeros.
    let block_sum = |block: &[u8], at: usize| {
        let c = crc32c(seed, &block[..at]);
        let c = crc32c(c, &[0; 4]);
        crc32c(c, &block[at + 4..])
    };

    let mut block = vec![0u8; bs as usize];
    let mut done: Vec<Transaction> = Vec::new();
    let mut revoked: HashMap<u64, u32> = HashMap::new();
    let mut writes: Vec<(u64, u64, bool, bool)> = Vec::new();
    let mut revokes: Vec<u64> = Vec::new();
    let mut b = start;
    // The log holds at most every block of the journal once.
    let mut budget = last - first;
    'log: while budget > 0 {
        budget -= 1;
        read(place(b)?, &mut block).map_err(|e| format!("the journal could not be read: {e}"))?;
        if be32(&block, 0) != JOURNAL_MAGIC || be32(&block, 8) != sequence {
            break;
        }
        match be32(&block, 4) {
            DESCRIPTOR => {
                let end = bs as usize - if checked { 4 } else { 0 };
                if checked && block_sum(&block, end) != be32(&block, end) {
                    break;
                }
                let mut at = 12;
                let mut data = b;
                while at + tag_bytes <= end {
                    let low = u64::from(be32(&block, at));
                    let (flags, sum) = if v3 {
                        (be32(&block, at + 4), be32(&block, at + 12))
                    } else {
                        (be16(&block, at + 6), be16(&block, at + 4))
                    };
                    let high = if wide {
                        u64::from(be32(&block, at + 8))
                    } else {
                        0
                    };
                    data = next(data);
                    if budget == 0 {
                        break 'log;
                    }
                    budget -= 1;
                    let mut ok = true;
                    if checked {
                        let mut copy = vec![0u8; bs as usize];
                        read(place(data)?, &mut copy)
                            .map_err(|e| format!("the journal could not be read: {e}"))?;
                        let c = crc32c(crc32c(seed, &sequence.to_be_bytes()), &copy);
                        ok = if v3 { c == sum } else { c & 0xFFFF == sum };
                    }
                    writes.push((low | high << 32, place(data)?, flags & TAG_ESCAPE != 0, ok));
                    at += tag_bytes;
                    if flags & TAG_SAME_UUID == 0 {
                        at += 16;
                    }
                    if flags & TAG_LAST != 0 {
                        break;
                    }
                }
                b = next(data);
            }
            COMMIT => {
                if checked && block_sum(&block, 16) != be32(&block, 16) {
                    break;
                }
                for record in revokes.drain(..) {
                    let seen = revoked.entry(record).or_insert(sequence);
                    if after(sequence, *seen) {
                        *seen = sequence;
                    }
                }
                done.push(Transaction {
                    sequence,
                    writes: std::mem::take(&mut writes),
                });
                sequence = sequence.wrapping_add(1);
                b = next(b);
            }
            REVOKE => {
                let end = bs as usize - if checked { 4 } else { 0 };
                if checked && block_sum(&block, end) != be32(&block, end) {
                    break;
                }
                let count = (be32(&block, 12) as usize).min(end);
                let size = if wide { 8 } else { 4 };
                let mut at = 16;
                while at + size <= count {
                    let record = if wide {
                        u64::from(be32(&block, at)) << 32 | u64::from(be32(&block, at + 4))
                    } else {
                        u64::from(be32(&block, at))
                    };
                    revokes.push(record);
                    at += size;
                }
                b = next(b);
            }
            _ => break,
        }
    }
    for t in &done {
        for &(target, copy, escaped, ok) in &t.writes {
            if !ok || target >= layout.blocks_count {
                continue;
            }
            if revoked.get(&target).is_some_and(|r| !after(t.sequence, *r)) {
                continue;
            }
            replayed.blocks.insert(target, (copy, escaped));
        }
    }
    replayed.transactions = done.len() as u32;
    // The kernel numbers the first transaction after a recovery one past the end it found.
    replayed.next_sequence = sequence.wrapping_add(1);
    Ok(replayed)
}
