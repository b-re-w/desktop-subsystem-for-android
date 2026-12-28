//! Writing an uncompressed copy of an erofs file system, which the guest maps with DAX.
//!
//! The copy has the same tree, modes, owners, times, link counts and extended attributes as
//! the original (the SELinux labels and file capabilities among them), and every file's data
//! stored whole: `FLAT_PLAIN`, the layout erofs maps directly, for every inode. It is laid out
//! in one pass over the original's metadata ([`plan`]), and written in order ([`write`]), so
//! the same original always gives the same bytes:
//!
//! ```text
//! block 0              the superblock, at byte 1024
//! blocks 1 ..          the inodes (64 bytes each, extended) with their attributes inline,
//!                      in the order a walk of the tree first meets them; nid 0 is unused
//! after them           each inode's data in the same order, block aligned
//! ```
//!
//! For a disk that comes in pieces ([`Layout::Pieces`]) the data of each file as long as a piece or
//! longer begins with a piece. Then a file that changed its size moves only the few files up to the
//! next such one, and an update brings only their pieces: when the data follows on as above, one block
//! more in one file changes every piece after it. What is left free before such a file goes to small
//! files that come soon after it in the walk. A piece is the least that a host's disk gives back, so
//! what still stays free takes room there as soon as the rest of its piece does. The files of each app are together
//! after all others, in pieces of their own, so that an app can come and go alone.

use std::collections::{BTreeMap, HashMap};
use std::io::Write;

use dsx_files::pieces::PIECE;

use super::erofs_read::{
    Entry, Inode, Reader, Xattr, BLOCK, BLOCK_BITS, MAGIC, SUPERBLOCK_OFFSET, S_IFBLK, S_IFCHR,
    S_IFDIR, S_IFLNK, S_IFMT, S_IFREG,
};
use super::files::app_of;

const EXTENDED_INODE: u64 = 64;
const SLOT: u64 = 32;
const TYPE_FOLDER: u8 = 2;
/// How many of the next small files are looked at to fill what is free before a long one. With more,
/// less stays free, and a file that changed moves files farther away.
const NEAR: usize = 32;

/// Where the files' data goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Layout {
    /// One file after the other.
    Packed,
    /// Each long file from the start of a piece on, in a file system that begins `within` bytes into one.
    Pieces { within: u64 },
}

struct Node {
    inode: Inode,
    /// The path that the walk of the tree met it by first.
    path: String,
    /// The folder's entries with the copy's inode numbers, `.` and `..` among them.
    entries: Option<Vec<(Vec<u8>, u64, u8)>>,
    nid: u64,
    /// The data's size in the copy and its first block (0 for none).
    size: u64,
    block: u32,
    /// How many bytes stay free before it.
    gap: u64,
}

/// The layout of the copy of one file system.
pub struct Plan {
    nodes: Vec<Node>,
    /// The inodes in the order that their data is in.
    order: Vec<usize>,
    root: u64,
    meta_blocks: u64,
    total_blocks: u64,
    build_time: u64,
    build_time_nsec: u32,
    uuid: [u8; 16],
    volume_name: [u8; 16],
}

impl Plan {
    /// The copy's size in bytes.
    pub fn bytes(&self) -> u64 {
        self.total_blocks * BLOCK
    }

    /// Where `to`, which is laid out of the same file system another way, has what this copy has at the byte `at`.
    /// `None` for what no file has.
    pub(super) fn moved(&self, to: &Plan, at: u64) -> Option<u64> {
        let block = at / BLOCK;
        if block < 1 + self.meta_blocks {
            return Some(at);
        }
        // The order is that of the blocks. A file without data has none.
        let begins = |index: &usize| u64::from(self.nodes[*index].block);
        let with_data = self
            .order
            .iter()
            .filter(|index| self.nodes[**index].size > 0);
        let with_data: Vec<&usize> = with_data.collect();
        let after = with_data.partition_point(|index| begins(index) <= block);
        let index = *with_data[after.checked_sub(1)?];
        let inside = at - begins(&index) * BLOCK;
        (inside < self.nodes[index].size.next_multiple_of(BLOCK))
            .then(|| u64::from(to.nodes[index].block) * BLOCK + inside)
    }
}

impl Plan {
    /// Each file with data: its path, its first byte in the copy, and how long it is.
    pub(super) fn files(&self) -> impl Iterator<Item = (&str, u64, u64)> {
        let files = (self.nodes.iter()).filter(|node| node.entries.is_none() && node.size > 0);
        files.map(|node| (&*node.path, u64::from(node.block) * BLOCK, node.size))
    }

    /// What the file system itself is made of, as [`Plan::files`]: its beginning with the inodes, and each folder.
    pub(super) fn own(&self) -> impl Iterator<Item = (&str, u64, u64)> {
        let folders = (self.nodes.iter()).filter(|node| node.entries.is_some() && node.size > 0);
        let folders = folders.map(|node| (&*node.path, u64::from(node.block) * BLOCK, node.size));
        std::iter::once(("", 0, (1 + self.meta_blocks) * BLOCK)).chain(folders)
    }
}

fn xattr_body(xattrs: &[Xattr]) -> Vec<u8> {
    if xattrs.is_empty() {
        return Vec::new();
    }
    let mut body = vec![0u8; 12];
    for x in xattrs {
        body.push(x.name.len() as u8);
        body.push(x.index);
        body.extend_from_slice(&(x.value.len() as u16).to_le_bytes());
        body.extend_from_slice(&x.name);
        body.extend_from_slice(&x.value);
        while body.len() % 4 != 0 {
            body.push(0);
        }
    }
    body
}

/// The order for files of `blocks` blocks each whose data begins at the block `first`, and how many blocks stay free
/// before each. `apps` says which app each is of, by a number: in pieces, each app's files are together after
/// everything else, and begin with a piece that no other's are in.
fn arrange(
    blocks: &[u64],
    apps: &[Option<usize>],
    first: u64,
    layout: Layout,
) -> Vec<(usize, u64)> {
    let Layout::Pieces { within } = layout else {
        return (0..blocks.len()).map(|index| (index, 0)).collect();
    };
    let mut nobodys = Vec::new();
    let mut of_apps: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for (index, app) in apps.iter().enumerate() {
        match app {
            Some(app) => of_apps.entry(*app).or_default().push(index),
            None => nobodys.push(index),
        }
    }
    let mut at = first + within / BLOCK;
    let mut order = Vec::with_capacity(blocks.len());
    arrange_some(&nobodys, blocks, &mut at, &mut order);
    for app in of_apps.values() {
        let begins = at.next_multiple_of(PIECE / BLOCK);
        let free = begins - at;
        at = begins;
        let from = order.len();
        arrange_some(app, blocks, &mut at, &mut order);
        // What is free before the app is before the first of its files that has data.
        let first = order[from..]
            .iter_mut()
            .find(|(index, _)| blocks[*index] > 0);
        match first {
            Some((_, before)) => *before += free,
            None => at -= free,
        }
    }
    order
}

/// Puts `these` files after `at`, each as long as a piece or longer at the beginning of one.
fn arrange_some(these: &[usize], blocks: &[u64], at: &mut u64, order: &mut Vec<(usize, u64)>) {
    let piece = PIECE / BLOCK;
    let mut is_placed = vec![false; these.len()];
    for (number, &index) in these.iter().enumerate() {
        if is_placed[number] {
            continue;
        }
        let mut free = 0;
        if blocks[index] >= piece {
            free = at.next_multiple_of(piece) - *at;
            let is_small =
                |later: &usize| !is_placed[*later] && (1..piece).contains(&blocks[these[*later]]);
            let near: Vec<usize> = match free {
                0 => Vec::new(),
                _ => (number + 1..these.len())
                    .filter(is_small)
                    .take(NEAR)
                    .collect(),
            };
            for small in near {
                let own = blocks[these[small]];
                if own <= free {
                    order.push((these[small], 0));
                    is_placed[small] = true;
                    free -= own;
                    *at += own;
                }
            }
        }
        order.push((index, free));
        is_placed[number] = true;
        *at += free + blocks[index];
    }
}

/// Lays out the copy of the file system `reader` reads.
pub fn plan(reader: &mut Reader, layout: Layout) -> Result<Plan, String> {
    let root_nid = reader.sb.root_nid;
    let mut index_of: HashMap<u64, usize> = HashMap::new();
    let mut nodes: Vec<Node> = Vec::new();
    // Each folder's entries in the original's inode numbers, kept until all are numbered.
    let mut listings: Vec<Option<Vec<Entry>>> = Vec::new();
    let mut parents: Vec<usize> = Vec::new();
    let mut stack = vec![(root_nid, 0usize, String::new())];
    while let Some((nid, parent, path)) = stack.pop() {
        if index_of.contains_key(&nid) {
            continue;
        }
        let inode = reader.inode(nid)?;
        let index = nodes.len();
        index_of.insert(nid, index);
        let listing = if inode.kind() == S_IFDIR {
            let entries = reader.entries(&inode)?;
            // In name order, so the walk meets the children as the folder lists them.
            for entry in entries.iter().rev() {
                if entry.name != b"." && entry.name != b".." {
                    let name = String::from_utf8_lossy(&entry.name);
                    stack.push((entry.nid, index, format!("{path}/{name}")));
                }
            }
            Some(entries)
        } else {
            match inode.kind() {
                S_IFREG | S_IFLNK | S_IFCHR | S_IFBLK | 0o010_000 | 0o140_000 => {}
                other => return Err(format!("inode {nid} has the file type {other:#o}")),
            }
            None
        };
        nodes.push(Node {
            inode,
            path,
            entries: None,
            nid: 0,
            size: 0,
            block: 0,
            gap: 0,
        });
        listings.push(listing);
        parents.push(if nid == root_nid { index } else { parent });
    }
    if nodes.len() > u32::MAX as usize {
        return Err("the file system has more inodes than a copy can number".into());
    }
    // Inode numbers: 32-byte slots from slot 1.
    let mut offset = SLOT;
    for node in &mut nodes {
        node.nid = offset / SLOT;
        let body = xattr_body(&node.inode.xattrs).len() as u64;
        if body > 0 && (body - 12) / 4 + 1 > u64::from(u16::MAX) {
            return Err(format!(
                "inode {} has more attributes than an inode holds",
                node.inode.nid
            ));
        }
        offset += (EXTENDED_INODE + body).div_ceil(SLOT) * SLOT;
    }
    let root = nodes[0].nid;
    if root > u64::from(u16::MAX) {
        return Err("the root folder's inode number does not fit the superblock".into());
    }
    let meta_blocks = offset.div_ceil(BLOCK);
    for index in 0..nodes.len() {
        if let Some(listing) = &listings[index] {
            let mut entries = Vec::with_capacity(listing.len());
            for entry in listing {
                let nid = if entry.name == b"." {
                    nodes[index].nid
                } else if entry.name == b".." {
                    nodes[parents[index]].nid
                } else {
                    let target = index_of.get(&entry.nid).ok_or_else(|| {
                        format!("folder {} names a missing inode", nodes[index].inode.nid)
                    })?;
                    nodes[*target].nid
                };
                entries.push((entry.name.clone(), nid, entry.file_type));
            }
            if !entries.iter().any(|e| e.0 == b".") {
                entries.push((b".".to_vec(), nodes[index].nid, TYPE_FOLDER));
            }
            if !entries.iter().any(|e| e.0 == b"..") {
                entries.push((b"..".to_vec(), nodes[parents[index]].nid, TYPE_FOLDER));
            }
            let data = folder_data(&entries);
            nodes[index].size = data.len() as u64;
            nodes[index].entries = Some(entries);
        } else {
            let kind = nodes[index].inode.kind();
            nodes[index].size = if kind == S_IFREG || kind == S_IFLNK {
                nodes[index].inode.size
            } else {
                0
            };
        }
    }
    let mut block = 1 + meta_blocks;
    let each: Vec<u64> = nodes.iter().map(|n| n.size.div_ceil(BLOCK)).collect();
    let mut numbers: HashMap<String, usize> = HashMap::new();
    let apps: Vec<Option<usize>> = nodes
        .iter()
        .map(|node| {
            // A folder stays with the file system, which cannot be walked without it.
            let app = app_of(&node.path).filter(|_| node.entries.is_none())?;
            let next = numbers.len();
            Some(*numbers.entry(app.to_owned()).or_insert(next))
        })
        .collect();
    let order = arrange(&each, &apps, block, layout);
    for &(index, free) in &order {
        let (node, blocks) = (&mut nodes[index], each[index]);
        node.gap = free * BLOCK;
        block += free;
        node.block = if blocks == 0 { 0 } else { block as u32 };
        block += blocks;
        if block > u64::from(u32::MAX) {
            return Err("the copy would be larger than erofs addresses".into());
        }
    }
    Ok(Plan {
        nodes,
        order: order.into_iter().map(|(index, _)| index).collect(),
        root,
        meta_blocks,
        total_blocks: block,
        build_time: reader.sb.build_time,
        build_time_nsec: reader.sb.build_time_nsec,
        uuid: reader.sb.uuid,
        volume_name: reader.sb.volume_name,
    })
}

fn folder_data(entries: &[(Vec<u8>, u64, u8)]) -> Vec<u8> {
    crate::erofs::folder_blocks(
        entries
            .iter()
            .map(|(name, nid, kind)| (name.as_slice(), *nid, *kind))
            .collect(),
    )
}

fn superblock(plan: &Plan) -> [u8; 128] {
    let mut sb = [0u8; 128];
    sb[0..4].copy_from_slice(&MAGIC.to_le_bytes());
    sb[12] = BLOCK_BITS;
    sb[14..16].copy_from_slice(&(plan.root as u16).to_le_bytes());
    sb[16..24].copy_from_slice(&(plan.nodes.len() as u64).to_le_bytes());
    sb[24..32].copy_from_slice(&plan.build_time.to_le_bytes());
    sb[32..36].copy_from_slice(&plan.build_time_nsec.to_le_bytes());
    sb[36..40].copy_from_slice(&(plan.total_blocks as u32).to_le_bytes());
    // The inodes start at block 1; there are no shared attributes.
    sb[40..44].copy_from_slice(&1u32.to_le_bytes());
    sb[48..64].copy_from_slice(&plan.uuid);
    sb[64..80].copy_from_slice(&plan.volume_name);
    sb
}

fn inode_bytes(node: &Node, ino: u32) -> Vec<u8> {
    let body = xattr_body(&node.inode.xattrs);
    let mut out = vec![0u8; EXTENDED_INODE as usize];
    // Extended (bit 0), FLAT_PLAIN (layout 0).
    out[0..2].copy_from_slice(&1u16.to_le_bytes());
    let icount: u16 = if body.is_empty() {
        0
    } else {
        ((body.len() - 12) / 4 + 1) as u16
    };
    out[2..4].copy_from_slice(&icount.to_le_bytes());
    out[4..6].copy_from_slice(&node.inode.mode.to_le_bytes());
    out[8..16].copy_from_slice(&node.size.to_le_bytes());
    let kind = node.inode.mode & S_IFMT;
    let raw = if kind == S_IFCHR || kind == S_IFBLK {
        node.inode.raw
    } else {
        node.block
    };
    out[16..20].copy_from_slice(&raw.to_le_bytes());
    out[20..24].copy_from_slice(&ino.to_le_bytes());
    out[24..28].copy_from_slice(&node.inode.uid.to_le_bytes());
    out[28..32].copy_from_slice(&node.inode.gid.to_le_bytes());
    out[32..40].copy_from_slice(&node.inode.mtime.to_le_bytes());
    out[40..44].copy_from_slice(&node.inode.mtime_nsec.to_le_bytes());
    out[44..48].copy_from_slice(&node.inode.nlink.to_le_bytes());
    out.extend_from_slice(&body);
    out
}

/// A stretch of the copy that is written apart from the others: whole files, one after the other.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stretch {
    /// Which inodes' data it holds, as places in the plan's order.
    nodes: std::ops::Range<usize>,
    /// Where it is in the copy, and how long it is.
    pub offset: u64,
    pub len: u64,
}

impl Plan {
    /// The copy in stretches of at least `least` bytes, in order: the first also holds what is
    /// before the files' data, and the last may be shorter.
    pub fn stretches(&self, least: u64) -> Vec<Stretch> {
        let mut stretches = Vec::new();
        let mut now = Stretch {
            nodes: 0..0,
            offset: 0,
            len: (1 + self.meta_blocks) * BLOCK,
        };
        for (index, node) in self.order.iter().map(|&i| &self.nodes[i]).enumerate() {
            if now.len >= least {
                let offset = now.offset + now.len;
                stretches.push(now);
                now = Stretch {
                    nodes: index..index,
                    offset,
                    len: 0,
                };
            }
            now.nodes.end = index + 1;
            now.len += node.gap + node.size.div_ceil(BLOCK) * BLOCK;
        }
        stretches.push(now);
        stretches
    }
}

/// Writes the copy `plan` lays out to `out`, reading each file's data from `reader`.
/// `stop` is asked between files; when it says so, the write ends with an error.
pub fn write(
    reader: &mut Reader,
    plan: &Plan,
    out: &mut dyn Write,
    stop: &dyn Fn() -> bool,
) -> Result<(), String> {
    for stretch in plan.stretches(u64::MAX) {
        write_stretch(reader, plan, &stretch, out, stop)?;
    }
    Ok(())
}

/// Writes one of the [`stretches`](Plan::stretches) of the copy to `out`, as [`write`] does all.
pub fn write_stretch(
    reader: &mut Reader,
    plan: &Plan,
    stretch: &Stretch,
    out: &mut dyn Write,
    stop: &dyn Fn() -> bool,
) -> Result<(), String> {
    if stretch.offset == 0 {
        write_head(plan, out)?;
    }
    let nodes = plan.order[stretch.nodes.clone()].iter();
    write_nodes(reader, nodes.map(|&index| &plan.nodes[index]), out, stop)
}

/// Writes what is before the files' data: the superblock and the inodes.
fn write_head(plan: &Plan, out: &mut dyn Write) -> Result<(), String> {
    let io = |e: std::io::Error| format!("writing the copy: {e}");
    let mut head = vec![0u8; BLOCK as usize];
    head[SUPERBLOCK_OFFSET as usize..SUPERBLOCK_OFFSET as usize + 128]
        .copy_from_slice(&superblock(plan));
    out.write_all(&head).map_err(io)?;
    let mut meta = vec![0u8; (plan.meta_blocks * BLOCK) as usize];
    for (index, node) in plan.nodes.iter().enumerate() {
        let bytes = inode_bytes(node, index as u32 + 1);
        let at = (node.nid * SLOT) as usize;
        meta[at..at + bytes.len()].copy_from_slice(&bytes);
    }
    out.write_all(&meta).map_err(io)
}

/// Writes the data of `nodes`, each up to a whole block, and what is free before it as zeros.
fn write_nodes<'a>(
    reader: &mut Reader,
    nodes: impl Iterator<Item = &'a Node>,
    out: &mut dyn Write,
    stop: &dyn Fn() -> bool,
) -> Result<(), String> {
    let io = |e: std::io::Error| format!("writing the copy: {e}");
    for node in nodes {
        if stop() {
            return Err("stopped".into());
        }
        out.write_all(&vec![0u8; node.gap as usize]).map_err(io)?;
        let mut written = 0u64;
        if let Some(entries) = &node.entries {
            let data = folder_data(entries);
            out.write_all(&data).map_err(io)?;
            written = data.len() as u64;
        } else if node.size > 0 {
            let size = node.size;
            reader.data(&node.inode, &mut |chunk| {
                if written + chunk.len() as u64 > size {
                    return Err(format!(
                        "inode {} has more data than its size",
                        node.inode.nid
                    ));
                }
                written += chunk.len() as u64;
                out.write_all(chunk).map_err(io)
            })?;
        }
        if written != node.size {
            return Err(format!(
                "inode {} gave {written} bytes of its {}",
                node.inode.nid, node.size
            ));
        }
        let pad = node.size.div_ceil(BLOCK) * BLOCK - node.size;
        out.write_all(&vec![0u8; pad as usize]).map_err(io)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Where each file begins, in blocks from the start of the disk, and how many it has.
    fn placed(order: &[(usize, u64)], blocks: &[u64], first: u64) -> Vec<(u64, u64)> {
        let mut places = vec![(0, 0); blocks.len()];
        let mut at = first;
        for (index, free) in order {
            at += free;
            places[*index] = (at, blocks[*index]);
            at += blocks[*index];
        }
        places
    }

    #[test]
    fn x_nfr11_the_files_of_an_app_are_together_in_pieces_that_nobody_else_is_in() {
        let piece = PIECE / BLOCK;
        // A folder, an app of a long file and two short ones, one of nobody, an app of short ones, and one whose
        // files are empty.
        let blocks = [1, 40, 3, 5, 20, 2, 2, 0];
        let apps = [
            None,
            Some(0),
            Some(0),
            None,
            Some(0),
            Some(1),
            Some(1),
            Some(2),
        ];
        for within in [0, 3 * BLOCK] {
            let order = arrange(&blocks, &apps, 7, Layout::Pieces { within });
            assert_eq!(order.len(), blocks.len());
            let places = placed(&order, &blocks, 7 + within / BLOCK);
            let pieces_of = |app: usize| {
                let its = (0..blocks.len()).filter(|index| apps[*index] == Some(app));
                let ends = its.map(|index| (places[index].0, places[index].0 + places[index].1));
                let (start, end) = ends.fold((u64::MAX, 0), |all, one| {
                    (all.0.min(one.0), all.1.max(one.1))
                });
                (start, end)
            };
            let (one, other) = (pieces_of(0), pieces_of(1));
            assert_eq!((one.0 % piece, other.0 % piece), (0, 0));
            assert!(one.1.div_ceil(piece) <= other.0 / piece);
            // What is nobody's is before them, and each long file begins with a piece.
            assert!(places[0].0 < one.0 && places[3].0 + 5 <= one.0);
            assert_eq!((places[1].0 % piece, places[4].0 % piece), (0, 0));
        }
        // Without pieces they are as the walk met them.
        let packed = arrange(&blocks, &apps, 7, Layout::Packed);
        assert!(packed.iter().enumerate().all(|(at, one)| *one == (at, 0)));
    }
}
