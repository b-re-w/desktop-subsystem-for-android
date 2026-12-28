//! The direct-mapped system disk made from a small system disk built here the way Android's
//! build lays one out: a GPT with a boot partition and the super partition, liblp metadata,
//! an erofs `system_a` with LZ4 clusters (full and compact indexes), inline data, a symbolic
//! link, a folder and extended attributes, an `odm_a` kept as it is, and an empty `system_b`.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Cursor;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar};
use std::time::Duration;

use super::erofs_read::{Reader, BLOCK, LAYOUT_FLAT_PLAIN, S_IFDIR, S_IFLNK};
use super::*;
use crate::diagnostics::crc32;
use crate::vhdx::RawDisk;

const MIB: usize = 1 << 20;

fn put(buf: &mut [u8], at: usize, bytes: &[u8]) {
    buf[at..at + bytes.len()].copy_from_slice(bytes);
}

fn align(v: usize, to: usize) -> usize {
    v.div_ceil(to) * to
}

/// An LZ4 block of `data` as literals only.
fn lz4_literals(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let n = data.len();
    if n < 15 {
        out.push((n as u8) << 4);
    } else {
        out.push(0xf0);
        let mut rest = n - 15;
        while rest >= 255 {
            out.push(255);
            rest -= 255;
        }
        out.push(rest as u8);
    }
    out.extend_from_slice(data);
    out
}

/// An LZ4 block of `pattern` (16 bytes) repeated to `len`: the pattern, then one match.
fn lz4_repeat(pattern: &[u8; 16], len: usize) -> Vec<u8> {
    let matched = len - 16;
    let code = matched - 4;
    let mut out = vec![0xf0 | (code.min(15) as u8), 1];
    out.extend_from_slice(pattern);
    out.extend_from_slice(&16u16.to_le_bytes());
    if code >= 15 {
        let mut rest = code - 15;
        while rest >= 255 {
            out.push(255);
            rest -= 255;
        }
        out.push(rest as u8);
    }
    out
}

fn repeat(pattern: &[u8; 16], len: usize) -> Vec<u8> {
    pattern.iter().copied().cycle().take(len).collect()
}

/// A block whose LZ4 data sits at its end, after zero padding.
fn padded_block(lz4: &[u8]) -> Vec<u8> {
    let mut block = vec![0u8; BLOCK as usize];
    let at = block.len() - lz4.len();
    put(&mut block, at, lz4);
    block
}

fn compact_inode(layout: u8, mode: u16, nlink: u16, size: u32, raw: u32, icount: u16) -> Vec<u8> {
    let mut i = vec![0u8; 32];
    put(&mut i, 0, &(u16::from(layout) << 1).to_le_bytes());
    put(&mut i, 2, &icount.to_le_bytes());
    put(&mut i, 4, &mode.to_le_bytes());
    put(&mut i, 6, &nlink.to_le_bytes());
    put(&mut i, 8, &size.to_le_bytes());
    put(&mut i, 16, &raw.to_le_bytes());
    i
}

const PATTERN_A: &[u8; 16] = b"the system part.";
const PATTERN_B: &[u8; 16] = b"second extent!!!";
const PATTERN_C: &[u8; 16] = b"compact indexes.";
const BUILD_TIME: u64 = 1_700_000_000;

/// A folder's blocks from its entries (name, inode, file type).
fn names(entries: &[(&str, u64, u8)]) -> Vec<u8> {
    crate::erofs::folder_blocks(
        entries
            .iter()
            .map(|(name, nid, kind)| (name.as_bytes(), *nid, *kind))
            .collect(),
    )
}

/// What a file system holds, by path: mode, owner, time, attributes and data.
type Tree = BTreeMap<String, (u16, u32, u32, u64, Vec<(u8, Vec<u8>, Vec<u8>)>, Vec<u8>)>;

/// The source erofs and the tree it holds.
fn source_erofs() -> Vec<u8> {
    let f2 = repeat(PATTERN_C, 3000);
    let f3: Vec<u8> = (0..5000u32).map(|i| (i * 7 % 251) as u8).collect();
    // Blocks: 0 superblock, 1 inodes, 2 shared attributes, 3 root folder, 4 and 5 f1's
    // clusters, 6 f2's, 7 f3's whole block, 8 the folder d, 9 f4.
    let mut image = vec![0u8; 10 * BLOCK as usize];
    let meta = BLOCK as usize;
    let mut at = 32; // nid 0 unused
    let place = |image: &mut Vec<u8>, bytes: &[u8], at: &mut usize| -> u64 {
        *at = align(*at, 32);
        put(image, meta + *at, bytes);
        let nid = (*at / 32) as u64;
        *at += bytes.len();
        nid
    };
    let root_len = names(&[
        (".", 0, 2),
        ("..", 0, 2),
        ("d", 0, 2),
        ("f1", 0, 1),
        ("f2", 0, 1),
        ("f3", 0, 1),
        ("link", 0, 7),
    ])
    .len();
    let d_len = names(&[(".", 0, 2), ("..", 0, 2), ("f4", 0, 1)]).len();
    let root = place(
        &mut image,
        &compact_inode(0, S_IFDIR | 0o755, 3, root_len as u32, 3, 0),
        &mut at,
    );
    // f1: full indexes, two extents, the second starting 1000 bytes into cluster 1.
    let mut f1_inode = compact_inode(1, 0o100_644, 1, 6000, 0, 0);
    f1_inode.extend_from_slice(&[0u8; 8]); // map header: LZ4, no advice
    let index = |kind: u16, ofs: u16, blk: u32| {
        let mut e = Vec::new();
        e.extend_from_slice(&kind.to_le_bytes());
        e.extend_from_slice(&ofs.to_le_bytes());
        e.extend_from_slice(&blk.to_le_bytes());
        e
    };
    f1_inode.extend_from_slice(&index(1, 0, 4));
    f1_inode.extend_from_slice(&index(1, 1000, 5));
    let f1_nid = place(&mut image, &f1_inode, &mut at);
    // f2: compact 4-byte indexes, one head, whose pack names the block before its cluster.
    let mut f2_inode = compact_inode(3, 0o100_755, 1, 3000, 0, 0);
    f2_inode.extend_from_slice(&[0u8; 8]);
    f2_inode.extend_from_slice(&[0x00, 0x10, 0, 0]);
    f2_inode.extend_from_slice(&5u32.to_le_bytes());
    let f2_nid = place(&mut image, &f2_inode, &mut at);
    // f3: one whole block and an inline tail.
    let mut f3_inode = compact_inode(2, 0o100_600, 1, 5000, 7, 0);
    f3_inode.extend_from_slice(&f3[4096..]);
    let f3_nid = place(&mut image, &f3_inode, &mut at);
    let mut link_inode = compact_inode(2, S_IFLNK | 0o777, 1, 6, 0, 0);
    link_inode.extend_from_slice(b"f1/../");
    let link_nid = place(&mut image, &link_inode, &mut at);
    let d_nid = place(
        &mut image,
        &compact_inode(0, S_IFDIR | 0o750, 2, d_len as u32, 8, 0),
        &mut at,
    );
    // f4: an extended inode with a shared attribute and an inline one.
    let mut f4_inode = vec![0u8; 64];
    let mut body = vec![0u8; 12];
    body[4] = 1; // one shared attribute, id 0
    body.extend_from_slice(&0u32.to_le_bytes());
    let label = b"u:object_r:system_file:s0\0";
    body.extend_from_slice(&[7, 6]);
    body.extend_from_slice(&(label.len() as u16).to_le_bytes());
    body.extend_from_slice(b"selinux");
    body.extend_from_slice(label);
    while body.len() % 4 != 0 {
        body.push(0);
    }
    let icount = ((body.len() - 12) / 4 + 1) as u16;
    put(&mut f4_inode, 0, &1u16.to_le_bytes());
    put(&mut f4_inode, 2, &icount.to_le_bytes());
    put(&mut f4_inode, 4, &0o100_640u16.to_le_bytes());
    put(&mut f4_inode, 8, &10u64.to_le_bytes());
    put(&mut f4_inode, 16, &9u32.to_le_bytes());
    put(&mut f4_inode, 24, &1000u32.to_le_bytes());
    put(&mut f4_inode, 28, &1001u32.to_le_bytes());
    put(&mut f4_inode, 32, &12_345u64.to_le_bytes());
    put(&mut f4_inode, 40, &678u32.to_le_bytes());
    put(&mut f4_inode, 44, &1u32.to_le_bytes());
    f4_inode.extend_from_slice(&body);
    let f4_nid = place(&mut image, &f4_inode, &mut at);
    assert!(at <= BLOCK as usize, "the fixture's inodes fit their block");
    // The shared attribute: security.capability.
    let shared = 2 * BLOCK as usize;
    put(&mut image, shared, &[10, 6, 4, 0]);
    put(&mut image, shared + 4, b"capability");
    put(&mut image, shared + 14, &[1, 2, 3, 4]);
    let root_data = names(&[
        (".", root, 2),
        ("..", root, 2),
        ("d", d_nid, 2),
        ("f1", f1_nid, 1),
        ("f2", f2_nid, 1),
        ("f3", f3_nid, 1),
        ("link", link_nid, 7),
    ]);
    put(&mut image, 3 * BLOCK as usize, &root_data);
    put(
        &mut image,
        4 * BLOCK as usize,
        &padded_block(&lz4_repeat(PATTERN_A, 5096)),
    );
    put(
        &mut image,
        5 * BLOCK as usize,
        &padded_block(&lz4_repeat(PATTERN_B, 904)),
    );
    put(
        &mut image,
        6 * BLOCK as usize,
        &padded_block(&lz4_literals(&f2)),
    );
    put(&mut image, 7 * BLOCK as usize, &f3[..4096]);
    let d_data = names(&[(".", d_nid, 2), ("..", root, 2), ("f4", f4_nid, 1)]);
    put(&mut image, 8 * BLOCK as usize, &d_data);
    put(&mut image, 9 * BLOCK as usize, b"f4's data.");
    let mut sb = [0u8; 128];
    put(&mut sb, 0, &erofs_read::MAGIC.to_le_bytes());
    sb[12] = 12;
    put(&mut sb, 14, &(root as u16).to_le_bytes());
    put(&mut sb, 16, &7u64.to_le_bytes());
    put(&mut sb, 24, &BUILD_TIME.to_le_bytes());
    put(&mut sb, 36, &10u32.to_le_bytes());
    put(&mut sb, 40, &1u32.to_le_bytes());
    put(&mut sb, 44, &2u32.to_le_bytes());
    put(&mut sb, 48, b"a uuid of 16 by.");
    put(&mut sb, 80, &1u32.to_le_bytes()); // zero padding
    put(&mut image, 1024, &sb);
    image
}

fn tree_of(dev: &mut dyn ReadAt) -> (Tree, Vec<u8>) {
    let mut reader = Reader::new(dev).unwrap();
    let mut tree = Tree::new();
    let mut layouts = Vec::new();
    let root = reader.sb.root_nid;
    let mut stack = vec![(root, String::new())];
    while let Some((nid, path)) = stack.pop() {
        let inode = reader.inode(nid).unwrap();
        layouts.push(inode.layout);
        let mut data = Vec::new();
        if inode.kind() == S_IFDIR {
            for entry in reader.entries(&inode).unwrap() {
                if entry.name != b"." && entry.name != b".." {
                    let name = String::from_utf8(entry.name).unwrap();
                    stack.push((entry.nid, format!("{path}/{name}")));
                }
            }
        } else {
            reader
                .data(&inode, &mut |chunk| {
                    data.extend_from_slice(chunk);
                    Ok(())
                })
                .unwrap();
        }
        let xattrs = inode
            .xattrs
            .iter()
            .map(|x| (x.index, x.name.clone(), x.value.clone()))
            .collect();
        tree.insert(
            path,
            (inode.mode, inode.uid, inode.gid, inode.mtime, xattrs, data),
        );
    }
    (tree, layouts)
}

#[test]
fn nfr1_compressed_and_inline_erofs_files_read_as_their_data() {
    let mut image = source_erofs();
    let mut dev = RawDisk::new(Cursor::new(&mut image)).unwrap();
    let (tree, _) = tree_of(&mut dev);
    let f1: Vec<u8> = [repeat(PATTERN_A, 5096), repeat(PATTERN_B, 904)].concat();
    assert_eq!(tree["/f1"].5, f1);
    assert_eq!(tree["/f2"].5, repeat(PATTERN_C, 3000));
    assert_eq!(tree["/f3"].5.len(), 5000);
    assert_eq!(tree["/f3"].5[4999], (4999u32 * 7 % 251) as u8);
    assert_eq!(tree["/link"].5, b"f1/../");
    assert_eq!(tree["/d/f4"].5, b"f4's data.");
    let f4 = &tree["/d/f4"];
    assert_eq!((f4.1, f4.2, f4.3), (1000, 1001, 12_345));
    assert_eq!(f4.4[0], (6, b"capability".to_vec(), vec![1, 2, 3, 4]));
    assert_eq!(f4.4[1].1, b"selinux");
    assert_eq!(
        tree["/f1"].3, BUILD_TIME,
        "a compact inode's time is the build's"
    );
}

const PATTERN_D: &[u8; 16] = b"packed inode, 1.";
const PATTERN_E: &[u8; 16] = b"packed inode, 2.";

/// A 4-byte compact index pack: two entries (12-bit offset or delta, 2-bit type) and the
/// block before the first head's cluster.
fn pack4(first: (u16, u16), second: (u16, u16), base: u32) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&(first.1 | first.0 << 12).to_le_bytes());
    out.extend_from_slice(&(second.1 | second.0 << 12).to_le_bytes());
    out.extend_from_slice(&base.to_le_bytes());
    out
}

/// A full index entry: its advice (type, and the partial reference bit of deduplication),
/// then its cluster offset and block, or its deltas.
fn full_index(advise: u16, ofs: u16, blk: u32) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&advise.to_le_bytes());
    out.extend_from_slice(&ofs.to_le_bytes());
    out.extend_from_slice(&blk.to_le_bytes());
    out
}

/// A compressed map header: the fragment offset or inline size, advice, algorithms, cluster
/// bits.
fn map_header(first: u32, advise: u16, clusterbits: u8) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&first.to_le_bytes());
    out.extend_from_slice(&advise.to_le_bytes());
    out.push(0);
    out.push(clusterbits);
    out
}

fn block_of(seed: u32) -> Vec<u8> {
    (0..BLOCK as u32)
        .map(|i| ((i * seed + 1) % 251) as u8)
        .collect()
}

/// The packed inode's 6000 bytes: two extents, the second starting 500 bytes into cluster 1.
fn packed_data() -> Vec<u8> {
    [repeat(PATTERN_D, 4596), repeat(PATTERN_E, 1404)].concat()
}

/// An erofs with every data layout the build can make whose blocks do not follow each other:
/// a head that only closes the last extent (as the build writes for most compressed files),
/// deduplicated clusters shared in and between files and used in part, an inline tail, chunks
/// out of order, repeated and missing, and fragments in a compressed packed inode, of the
/// whole file and of its tail, with compact and full indexes. Each file's data by name.
fn layouts_erofs() -> (Vec<u8>, BTreeMap<String, Vec<u8>>) {
    // Blocks: 0 superblock, 1 inodes, 2 root folder, 3 the shared cluster of `closed`, 4
    // unused, 5 `dedupe`'s first cluster, 6 and 7 chunks, 8 the clusters the fragment files
    // share, 9 and 10 the packed inode's.
    let mut image = vec![0u8; 11 * BLOCK as usize];
    let meta = BLOCK as usize;
    let mut at = 32;
    let place = |image: &mut Vec<u8>, bytes: &[u8], at: &mut usize| -> u64 {
        *at = align(*at, 32);
        put(image, meta + *at, bytes);
        let nid = (*at / 32) as u64;
        *at += bytes.len();
        nid
    };
    let mut want = BTreeMap::new();
    let mut files = Vec::new();
    // Each compact inode's indexes start 8 bytes past a 32-byte boundary, so the first six
    // clusters have 4-byte entries.
    let compact = |size: u32, header: Vec<u8>, indexes: &[Vec<u8>]| {
        let mut inode = compact_inode(3, 0o100_644, 1, size, 0, 0);
        inode.extend_from_slice(&header);
        for pack in indexes {
            inode.extend_from_slice(pack);
        }
        inode
    };

    // `closed`, like the build's APKs: one LZ4 extent over three clusters, and the last
    // cluster's head at the file's end, which starts nothing.
    let closed = compact(
        9628,
        map_header(0, 0, 0),
        &[pack4((1, 0), (2, 1), 2), pack4((0, 1436), (0, 0), 3)],
    );
    files.push(("closed", place(&mut image, &closed, &mut at)));
    want.insert("closed".to_string(), repeat(PATTERN_A, 9628));

    // `dedupe`: full indexes with the partial reference bit; the first extent uses 5000 of
    // block 5's 6000 bytes, the second the first 3000 of `closed`'s block, before it.
    let mut dedupe = compact_inode(1, 0o100_644, 1, 8000, 0, 0);
    dedupe.extend_from_slice(&map_header(0, 0, 0));
    dedupe.extend_from_slice(&full_index(0x8001, 0, 5));
    dedupe.extend_from_slice(&full_index(0x8001, 904, 3));
    files.push(("dedupe", place(&mut image, &dedupe, &mut at)));
    want.insert(
        "dedupe".to_string(),
        [repeat(PATTERN_B, 5000), repeat(PATTERN_A, 3000)].concat(),
    );

    // `inline`: the first extent shares `closed`'s block, the tail extent's LZ4 data follows
    // the indexes, and a closing head ends it.
    let tail = lz4_repeat(PATTERN_B, 4016);
    let mut inline = compact(
        8212,
        map_header((tail.len() as u32) << 16, 0x8, 0),
        &[pack4((1, 0), (1, 100), 2), pack4((0, 20), (0, 0), 4)],
    );
    inline.extend_from_slice(&tail);
    files.push(("inline", place(&mut image, &inline, &mut at)));
    want.insert(
        "inline".to_string(),
        [repeat(PATTERN_A, 4196), repeat(PATTERN_B, 4016)].concat(),
    );

    // `chunks`: one-block chunks at blocks 7, 6, a hole, and 7 again.
    let mut chunks = compact_inode(4, 0o100_644, 1, 3 * 4096 + 100, 0, 0);
    for blk in [7u32, 6, u32::MAX, 7] {
        chunks.extend_from_slice(&blk.to_le_bytes());
    }
    files.push(("chunks", place(&mut image, &chunks, &mut at)));
    let (b6, b7) = (block_of(3), block_of(5));
    want.insert(
        "chunks".to_string(),
        [b7.clone(), b6.clone(), vec![0; 4096], b7[..100].to_vec()].concat(),
    );
    // `chunks8`: 8-byte chunk indexes, blocks 7 then 6.
    let mut chunks8 = compact_inode(4, 0o100_644, 1, 8192, 0x20, 0);
    for blk in [7u32, 6] {
        chunks8.extend_from_slice(&[0, 0, 0, 0]);
        chunks8.extend_from_slice(&blk.to_le_bytes());
    }
    files.push(("chunks8", place(&mut image, &chunks8, &mut at)));
    want.insert("chunks8".to_string(), [b7.clone(), b6.clone()].concat());

    // `whole`: all of it in the packed inode, across the packed inode's two extents.
    let mut whole = compact_inode(3, 0o100_644, 1, 300, 0, 0);
    whole.extend_from_slice(&(4500u64 | 1 << 63).to_le_bytes());
    files.push(("whole", place(&mut image, &whole, &mut at)));
    let packed = packed_data();
    want.insert("whole".to_string(), packed[4500..4800].to_vec());

    // `fragment`: compact indexes, the tail extent at 1000 in the packed inode.
    let fragment = compact(
        4596,
        map_header(1000, 0x20, 0),
        &[pack4((1, 0), (1, 200), 7)],
    );
    files.push(("fragment", place(&mut image, &fragment, &mut at)));
    want.insert(
        "fragment".to_string(),
        [repeat(PATTERN_C, 4296), packed[1000..1300].to_vec()].concat(),
    );
    // `fragment_full`: full indexes, the first extent part of block 8, the tail at 5000.
    let mut full = compact_inode(1, 0o100_644, 1, 4106, 0, 0);
    full.extend_from_slice(&map_header(5000, 0x20, 0));
    full.extend_from_slice(&full_index(0x8001, 0, 8));
    full.extend_from_slice(&full_index(1, 0, 0));
    files.push(("fragment_full", place(&mut image, &full, &mut at)));
    want.insert(
        "fragment_full".to_string(),
        [repeat(PATTERN_C, 4096), packed[5000..5010].to_vec()].concat(),
    );

    // The packed inode: compact indexes, clusters at blocks 9 and 10. No folder names it.
    let packed_inode = compact(6000, map_header(0, 0, 0), &[pack4((1, 0), (1, 500), 8)]);
    let packed_nid = place(&mut image, &packed_inode, &mut at);

    files.sort();
    let root_entries = |root: u64| {
        let mut entries = vec![(".", root, 2u8), ("..", root, 2)];
        entries.extend(files.iter().map(|(name, nid)| (*name, *nid, 1u8)));
        names(&entries)
    };
    let root_len = root_entries(0).len();
    let root = place(
        &mut image,
        &compact_inode(0, S_IFDIR | 0o755, 2, root_len as u32, 2, 0),
        &mut at,
    );
    assert!(at <= BLOCK as usize, "the fixture's inodes fit their block");
    put(&mut image, 2 * BLOCK as usize, &root_entries(root));
    let block = |n: usize| n * BLOCK as usize;
    put(
        &mut image,
        block(3),
        &padded_block(&lz4_repeat(PATTERN_A, 9628)),
    );
    put(
        &mut image,
        block(5),
        &padded_block(&lz4_repeat(PATTERN_B, 6000)),
    );
    put(&mut image, block(6), &b6);
    put(&mut image, block(7), &b7);
    put(
        &mut image,
        block(8),
        &padded_block(&lz4_repeat(PATTERN_C, 4296)),
    );
    put(
        &mut image,
        block(9),
        &padded_block(&lz4_repeat(PATTERN_D, 4596)),
    );
    put(
        &mut image,
        block(10),
        &padded_block(&lz4_repeat(PATTERN_E, 1404)),
    );
    let mut sb = [0u8; 128];
    put(&mut sb, 0, &erofs_read::MAGIC.to_le_bytes());
    sb[12] = 12;
    put(&mut sb, 14, &(root as u16).to_le_bytes());
    put(&mut sb, 16, &(files.len() as u64 + 2).to_le_bytes());
    put(&mut sb, 24, &BUILD_TIME.to_le_bytes());
    put(&mut sb, 36, &11u32.to_le_bytes());
    put(&mut sb, 40, &1u32.to_le_bytes());
    // Zero padding, chunked files, tail packing, fragments and deduplication.
    put(&mut sb, 80, &(0x1u32 | 0x4 | 0x10 | 0x20).to_le_bytes());
    put(&mut sb, 96, &packed_nid.to_le_bytes());
    put(&mut image, 1024, &sb);
    (image, want)
}

#[test]
fn nfr1_files_whose_extents_do_not_follow_each_other_read_as_their_data() {
    let (mut image, want) = layouts_erofs();
    let mut dev = RawDisk::new(Cursor::new(&mut image)).unwrap();
    let (tree, layouts) = tree_of(&mut dev);
    for (name, data) in &want {
        let got = &tree[&format!("/{name}")].5;
        assert_eq!(got.len(), data.len(), "{name}'s size");
        assert!(got == data, "{name}'s data");
    }
    // The packed inode is not a file of the tree.
    assert_eq!(tree.len(), want.len() + 1);
    for layout in [
        erofs_read::LAYOUT_COMPRESSED_FULL,
        erofs_read::LAYOUT_COMPRESSED_COMPACT,
        erofs_read::LAYOUT_CHUNK_BASED,
    ] {
        assert!(layouts.contains(&layout), "layout {layout} is covered");
    }
}

#[test]
fn nfr1_the_uncompressed_copy_of_every_layout_holds_the_same_files() {
    let (mut image, _) = layouts_erofs();
    let mut dev = RawDisk::new(Cursor::new(&mut image)).unwrap();
    let (tree, _) = tree_of(&mut dev);
    let mut reader = Reader::new(&mut dev).unwrap();
    let plan = erofs_write::plan(&mut reader, erofs_write::Layout::Packed).unwrap();
    let mut copy = Vec::new();
    erofs_write::write(&mut reader, &plan, &mut copy, &|| false).unwrap();
    assert_eq!(copy.len() as u64, plan.bytes());
    let mut copied = RawDisk::new(Cursor::new(copy)).unwrap();
    let (copy_tree, layouts) = tree_of(&mut copied);
    assert_eq!(copy_tree, tree);
    assert!(layouts.iter().all(|&l| l == LAYOUT_FLAT_PLAIN));
}

/// The error the reader gives for the file `name` of `image`.
fn read_error(image: &mut [u8], name: &str) -> String {
    let mut dev = RawDisk::new(Cursor::new(image)).unwrap();
    let mut reader = Reader::new(&mut dev).unwrap();
    let root = reader.inode(reader.sb.root_nid).unwrap();
    let entry = reader
        .entries(&root)
        .unwrap()
        .into_iter()
        .find(|e| e.name == name.as_bytes())
        .unwrap();
    let inode = reader.inode(entry.nid).unwrap();
    reader.data(&inode, &mut |_| Ok(())).unwrap_err()
}

/// Where the inode of `name` is in `image`.
fn inode_at(image: &mut [u8], name: &str) -> usize {
    let mut dev = RawDisk::new(Cursor::new(image)).unwrap();
    let mut reader = Reader::new(&mut dev).unwrap();
    let root = reader.inode(reader.sb.root_nid).unwrap();
    let nid = reader
        .entries(&root)
        .unwrap()
        .into_iter()
        .find(|e| e.name == name.as_bytes())
        .unwrap()
        .nid;
    BLOCK as usize + nid as usize * 32
}

#[test]
fn nfr1_a_cluster_or_fragment_outside_its_file_system_is_refused() {
    // A fragment past the packed inode's end.
    let (mut image, _) = layouts_erofs();
    let at = inode_at(&mut image, "whole");
    put(&mut image, at + 32, &(5800u64 | 1 << 63).to_le_bytes());
    let error = read_error(&mut image, "whole");
    assert!(error.contains("past the packed inode"), "{error}");

    // A cluster past the file system's end.
    let (mut image, _) = layouts_erofs();
    let at = inode_at(&mut image, "dedupe");
    put(&mut image, at + 32 + 8 + 4, &1000u32.to_le_bytes());
    let error = read_error(&mut image, "dedupe");
    assert!(error.contains("past the file system"), "{error}");

    // A fragment without a packed inode.
    let (mut image, _) = layouts_erofs();
    put(&mut image, 1024 + 96, &0u64.to_le_bytes());
    let error = read_error(&mut image, "fragment");
    assert!(error.contains("packed inode"), "{error}");

    // Compression advice this reader does not know.
    let (mut image, _) = layouts_erofs();
    let at = inode_at(&mut image, "closed");
    put(&mut image, at + 32 + 4, &0x80u16.to_le_bytes());
    let error = read_error(&mut image, "closed");
    assert!(error.contains("advice"), "{error}");
}

/// The liblp metadata of a 4 MiB super partition: system_a at 1 MiB (1 MiB), odm_a at 2 MiB
/// (4 KiB), system_b empty.
fn super_partition(system: &[u8], odm: &[u8]) -> Vec<u8> {
    let mut sup = vec![0u8; 4 * MIB];
    let mut geometry = vec![0u8; 52];
    put(&mut geometry, 0, &0x616c_4467u32.to_le_bytes());
    put(&mut geometry, 4, &52u32.to_le_bytes());
    put(&mut geometry, 40, &4096u32.to_le_bytes());
    put(&mut geometry, 44, &2u32.to_le_bytes());
    put(&mut geometry, 48, &4096u32.to_le_bytes());
    let sum = Sha256::digest(&geometry);
    put(&mut geometry, 8, &sum);
    put(&mut sup, 4096, &geometry);
    put(&mut sup, 8192, &geometry);
    let partition = |name: &str, first: u32, count: u32| {
        let mut p = vec![0u8; 52];
        put(&mut p, 0, name.as_bytes());
        put(&mut p, 36, &1u32.to_le_bytes()); // read only
        put(&mut p, 40, &first.to_le_bytes());
        put(&mut p, 44, &count.to_le_bytes());
        p
    };
    let extent = |sectors: u64, start: u64| {
        let mut e = vec![0u8; 24];
        put(&mut e, 0, &sectors.to_le_bytes());
        put(&mut e, 12, &start.to_le_bytes());
        e
    };
    let mut tables = Vec::new();
    tables.extend(partition("system_a", 0, 1));
    tables.extend(partition("odm_a", 1, 1));
    tables.extend(partition("system_b", 2, 0));
    let extents_at = tables.len();
    tables.extend(extent(2048, 2048));
    tables.extend(extent(8, 4096));
    let groups_at = tables.len();
    let mut group = vec![0u8; 48];
    put(&mut group, 0, b"default");
    tables.extend(group);
    let devices_at = tables.len();
    let mut device = vec![0u8; 64];
    put(&mut device, 0, &2048u64.to_le_bytes());
    put(&mut device, 8, &(1u32 << 20).to_le_bytes());
    put(&mut device, 16, &(4 * MIB as u64).to_le_bytes());
    put(&mut device, 24, b"super");
    tables.extend(device);
    let mut header = vec![0u8; 128];
    put(&mut header, 0, &0x414c_5030u32.to_le_bytes());
    put(&mut header, 4, &10u16.to_le_bytes());
    put(&mut header, 8, &128u32.to_le_bytes());
    put(&mut header, 44, &(tables.len() as u32).to_le_bytes());
    put(&mut header, 48, &Sha256::digest(&tables));
    for (at, offset, count, size) in [
        (80, 0, 3, 52),
        (92, extents_at, 2, 24),
        (104, groups_at, 1, 48),
        (116, devices_at, 1, 64),
    ] {
        put(&mut header, at, &(offset as u32).to_le_bytes());
        put(&mut header, at + 4, &(count as u32).to_le_bytes());
        put(&mut header, at + 8, &(size as u32).to_le_bytes());
    }
    let sum = Sha256::digest(&header);
    put(&mut header, 12, &sum);
    for slot in 0..4 {
        let at = 12288 + slot * 4096;
        put(&mut sup, at, &header);
        put(&mut sup, at + 128, &tables);
    }
    put(&mut sup, MIB, system);
    put(&mut sup, 2 * MIB, odm);
    sup
}

/// A 7 MiB disk: GPT, boot_a at 1 MiB, super at 2 MiB (4 MiB), and the backup GPT.
fn system_disk() -> Vec<u8> {
    let sectors: u64 = 7 * MIB as u64 / 512;
    let mut disk = vec![0u8; 7 * MIB];
    disk[446 + 4] = 0xee;
    put(&mut disk, 446 + 8, &1u32.to_le_bytes());
    put(&mut disk, 446 + 12, &((sectors - 1) as u32).to_le_bytes());
    put(&mut disk, 510, &[0x55, 0xaa]);
    let mut entries = vec![0u8; 128 * 128];
    let entry = |entries: &mut Vec<u8>, i: usize, first: u64, last: u64, name: &str| {
        let e = &mut entries[i * 128..(i + 1) * 128];
        e[0] = 0xaf;
        e[16] = i as u8 + 1;
        put(e, 32, &first.to_le_bytes());
        put(e, 40, &last.to_le_bytes());
        for (k, c) in name.encode_utf16().enumerate() {
            put(e, 56 + k * 2, &c.to_le_bytes());
        }
    };
    entry(&mut entries, 0, 2048, 4095, "boot_a");
    entry(&mut entries, 1, 4096, 4096 + 8192 - 1, "super");
    let header = |mine: u64, other: u64, entries_lba: u64| {
        let mut h = vec![0u8; 92];
        put(&mut h, 0, b"EFI PART");
        put(&mut h, 8, &0x0001_0000u32.to_le_bytes());
        put(&mut h, 12, &92u32.to_le_bytes());
        put(&mut h, 24, &mine.to_le_bytes());
        put(&mut h, 32, &other.to_le_bytes());
        put(&mut h, 40, &34u64.to_le_bytes());
        put(&mut h, 48, &(sectors - 34).to_le_bytes());
        put(&mut h, 56, b"disk guid 16 byt");
        put(&mut h, 72, &entries_lba.to_le_bytes());
        put(&mut h, 80, &128u32.to_le_bytes());
        put(&mut h, 84, &128u32.to_le_bytes());
        put(&mut h, 88, &crc32(&entries).to_le_bytes());
        let crc = crc32(&h);
        put(&mut h, 16, &crc.to_le_bytes());
        h
    };
    put(&mut disk, 512, &header(1, sectors - 1, 2));
    put(&mut disk, 1024, &entries);
    let end = disk.len();
    put(&mut disk, end - 33 * 512, &entries);
    put(&mut disk, end - 512, &header(sectors - 1, 1, sectors - 33));
    let boot: Vec<u8> = (0..MIB).map(|i| (i % 253) as u8).collect();
    put(&mut disk, MIB, &boot);
    let odm: Vec<u8> = (0..4096).map(|i| (i % 7) as u8 + 1).collect();
    let sup = super_partition(&source_erofs(), &odm);
    put(&mut disk, 2 * MIB, &sup);
    disk
}

fn keep() -> Vec<String> {
    vec!["odm".to_string()]
}

fn scratch(name: &str) -> PathBuf {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let dir = std::env::temp_dir().join(format!(
        "dsa-direct-mapped-{name}-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

/// The image's disk in a file, and what the build would record of its copy.
fn image(dir: &Path) -> (PathBuf, SystemDisk) {
    let path = dir.join("system.img");
    let disk = system_disk();
    fs::write(&path, &disk).unwrap();
    let mut dev = RawDisk::new(Cursor::new(disk)).unwrap();
    let described = describe(&mut dev, &keep()).unwrap();
    (path, described)
}

fn sha256_of(path: &Path, bytes: u64) -> String {
    let data = fs::read(path).unwrap();
    hex(&Sha256::digest(&data[..bytes as usize]))
}

fn nothing(_: &Progress) {}

#[test]
fn nfr1_the_produced_system_disk_matches_the_hash_the_image_names() {
    let dir = scratch("hash");
    let (source, expected) = image(&dir);
    assert!(expected.is_usable());
    assert_eq!(expected.bytes % (2 << 20), 0, "a whole number of 2 MiB");
    let store = Store::new(dir.join("copies"));
    assert_eq!(store.ready("1", &expected), None);
    let ready = store
        .produce("1", &source, &expected, &keep(), &mut nothing, &|| false)
        .unwrap();
    assert_eq!(ready.path, store.path("1"));
    assert_eq!(sha256_of(&ready.path, expected.bytes), expected.sha256);
    let file = fs::read(&ready.path).unwrap();
    assert_eq!(file.len() as u64, expected.bytes, "the disk's bytes alone");
    assert_eq!(store.ready("1", &expected), Some(ready.clone()));
    // Another hash than the build's is not this copy.
    let mut other = expected.clone();
    other.sha256 = "0".repeat(64);
    assert_eq!(store.ready("1", &other), None);

    // The copy's system_a holds the same tree, every inode mapped whole; odm_a is as it was.
    let disk = file;
    let mut dev = RawDisk::new(Cursor::new(disk.clone())).unwrap();
    let plan = disk::plan(&mut dev, &["system".into(), "odm".into()]).unwrap();
    assert_eq!(plan.super_bytes, expected.super_bytes);
    let system = &plan.partitions[0];
    assert_eq!(system.name, "system_a");
    let start = (plan.super_offset + system.offset) as usize;
    let mut copied = RawDisk::new(Cursor::new(
        disk[start..start + system.len as usize].to_vec(),
    ))
    .unwrap();
    let (copy, layouts) = tree_of(&mut copied);
    let mut original = RawDisk::new(Cursor::new(source_erofs())).unwrap();
    let (tree, _) = tree_of(&mut original);
    assert_eq!(copy, tree);
    assert!(layouts.iter().all(|&l| l == LAYOUT_FLAT_PLAIN));
    let odm = &plan.partitions[1];
    let at = (plan.super_offset + odm.offset) as usize;
    let want: Vec<u8> = (0..4096).map(|i| (i % 7) as u8 + 1).collect();
    assert_eq!(&disk[at..at + 4096], &want[..]);
    // The disk before super is the image's (past the GPT).
    let image = fs::read(&source).unwrap();
    assert_eq!(&disk[34 * 512..2 * MIB], &image[34 * 512..2 * MIB]);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn nfr1_the_system_disk_is_described_and_made_from_a_vhdx_like_the_images() {
    // The image ships system.vhdx as qemu-img writes it, with a 4-byte logical sector size
    // item among its metadata; the release tool describes the copy from it and the host
    // makes the copy from it.
    let dir = scratch("vhdx");
    let disk = system_disk();
    let vhdx = crate::vhdx::test_image::vhdx_like_qemu_img(&disk, MIB);
    let path = dir.join("system.vhdx");
    fs::write(&path, &vhdx).unwrap();
    let mut from_vhdx = crate::vhdx::open_disk(&path).unwrap();
    assert_eq!(from_vhdx.len(), disk.len() as u64);
    let described = describe(from_vhdx.as_mut(), &keep()).unwrap();
    let mut raw = RawDisk::new(Cursor::new(disk)).unwrap();
    assert_eq!(described, describe(&mut raw, &keep()).unwrap());
    assert!(described.is_usable());
    let store = Store::new(dir.join("copies"));
    let ready = store
        .produce("1", &path, &described, &keep(), &mut nothing, &|| false)
        .unwrap();
    assert_eq!(sha256_of(&ready.path, described.bytes), described.sha256);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn nfr1_a_tampered_system_disk_copy_is_rejected_and_made_again() {
    let dir = scratch("tampered");
    let (source, expected) = image(&dir);
    let store = Store::new(dir.join("copies"));
    let ready = store
        .produce("1", &source, &expected, &keep(), &mut nothing, &|| false)
        .unwrap();
    // A byte changed in place, the file's time put back as it was.
    let before = fs::metadata(&ready.path).unwrap().modified().unwrap();
    let mut data = fs::read(&ready.path).unwrap();
    data[3 * MIB] ^= 0xff;
    fs::write(&ready.path, &data).unwrap();
    fs::File::options()
        .write(true)
        .open(&ready.path)
        .unwrap()
        .set_modified(before)
        .unwrap();
    // The full check finds it, and removes it, so a boot does not use it.
    assert_eq!(
        store.verify("1", &expected, &mut nothing, &|| false),
        Ok(false)
    );
    assert!(!ready.path.exists());
    assert_eq!(store.ready("1", &expected), None);
    let again = store
        .produce("1", &source, &expected, &keep(), &mut nothing, &|| false)
        .unwrap();
    assert_eq!(sha256_of(&again.path, expected.bytes), expected.sha256);
    assert_eq!(
        store.verify("1", &expected, &mut nothing, &|| false),
        Ok(true)
    );
    // A change that moves the file's time is not used even before the full check.
    fs::write(&again.path, &data).unwrap();
    assert_eq!(store.ready("1", &expected), None);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn nfr1_a_partial_system_disk_copy_resumes_and_a_corrupt_one_is_made_again() {
    let dir = scratch("partial");
    let (source, expected) = image(&dir);
    let store = Store::new(dir.join("copies"));
    // Stopped after its first stretches.
    let asked = AtomicUsize::new(0);
    let stop = || asked.fetch_add(1, Ordering::Relaxed) > 3;
    assert_eq!(
        store.produce("1", &source, &expected, &keep(), &mut nothing, &stop),
        Err(Failure::Stopped)
    );
    assert!(store.part_path("1").exists());
    assert_eq!(
        store.ready("1", &expected),
        None,
        "a partial copy is not booted"
    );
    // It resumes.
    let ready = store
        .produce("1", &source, &expected, &keep(), &mut nothing, &|| false)
        .unwrap();
    assert_eq!(sha256_of(&ready.path, expected.bytes), expected.sha256);
    assert!(!store.part_path("1").exists());
    // A partial copy whose finished part was changed is found by the check at its end, and
    // the copy is made again from the start.
    fs::remove_file(&ready.path).unwrap();
    let asked = AtomicUsize::new(0);
    let stop = || asked.fetch_add(1, Ordering::Relaxed) > 3;
    assert_eq!(
        store.produce("1", &source, &expected, &keep(), &mut nothing, &stop),
        Err(Failure::Stopped)
    );
    let mut part = fs::read(store.part_path("1")).unwrap();
    part[100 * 1024] ^= 1;
    fs::write(store.part_path("1"), &part).unwrap();
    let ready = store
        .produce("1", &source, &expected, &keep(), &mut nothing, &|| false)
        .unwrap();
    assert_eq!(sha256_of(&ready.path, expected.bytes), expected.sha256);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn nfr1_a_copy_with_another_hash_than_the_images_is_never_used() {
    let dir = scratch("mismatch");
    let (source, described) = image(&dir);
    let store = Store::new(dir.join("copies"));
    let other = "ab".repeat(32);
    // The hash of its pieces is what a copy is checked with, and the whole one for an image from
    // before that.
    let by_pieces = SystemDisk {
        pieces_sha256: Some(other.clone()),
        ..described.clone()
    };
    let whole = SystemDisk {
        sha256: other,
        pieces_sha256: None,
        ..described
    };
    for expected in [by_pieces, whole] {
        let result = store.produce("1", &source, &expected, &keep(), &mut nothing, &|| false);
        assert!(matches!(result, Err(Failure::Mismatch(_))), "{result:?}");
        assert!(!store.path("1").exists());
        assert!(!store.part_path("1").exists());
    }
    // Another format is not made at all.
    let (_, mut other) = image(&dir);
    other.format = FORMAT + 1;
    assert!(matches!(
        store.produce("1", &source, &other, &keep(), &mut nothing, &|| false),
        Err(Failure::Failed(_))
    ));
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn nfr1_a_replaced_image_takes_its_system_disk_copy_with_it() {
    let dir = scratch("replaced");
    let (source, expected) = image(&dir);
    let store = Store::new(dir.join("copies"));
    let old = store
        .produce(
            "17.0.0-1-1",
            &source,
            &expected,
            &keep(),
            &mut nothing,
            &|| false,
        )
        .unwrap();
    assert!(old.path.exists());
    let new = store
        .produce(
            "17.0.0-1-2",
            &source,
            &expected,
            &keep(),
            &mut nothing,
            &|| false,
        )
        .unwrap();
    assert!(new.path.exists());
    // Making the new one leaves the old one, which is what starts until then.
    assert!(old.path.exists());
    store.remove_others(&["17.0.0-1-2", "17.0.0-1-1"]);
    assert!(old.path.exists() && new.path.exists());
    store.remove_others(&["17.0.0-1-2"]);
    assert!(new.path.exists());
    assert!(!old.path.exists());
    assert_eq!(store.ready("17.0.0-1-1", &expected), None);
    let left: Vec<String> = fs::read_dir(store.folder())
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    assert!(
        left.iter().all(|name| name.starts_with("17.0.0-1-2.")),
        "{left:?}"
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn nfr1_the_copys_super_partition_ends_after_its_last_partition() {
    let disk = system_disk();
    let mut dev = RawDisk::new(Cursor::new(disk)).unwrap();
    let plan = disk::plan(&mut dev, &keep()).unwrap();
    // Metadata to 1 MiB, system_a (10 blocks, aligned to 1 MiB), odm_a (4 KiB, one more).
    assert_eq!(plan.super_bytes, 3 << 20);
    assert_eq!(plan.super_offset, 2 << 20);
    assert_eq!(plan.disk_bytes, 6 << 20);
    let names: Vec<&str> = plan.partitions.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(names, ["system_a", "odm_a"]);
}

/// An image folder as the store keeps it: its `image.json`, naming the copy of its system disk,
/// and the disk.
fn image_folder(root: &Path, version: &str) -> PathBuf {
    let dir = root.join(version);
    fs::create_dir_all(&dir).unwrap();
    // The disk comes last and in one step: a service that has the image may remove it as soon as it is there. Nor is
    // anything else made beside the images, which the service removes when it does not know it.
    let aside = root.with_file_name(format!("{version}.aside"));
    fs::create_dir_all(&aside).unwrap();
    let (source, expected) = image(&aside);
    let manifest = serde_json::json!({
        "version": version,
        "files": { "system.img": {} },
        "direct_mapped": {
            "hosted_fstab_suffix": "dsa_hosted",
            "verified_partitions": ["odm"],
            "system_disk": expected,
        },
    });
    fs::write(dir.join("image.json"), manifest.to_string()).unwrap();
    fs::rename(&source, dir.join("system.img")).unwrap();
    fs::remove_dir(&aside).unwrap();
    dir
}

/// The image `current` with none before it to start from.
fn alone(current: (String, PathBuf)) -> super::worker::Wanted {
    super::worker::Wanted {
        current,
        before: None,
    }
}

#[test]
fn nfr1_no_boot_uses_the_copy_before_it_is_made_and_checked() {
    let root = scratch("worker");
    let first = image_folder(&root.join("images"), "17.0.0-1-1");
    let current = Arc::new(Mutex::new((String::from("17.0.0-1-1"), first.clone())));
    let lines = Arc::new(Mutex::new(Vec::<String>::new()));
    let (gate, gate_open) = (Arc::new(Mutex::new(false)), Arc::new(Condvar::new()));
    let images = {
        let current = Arc::clone(&current);
        let lines = Arc::clone(&lines);
        let (gate, gate_open) = (Arc::clone(&gate), Arc::clone(&gate_open));
        DirectMappedImages::start(
            Store::new(root.join("direct-mapped")),
            Box::new(move || Some(alone(current.lock().unwrap().clone()))),
            // The thread waits until the test has seen that a boot gets no copy.
            Box::new(move || {
                let mut open = gate.lock().unwrap();
                while !*open {
                    open = gate_open.wait(open).unwrap();
                }
                Ok(())
            }),
            Arc::new(move |line: &str| lines.lock().unwrap().push(line.to_string())),
        )
    };
    // While the copy is being made, a boot is told so and gets none.
    let why = images.boot_disk("17.0.0-1-1", &first).unwrap_err();
    assert!(why.contains("not made and checked yet"), "{why}");
    *gate.lock().unwrap() = true;
    gate_open.notify_all();
    assert!(images.wait_checked("17.0.0-1-1", Duration::from_secs(60)));
    let (ready, support) = images.boot_disk("17.0.0-1-1", &first).unwrap();
    assert_eq!(ready.super_bytes, support.system_disk.super_bytes);
    assert!(lines
        .lock()
        .unwrap()
        .iter()
        .any(|l| l.contains("making the uncompressed")));
    // A replaced image: the new one's copy is made and the old one's removed.
    let second = image_folder(&root.join("images"), "17.0.0-1-2");
    *current.lock().unwrap() = (String::from("17.0.0-1-2"), second.clone());
    images.kick();
    assert!(images.wait_checked("17.0.0-1-2", Duration::from_secs(60)));
    assert!(!ready.path.exists());
    assert!(images.boot_disk("17.0.0-1-1", &first).is_err());
    images.stop();
    // A service started again checks the copy before a boot uses it.
    let again = DirectMappedImages::start(
        Store::new(root.join("direct-mapped")),
        Box::new(move || Some(alone((String::from("17.0.0-1-2"), second.clone())))),
        Box::new(|| Ok(())),
        Arc::new(|_: &str| {}),
    );
    assert!(again.wait_checked("17.0.0-1-2", Duration::from_secs(60)));
    again.stop();
    let _ = fs::remove_dir_all(&root);
}

/// The copy of an image that became the current one is made without a boot asking for it,
/// whoever made it current: here a store of its own over the same folder, as
/// `dsa android install-image` opens one beside the service.
#[test]
fn nfr1_nfr3_the_copy_follows_the_image_store_and_not_a_clock() {
    use crate::update::policy::InstalledImage;
    use crate::update::store::ImageStore;
    let root = scratch("follows");
    let images_of = |build: u64| {
        let version = format!("17.0.0-1-{build}");
        image_folder(&root.join("images"), &version);
        InstalledImage {
            version,
            android_major: 17,
            build,
        }
    };
    let first = images_of(1);
    let store = Arc::new(
        ImageStore::open(&root, &first)
            .unwrap()
            .hearing_other_programs(),
    );
    let images = DirectMappedImages::start(
        Store::new(root.join("direct-mapped")),
        super::worker::current_image(Some(Arc::clone(&store)), None),
        Box::new(|| Ok(())),
        Arc::new(|_: &str| {}),
    );
    images.follow(&store);
    assert!(images.wait_checked(&first.version, Duration::from_secs(60)));
    let second = images_of(2);
    assert!(store.adopt_bundled(&second).unwrap());
    assert!(images.wait_checked(&second.version, Duration::from_secs(60)));
    let third = images_of(3);
    let other = ImageStore::open(&root, &first).unwrap();
    assert!(other.adopt_bundled(&third).unwrap());
    assert!(images.wait_checked(&third.version, Duration::from_secs(60)));
    images.stop();
    drop(store);
    let _ = fs::remove_dir_all(&root);
}

/// A boot that needs the copy while the background thread is making it waits for that copy and
/// neither makes it a second time nor reads all of it to check it again once the store is free,
/// however long the thread takes until it goes on.
#[test]
fn fr14_a_boot_waiting_for_the_background_copy_neither_makes_nor_reads_it_again() {
    let root = scratch("made-once");
    let dir = image_folder(&root.join("images"), "17.0.0-1-1");
    let lines = Arc::new(Mutex::new(Vec::<String>::new()));
    // (the background thread is inside the store, the boot is waiting for it, the boot is done)
    let release = Arc::new((Mutex::new((false, false, false)), Condvar::new()));
    let images = {
        let dir = dir.clone();
        let lines = Arc::clone(&lines);
        let release = Arc::clone(&release);
        DirectMappedImages::start(
            Store::new(root.join("direct-mapped")),
            Box::new(move || Some(alone((String::from("17.0.0-1-1"), dir.clone())))),
            Box::new(|| Ok(())),
            Arc::new(move |line: &str| {
                lines.lock().unwrap().push(line.to_string());
                let (open, opened) = &*release;
                if line.contains("this start makes it") {
                    open.lock().unwrap().1 = true;
                    opened.notify_all();
                } else if line.starts_with("direct-mapped: making the system disk") {
                    // The background thread holds the store here until the boot waits for it.
                    let mut open = open.lock().unwrap();
                    open.0 = true;
                    opened.notify_all();
                    while !open.1 {
                        open = opened.wait(open).unwrap();
                    }
                } else if line.contains("the next start of Android maps it") {
                    // It has left the store, and does nothing more until the boot has its disk.
                    let mut open = open.lock().unwrap();
                    while !open.2 {
                        open = opened.wait(open).unwrap();
                    }
                }
            }),
        )
    };
    // Let the background thread reach its first progress line, inside the store.
    {
        let (open, opened) = &*release;
        let mut open = open.lock().unwrap();
        while !open.0 {
            open = opened.wait(open).unwrap();
        }
    }
    let made = images.boot_disk_made("17.0.0-1-1", &dir);
    {
        let (open, opened) = &*release;
        open.lock().unwrap().2 = true;
        opened.notify_all();
    }
    let (ready, _) = made.unwrap();
    assert!(ready.path.exists());
    let lines = lines.lock().unwrap();
    assert!(
        lines
            .iter()
            .any(|l| l.contains("was already there and checked")),
        "{lines:#?}"
    );
    assert!(
        !lines.iter().any(|l| l.contains("made for this start")),
        "{lines:#?}"
    );
    // The thread that made it checked it. Nobody else does.
    let checks = lines
        .iter()
        .filter(|l| l.starts_with("direct-mapped: checking the system disk"))
        .count();
    assert_eq!(checks, 1, "{lines:#?}");
    drop(lines);
    images.stop();
    let _ = fs::remove_dir_all(&root);
}

/// The copy is hashed in pieces beside each other, and that hash finds what the hash of the whole
/// disk finds; an image from before it is checked with that one.
#[test]
fn nfr4_the_copy_is_checked_in_pieces_and_every_byte_still_counts() {
    let dir = scratch("pieces");
    let (source, expected) = image(&dir);
    let pieces = expected.pieces_sha256.clone().unwrap();
    assert_eq!(expected.hash(), pieces);
    let store = Store::new(dir.join("copies"));
    let ready = store
        .produce("1", &source, &expected, &keep(), &mut nothing, &|| false)
        .unwrap();
    let data = fs::read(&ready.path).unwrap();
    let one_by_one: Vec<u8> = data
        .chunks(4 * MIB)
        .flat_map(|piece| Sha256::digest(piece).to_vec())
        .collect();
    assert_eq!(pieces, hex(&Sha256::digest(&one_by_one)));
    let hash = |expected: &SystemDisk| expected.hash_of(&ready.path, &mut nothing, &|| false);
    assert_eq!(hash(&expected), Ok(pieces.clone()));
    let mut before = expected.clone();
    before.pieces_sha256 = None;
    assert!(before.is_usable());
    assert_eq!(hash(&before), Ok(expected.sha256.clone()));
    // A byte of the first piece, of the last one, and a disk that is shorter.
    for at in [0, data.len() - 1] {
        let mut other = data.clone();
        other[at] ^= 1;
        fs::write(&ready.path, &other).unwrap();
        assert_ne!(hash(&expected), Ok(pieces.clone()));
    }
    fs::write(&ready.path, &data[..data.len() - 1]).unwrap();
    assert!(matches!(hash(&expected), Err(Failure::Mismatch(_))));
    // An image that names something else than a hash describes no disk this host makes.
    let mut wrong = expected.clone();
    wrong.pieces_sha256 = Some("ab".into());
    assert!(!wrong.is_usable());
    let _ = fs::remove_dir_all(&dir);
}

/// However a file system's copy is cut into stretches, they are the same bytes.
#[test]
fn nfr4_the_stretches_of_a_copy_are_the_copy() {
    let mut dev = RawDisk::new(Cursor::new(source_erofs())).unwrap();
    let mut reader = Reader::new(&mut dev).unwrap();
    let plan = erofs_write::plan(&mut reader, erofs_write::Layout::Packed).unwrap();
    let mut whole = Vec::new();
    erofs_write::write(&mut reader, &plan, &mut whole, &|| false).unwrap();
    let stretches = plan.stretches(1);
    assert!(stretches.len() > 2);
    // Written in any order, each where it says it is.
    let mut apart = vec![0xffu8; whole.len()];
    for stretch in stretches.iter().rev() {
        let mut bytes = Vec::new();
        erofs_write::write_stretch(&mut reader, &plan, stretch, &mut bytes, &|| false).unwrap();
        assert_eq!(bytes.len() as u64, stretch.len);
        put(&mut apart, stretch.offset as usize, &bytes);
    }
    assert!(apart == whole);
}

/// A boot that needs the copy does not wait behind the thread that makes it at the lowest
/// priority: the thread leaves the store, and the boot goes on where it was.
#[test]
fn nfr4_a_boot_goes_on_with_the_copy_the_background_began() {
    let dir = scratch("goes-on");
    let (source, expected) = image(&dir);
    let store = Store::new(dir.join("copies"));
    let asked = AtomicUsize::new(0);
    let awaited = || asked.fetch_add(1, Ordering::Relaxed) > 3;
    let never = || false;
    let begun = store.produce_then(
        "1",
        &source,
        &expected,
        &keep(),
        &mut nothing,
        &never,
        &awaited,
        &|| {},
    );
    assert_eq!(begun, Err(Failure::Stopped));
    let resume = fs::read_to_string(store.resume_path("1")).unwrap();
    let resume: Resume = serde_json::from_str(&resume).unwrap();
    assert!(resume.stretches_done > 0);
    let mut first = None;
    let (ready, made) = store
        .make_unless_there(
            "1",
            &source,
            &expected,
            &keep(),
            &mut |progress| {
                first.get_or_insert(progress.done);
            },
            &never,
            &never,
            &|| {},
        )
        .unwrap();
    assert!(made);
    // What was done is not made again: the first it hears of is past it.
    assert!(first.unwrap() > 2 * MIB as u64);
    assert_eq!(sha256_of(&ready.path, expected.bytes), expected.sha256);
    assert!(!store.part_path("1").exists());
    let _ = fs::remove_dir_all(&dir);
}

/// The copy of a downloaded image is made while the image before it is still the current one,
/// whose copy stays until then, so no start waits for it.
#[test]
fn nfr4_a_downloaded_image_has_its_copy_before_it_is_current() {
    let root = scratch("ahead");
    let first = image_folder(&root.join("images"), "17.0.0-1-1");
    let second = image_folder(&root.join("images"), "17.0.0-1-2");
    let current = Arc::new(Mutex::new((String::from("17.0.0-1-1"), first.clone())));
    let images = {
        let current = Arc::clone(&current);
        DirectMappedImages::start(
            Store::new(root.join("direct-mapped")),
            Box::new(move || Some(alone(current.lock().unwrap().clone()))),
            Box::new(|| Ok(())),
            Arc::new(|_: &str| {}),
        )
    };
    assert!(images.wait_checked("17.0.0-1-1", Duration::from_secs(60)));
    images.make_ahead("17.0.0-1-2", &second);
    let (old, _) = images.boot_disk("17.0.0-1-1", &first).unwrap();
    let (new, _) = images.boot_disk("17.0.0-1-2", &second).unwrap();
    assert!(old.path.exists() && new.path.exists());
    // It becomes the current one: the other's copy goes, its own stays.
    *current.lock().unwrap() = (String::from("17.0.0-1-2"), second.clone());
    images.kick();
    let deadline = std::time::Instant::now() + Duration::from_secs(60);
    while old.path.exists() && std::time::Instant::now() < deadline {
        std::thread::yield_now();
    }
    assert!(!old.path.exists() && new.path.exists());
    // An image whose copy cannot be made keeps nobody waiting.
    let empty = root.join("images").join("17.0.0-1-3");
    fs::create_dir_all(&empty).unwrap();
    images.make_ahead("17.0.0-1-3", &empty);
    images.stop();
    let _ = fs::remove_dir_all(&root);
}

/// Waits until `done`, which another thread brings about, for at most a minute.
fn wait_until(done: impl Fn() -> bool) {
    let deadline = std::time::Instant::now() + Duration::from_secs(60);
    while !done() {
        assert!(std::time::Instant::now() < deadline);
        std::thread::yield_now();
    }
}

/// The service of a host whose Android runs from the copies alone, over the images in `root`.
fn one_disk_service(
    root: &Path,
    first: &crate::update::policy::InstalledImage,
) -> (
    Arc<crate::update::store::ImageStore>,
    Arc<DirectMappedImages>,
) {
    let store = Arc::new(crate::update::store::ImageStore::open(root, first).unwrap());
    let images = DirectMappedImages::start(
        Store::new(root.join("disks")),
        super::worker::current_image(Some(Arc::clone(&store)), None),
        Box::new(|| Ok(())),
        Arc::new(|_: &str| {}),
    );
    images.keep_only_copies(&store);
    (store, images)
}

fn installed_image(root: &Path, build: u64) -> (crate::update::policy::InstalledImage, PathBuf) {
    let version = format!("17.0.0-1-{build}");
    let dir = image_folder(&root.join("images"), &version);
    let image = crate::update::policy::InstalledImage {
        version,
        android_major: 17,
        build,
    };
    (image, dir)
}

/// An image has one system disk on this computer, the one Android runs from. The image before it
/// keeps its own for as long as it may be gone back to, and both go with their image.
#[test]
fn nfr4_an_image_has_one_system_disk_from_when_it_is_ready_until_it_goes() {
    use crate::update::store::image_is_usable;
    let root = scratch("one-disk");
    let (first, first_dir) = installed_image(&root, 1);
    let (store, images) = one_disk_service(&root, &first);
    wait_until(|| !first_dir.join("system.img").exists());
    assert!(image_is_usable(&first_dir));
    let (first_disk, _) = images.boot_disk_made(&first.version, &first_dir).unwrap();

    let (second, second_dir) = installed_image(&root, 2);
    assert!(store.adopt_bundled(&second).unwrap());
    wait_until(|| !second_dir.join("system.img").exists());
    let (second_disk, _) = images.boot_disk_made(&second.version, &second_dir).unwrap();
    // The way back needs nothing made.
    assert!(image_is_usable(&first_dir) && first_disk.path.exists());
    images.stop();
    drop((store, images));

    // Another run of the service checks the disk that is there, and boots it.
    let (store, images) = one_disk_service(&root, &first);
    images.boot_disk_made(&second.version, &second_dir).unwrap();
    // The one before an image that booted can still be gone back to.
    store.confirm().unwrap();
    assert!(image_is_usable(&first_dir) && first_disk.path.exists());

    // It goes with its disk once another image has its place.
    let (third, third_dir) = installed_image(&root, 3);
    assert!(store.adopt_bundled(&third).unwrap());
    wait_until(|| !third_dir.join("system.img").exists());
    let (third_disk, _) = images.boot_disk_made(&third.version, &third_dir).unwrap();
    assert!(first_disk.path.exists());
    store.confirm().unwrap();
    wait_until(|| !first_disk.path.exists());
    assert!(!first_dir.exists());
    for (dir, disk) in [(&second_dir, &second_disk), (&third_dir, &third_disk)] {
        assert!(disk.path.exists() && image_is_usable(dir));
    }
    // A repair brings the compressed disk back: it goes again, and the one there stays.
    image_folder(&root.join("images"), &third.version);
    images.kick();
    wait_until(|| !third_dir.join("system.img").exists());
    assert!(third_disk.path.exists());
    // An image whose disk is gone is not a whole one.
    images.stop();
    fs::remove_file(&third_disk.path).unwrap();
    assert!(!image_is_usable(&third_dir));
    let _ = fs::remove_dir_all(&root);
}

/// A changed byte in the one system disk: it is not booted, the reason says so, and the image is
/// given up, to be downloaded again.
#[test]
fn nfr4_a_changed_system_disk_is_refused_and_its_image_given_up() {
    let root = scratch("one-disk-changed");
    let (first, dir) = installed_image(&root, 1);
    let (store, images) = one_disk_service(&root, &first);
    wait_until(|| !dir.join("system.img").exists());
    let (disk, _) = images.boot_disk_made(&first.version, &dir).unwrap();
    images.stop();
    drop((store, images));
    let mut bytes = fs::read(&disk.path).unwrap();
    let middle = bytes.len() / 2;
    bytes[middle] ^= 1;
    fs::write(&disk.path, bytes).unwrap();

    let store = Arc::new(crate::update::store::ImageStore::open(&root, &first).unwrap());
    // Nobody looks at the images but the boot.
    let images = DirectMappedImages::start(
        Store::new(root.join("disks")),
        Box::new(|| None),
        Box::new(|| Ok(())),
        Arc::new(|_: &str| {}),
    );
    images.keep_only_copies(&store);
    let why = images.boot_disk_made(&first.version, &dir).unwrap_err();
    assert!(crate::start_failure::is_not_verified(&why), "{why}");
    assert!(why.contains("changed or damaged"), "{why}");
    assert!(!disk.path.exists() && !store.has_image(&first.version));
    assert!(store
        .lost_because()
        .unwrap()
        .contains("downloads this Android again"));
    images.stop();
    let _ = fs::remove_dir_all(&root);
}

/// The image an installer brought is ready before the service starts, and an older one than the
/// computer runs is left alone.
#[test]
fn nfr4_an_installer_readies_the_image_it_brought() {
    use super::worker::ready_installed_image;
    let root = scratch("installer");
    let disks = Store::new(root.join("disks"));
    let (first, first_dir) = installed_image(&root, 1);
    ready_installed_image(&disks, &root, &first, &|_| {}).unwrap();
    assert!(disks.path(&first.version).exists() && !first_dir.join("system.img").exists());
    // Again, as a repair runs it: nothing to do.
    ready_installed_image(&disks, &root, &first, &|_| {}).unwrap();
    let (newer, _) = installed_image(&root, 3);
    crate::update::store::ImageStore::open(&root, &newer).unwrap();
    let (older, older_dir) = installed_image(&root, 2);
    ready_installed_image(&disks, &root, &older, &|_| {}).unwrap();
    assert!(!disks.path(&older.version).exists() && older_dir.join("system.img").exists());
    let _ = fs::remove_dir_all(&root);
}

/// A copy that could not be made for a cause on this computer (here a file where the copies'
/// folder should be) stops the start with that cause, and is made by the first start after the
/// cause is gone, without the service having to restart.
#[test]
fn fr14_a_copy_that_could_not_be_made_is_made_by_the_next_start() {
    let root = scratch("made-later");
    let dir = image_folder(&root.join("images"), "17.0.0-1-1");
    let folder = root.join("direct-mapped");
    fs::write(&folder, b"in the way").unwrap();
    let images = DirectMappedImages::start(
        Store::new(&folder),
        Box::new(|| None),
        Box::new(|| Ok(())),
        Arc::new(|_: &str| {}),
    );
    let why = images.boot_disk_made("17.0.0-1-1", &dir).unwrap_err();
    assert!(why.contains(&folder.display().to_string()), "{why}");
    assert!(!crate::start_failure::is_image_problem(&why), "{why}");
    fs::remove_file(&folder).unwrap();
    let (ready, _) = images.boot_disk_made("17.0.0-1-1", &dir).unwrap();
    assert!(ready.path.exists());
    images.stop();
    let _ = fs::remove_dir_all(&root);
}

/// A kernel that is a program of the host boots nothing but the copy, so an image that brings
/// no direct-mapped system disk cannot boot on any host: the start blames the image, and an
/// update on trial is undone.
#[test]
fn fr14_an_image_without_a_direct_mapped_disk_is_the_images_problem() {
    let root = scratch("no-support");
    let dir = root.join("images").join("16.0.2");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("system.vhdx"), b"not an image").unwrap();
    let images = DirectMappedImages::start(
        Store::new(root.join("direct-mapped")),
        Box::new(|| None),
        Box::new(|| Ok(())),
        Arc::new(|_: &str| {}),
    );
    let why = images.boot_disk_made("16.0.2", &dir).unwrap_err();
    assert!(crate::start_failure::is_image_problem(&why), "{why}");
    images.stop();
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn fr14_a_copy_without_room_says_how_much_is_missing_and_keeps_none_of_it() {
    use std::sync::atomic::AtomicU64;
    let dir = scratch("room");
    let (source, expected) = image(&dir);
    let room = Arc::new(AtomicU64::new(u64::MAX));
    let store = {
        let room = Arc::clone(&room);
        Store::new(dir.join("copies")).with_free_room(move |_| Ok(room.load(Ordering::Relaxed)))
    };
    // A run that stopped midway, and then the disk filled up: what it wrote goes too.
    let asked = AtomicUsize::new(0);
    let stop = || asked.fetch_add(1, Ordering::Relaxed) > 3;
    assert_eq!(
        store.produce("1", &source, &expected, &keep(), &mut nothing, &stop),
        Err(Failure::Stopped)
    );
    assert!(store.part_path("1").exists());
    room.store(4096, Ordering::Relaxed);
    let failed = store.produce("1", &source, &expected, &keep(), &mut nothing, &|| false);
    let Err(Failure::NoRoom(missing)) = failed else {
        panic!("{failed:?}");
    };
    assert_eq!(missing.bytes, expected.bytes - 4096);
    assert_eq!(missing.folder, store.folder());
    assert!(
        missing.to_string().starts_with(&format!(
            "{} MiB more room in ",
            missing.bytes.div_ceil(1 << 20)
        )),
        "{missing}"
    );
    assert!(!store.part_path("1").exists());
    assert!(!store.resume_path("1").exists());
    // As much as it needs is enough.
    room.store(expected.bytes, Ordering::Relaxed);
    store
        .produce("1", &source, &expected, &keep(), &mut nothing, &|| false)
        .unwrap();
    let _ = fs::remove_dir_all(&dir);
}

/// A new image whose copy the disk has no room for does not take the place of the one before it:
/// starts boot that one, whose copy stays, until there is room and the next start asks again.
#[test]
fn fr14_android_starts_from_the_image_before_until_the_new_ones_copy_is_there() {
    use crate::update::current::current_image;
    use crate::update::policy::InstalledImage;
    use crate::update::store::ImageStore;
    use std::sync::atomic::AtomicU64;
    let root = scratch("instead");
    let image_of = |build: u64| {
        let version = format!("17.0.0-1-{build}");
        image_folder(&root.join("images"), &version);
        InstalledImage {
            version,
            android_major: 17,
            build,
        }
    };
    let first = image_of(1);
    let store = Arc::new(ImageStore::open(&root, &first).unwrap());
    store
        .record_schema(&first.version, dsa_protocol::SCHEMA_HASH_HEX)
        .unwrap();
    let room = Arc::new(AtomicU64::new(u64::MAX));
    let copies = {
        let room = Arc::clone(&room);
        Store::new(root.join("direct-mapped"))
            .with_free_room(move |_| Ok(room.load(Ordering::Relaxed)))
    };
    let images = DirectMappedImages::start(
        copies.clone(),
        super::worker::current_image(Some(Arc::clone(&store)), None),
        Box::new(|| Ok(())),
        Arc::new(|_: &str| {}),
    );
    images.follow(&store);
    assert!(images.wait_checked(&first.version, Duration::from_secs(60)));
    let boots = || {
        current_image(Some(&store), None)
            .map(|image| (image.version.unwrap(), image.instead_of))
            .unwrap()
    };
    assert_eq!(boots(), (first.version.clone(), None));

    room.store(0, Ordering::Relaxed);
    let second = image_of(2);
    assert!(store.adopt_bundled(&second).unwrap());
    assert!(!images.wait_checked(&second.version, Duration::from_secs(60)));
    assert!(store.missing_room(&second.version).is_some());
    assert_eq!(
        boots(),
        (first.version.clone(), Some(second.version.clone()))
    );
    assert!(copies.path(&first.version).exists());
    // The new image is not blamed, and stays the one to come.
    let state = store.state().unwrap();
    assert_eq!(state.current, second);
    assert!(state.on_trial && state.failed.is_empty());

    // There is room, and the next start asks for the copy again.
    room.store(u64::MAX, Ordering::Relaxed);
    store.make_copy_again(&second.version);
    assert!(images.wait_checked(&second.version, Duration::from_secs(60)));
    assert_eq!(store.missing_room(&second.version), None);
    assert_eq!(boots(), (second.version.clone(), None));
    // A start decided before that still boots what it was decided to.
    let decided = store.start_image_as(&first.version).unwrap();
    assert_eq!(decided.image, first);
    // The one before stays to go back to until the new one has started.
    assert!(copies.path(&first.version).exists());
    store.confirm().unwrap();
    // The thread takes away what no start uses any more at its next look.
    images.stop();
    let looked = DirectMappedImages::start(
        copies.clone(),
        super::worker::current_image(Some(Arc::clone(&store)), None),
        Box::new(|| Ok(())),
        Arc::new(|_: &str| {}),
    );
    assert!(looked.wait_checked(&second.version, Duration::from_secs(60)));
    assert!(!copies.path(&first.version).exists());
    looked.stop();
    let _ = fs::remove_dir_all(&root);
}

/// With no image before it to start from, a start of the current image says what room it lacks.
#[test]
fn fr14_a_first_image_without_room_says_how_much_is_missing() {
    let root = scratch("first-room");
    let dir = image_folder(&root.join("images"), "17.0.0-1-1");
    let images = DirectMappedImages::start(
        Store::new(root.join("direct-mapped")).with_free_room(|_| Ok(0)),
        Box::new(|| None),
        Box::new(|| Ok(())),
        Arc::new(|_: &str| {}),
    );
    let why = images.boot_disk_made("17.0.0-1-1", &dir).unwrap_err();
    assert!(why.contains("MiB more room in"), "{why}");
    assert!(!crate::start_failure::is_image_problem(&why), "{why}");
    images.stop();
    let _ = fs::remove_dir_all(&root);
}

/// An erofs whose root folder holds a file of each of `lengths`, uncompressed, with contents of its own.
fn plain_erofs(lengths: &[usize]) -> Vec<u8> {
    let names_of: Vec<String> = (0..lengths.len()).map(|i| format!("{i:04}")).collect();
    let inodes = align(32 * (lengths.len() + 2), BLOCK as usize);
    let entries: Vec<(&str, u64, u8)> = [(".", 1, 2), ("..", 1, 2)]
        .into_iter()
        .chain((names_of.iter().zip(2..)).map(|(name, nid)| (name.as_str(), nid, 1)))
        .collect();
    let folder = names(&entries);
    assert!(folder.len() <= BLOCK as usize);
    let mut image = vec![0u8; BLOCK as usize + inodes];
    let add = |image: &mut Vec<u8>, slot: usize, mode: u16, data: &[u8]| {
        let block = image.len() / BLOCK as usize;
        image.extend_from_slice(data);
        image.resize(align(image.len(), BLOCK as usize), 0);
        let inode = compact_inode(0, mode, 1, data.len() as u32, block as u32, 0);
        put(image, BLOCK as usize + slot * 32, &inode);
    };
    add(&mut image, 1, S_IFDIR | 0o755, &folder);
    for (i, length) in lengths.iter().enumerate() {
        // The same in every image for the same file, and unlike every other file's.
        let data: Vec<u8> = (0..*length)
            .map(|at| (at / 251 + at * (2 * i + 3) + i * i) as u8)
            .collect();
        add(&mut image, i + 2, 0o100_644, &data);
    }
    let mut sb = [0u8; 128];
    put(&mut sb, 0, &erofs_read::MAGIC.to_le_bytes());
    sb[12] = 12;
    put(&mut sb, 14, &1u16.to_le_bytes());
    put(&mut sb, 16, &(lengths.len() as u64 + 1).to_le_bytes());
    put(
        &mut sb,
        36,
        &((image.len() / BLOCK as usize) as u32).to_le_bytes(),
    );
    put(&mut sb, 40, &1u32.to_le_bytes());
    put(&mut image, 1024, &sb);
    image
}

/// The copy of `image` in `layout`, whose files are the same as the image's, and where each file's data
/// begins with its length.
fn laid_out(image: &[u8], layout: erofs_write::Layout) -> (Vec<u8>, Vec<(u64, u64)>) {
    let mut dev = RawDisk::new(Cursor::new(image.to_vec())).unwrap();
    let (tree, _) = tree_of(&mut dev);
    let mut reader = Reader::new(&mut dev).unwrap();
    let plan = erofs_write::plan(&mut reader, layout).unwrap();
    let mut copy = Vec::new();
    erofs_write::write(&mut reader, &plan, &mut copy, &|| false).unwrap();
    assert_eq!(copy.len() as u64, plan.bytes());
    // Written in stretches, in any order, it is the same.
    let mut apart = vec![0xffu8; copy.len()];
    for stretch in plan.stretches(1).iter().rev() {
        let mut bytes = Vec::new();
        erofs_write::write_stretch(&mut reader, &plan, stretch, &mut bytes, &|| false).unwrap();
        assert_eq!(bytes.len() as u64, stretch.len);
        put(&mut apart, stretch.offset as usize, &bytes);
    }
    assert!(apart == copy);
    let mut copied = RawDisk::new(Cursor::new(copy.clone())).unwrap();
    let (copy_tree, _) = tree_of(&mut copied);
    assert!(copy_tree == tree, "the copy holds the image's files");
    let mut reader = Reader::new(&mut copied).unwrap();
    let root = reader.inode(reader.sb.root_nid).unwrap();
    let mut places = Vec::new();
    for entry in reader.entries(&root).unwrap() {
        let inode = reader.inode(entry.nid).unwrap();
        if inode.kind() != S_IFDIR {
            places.push((u64::from(inode.raw) * BLOCK, inode.size));
        }
    }
    (copy, places)
}

const PIECE: u64 = dsx_files::pieces::PIECE;

/// Long files among small ones, as a system's folders have them.
fn lengths() -> Vec<usize> {
    let mut lengths = Vec::new();
    for i in 0..40 {
        lengths.push(match i % 4 {
            0 => 65_536 + i * 5_000,
            1 => 9_000 + i * 100,
            2 => 3_000,
            _ => 30_000,
        });
    }
    lengths
}

#[test]
fn x_nfr11_each_long_file_begins_with_a_piece() {
    let image = plain_erofs(&lengths());
    for within in [0, 4096, PIECE - 4096] {
        let layout = erofs_write::Layout::Pieces { within };
        let (copy, places) = laid_out(&image, layout);
        for (at, length) in &places {
            assert!(*length < PIECE || (at + within) % PIECE == 0, "{at}");
        }
        // The small files fill most of what is free before the long ones.
        let (packed, _) = laid_out(&image, erofs_write::Layout::Packed);
        let more = copy.len() - packed.len();
        let bare: u64 = places
            .iter()
            .filter(|(_, length)| *length >= PIECE)
            .map(|(_, length)| length.next_multiple_of(PIECE) - length)
            .sum();
        assert!((more as u64) < bare / 2, "{more} of {bare} bytes stay free");
    }
}

/// How many pieces of `new` are nowhere in `old`.
fn pieces_not_in(new: &[u8], old: &[u8]) -> usize {
    let there: std::collections::BTreeSet<&[u8]> = old.chunks(PIECE as usize).collect();
    let each = new.chunks(PIECE as usize);
    each.filter(|piece| !there.contains(piece)).count()
}

#[test]
fn x_nfr11_a_file_that_grew_by_a_block_changes_only_the_pieces_near_it() {
    let before = lengths();
    let mut after = before.clone();
    after[4] += 4096;
    let changed = |layout| {
        let (old, _) = laid_out(&plain_erofs(&before), layout);
        let (new, _) = laid_out(&plain_erofs(&after), layout);
        (pieces_not_in(&new, &old), new.len() / PIECE as usize)
    };
    let (moved, all) = changed(erofs_write::Layout::Packed);
    assert!(
        moved > all * 3 / 4,
        "{moved} of {all}: everything after it moves"
    );
    let (moved, all) = changed(erofs_write::Layout::Pieces { within: 0 });
    assert!(moved <= all / 2, "{moved} of {all}");
}

/// What pack-pieces.py makes of `disk`, with the pieces `first` before the others.
fn packed(disk: &[u8], first: &[usize]) -> (Vec<u8>, Vec<u8>) {
    const IN_EACH: usize = 4;
    let pieces: Vec<&[u8]> = disk.chunks(PIECE as usize).collect();
    let (mut published, mut order) = (vec![u32::MAX; pieces.len()], Vec::<usize>::new());
    for at in first.iter().copied().chain(0..pieces.len()) {
        if pieces[at].iter().all(|byte| *byte == 0) {
            continue;
        }
        let there = order.iter().position(|other| pieces[*other] == pieces[at]);
        published[at] = there.unwrap_or(order.len()) as u32;
        if there.is_none() {
            order.push(at);
        }
    }
    let level = ruzstd::encoding::CompressionLevel::Fastest;
    let (mut bundles, mut ends) = (Vec::new(), Vec::new());
    for group in order.chunks(IN_EACH) {
        let data: Vec<u8> = group.iter().flat_map(|at| pieces[*at].to_vec()).collect();
        let bundle = ruzstd::encoding::compress_to_vec(&data[..], level);
        ends.push(bundle.len() as u32);
        bundles.extend_from_slice(&bundle);
    }
    let mut index = b"dsabndl1".to_vec();
    index.extend_from_slice(&(disk.len() as u64).to_le_bytes());
    index.extend_from_slice(&(IN_EACH as u32).to_le_bytes());
    index.extend_from_slice(&(order.len() as u32).to_le_bytes());
    let is_first =
        |at: &&usize| first.contains(at) || first.iter().any(|it| pieces[*it] == pieces[**at]);
    let starts = order.iter().filter(is_first).count() as u32;
    // Nobody says here what other starts may need.
    index.extend_from_slice(&starts.to_le_bytes());
    index.extend_from_slice(&starts.to_le_bytes());
    for number in published.iter().chain(&ends) {
        index.extend_from_slice(&number.to_le_bytes());
    }
    let sums = dsx_files::pieces::Sums::of(&mut &disk[..]).unwrap();
    index.extend_from_slice(sums.bytes());
    (bundles, index)
}

/// The index in `bytes`, which is of the disk `disk`.
fn index_of(bytes: &[u8], disk: &[u8]) -> io::Result<bundles::Index> {
    let sums = dsx_files::pieces::Sums::of(&mut &disk[..]).unwrap();
    bundles::Index::read(&mut &bytes[..], &bundles::Published::of(&sums, 1))
}

/// The disk that `index` makes of `bundles`.
fn disk_from(dir: &Path, index: &bundles::Index, bundles: Vec<u8>) -> io::Result<Vec<u8>> {
    let path = dir.join("made.img");
    let _ = fs::remove_file(&path);
    let mut how = fs::OpenOptions::new();
    let file = how.read(true).write(true).create_new(true).open(&path)?;
    let made = dsx_files::folder::Sparse::of(file, index.length())?;
    index.write_disk(&bundles, &made)?;
    drop(made);
    fs::read(&path)
}

/// The disk of the image, in pieces.
fn disk_in_pieces() -> Vec<u8> {
    let mut dev = RawDisk::new(Cursor::new(system_disk())).unwrap();
    let plan = disk::plan_in_pieces(&mut dev, &keep()).unwrap();
    let mut disk = Vec::new();
    for index in 0..plan.units().len() {
        plan.write_unit(&mut dev, index, &mut disk, &|| false)
            .unwrap();
    }
    assert_eq!(disk.len() as u64, plan.disk_bytes);
    disk
}

#[test]
fn x_nfr11_the_disk_is_the_same_whatever_order_its_pieces_are_published_in() {
    let dir = scratch("bundles");
    let disk = disk_in_pieces();
    let count = disk.len() / PIECE as usize;
    let mut files = Vec::new();
    for first in [vec![], vec![count - 1, 16, 0], (0..count).rev().collect()] {
        let (bundles, index) = packed(&disk, &first);
        let read = index_of(&index, &disk).unwrap();
        assert!(disk_from(&dir, &read, bundles.clone()).unwrap() == disk);
        // What a start reads is at the beginning of the file.
        if let Some(piece) = first.first() {
            assert_eq!(read.bundle_of(*piece as u64), Some(0));
        }
        files.push(bundles);
    }
    assert!(files[0] != files[1], "the order of the file is another one");
    // Zeros are not published, and the same piece only once.
    let read = index_of(&packed(&disk, &[]).1, &disk).unwrap();
    let zeros = (0..count as u64).filter(|piece| read.bundle_of(*piece).is_none());
    assert!(zeros.count() > 0);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn x_nfr11_a_broken_bundle_or_index_makes_no_disk() {
    let dir = scratch("broken-bundles");
    let disk = disk_in_pieces();
    let (bundles, index) = packed(&disk, &[]);
    let read = index_of(&index, &disk).unwrap();
    let mut other = bundles.clone();
    let at = other.len() / 2;
    other[at] ^= 1;
    assert!(disk_from(&dir, &read, other).is_err());
    assert!(disk_from(&dir, &read, bundles[..bundles.len() - 1].to_vec()).is_err());
    // One of another disk, whose pieces are what it says, is not this image's.
    let mut other = disk.clone();
    other[0] ^= 1;
    let others = packed(&other, &[]).1;
    assert!(index_of(&others, &other).is_ok());
    assert!(index_of(&others, &disk).is_err());
    // One that has two pieces at each other's place brings neither.
    let mut swapped = index.clone();
    let place = |piece: usize| 32 + 4 * piece;
    let count = disk.len() / PIECE as usize;
    let known: Vec<usize> = (0..count)
        .filter(|piece| read.bundle_of(*piece as u64).is_some())
        .collect();
    let number = |piece: usize| &index[place(piece)..][..4];
    let unlike = (known.iter()).find(|piece| number(**piece) != number(known[0]));
    let (one, two) = (place(known[0]), place(*unlike.unwrap()));
    (0..4).for_each(|byte| swapped.swap(one + byte, two + byte));
    let swapped = index_of(&swapped, &disk).unwrap();
    assert!(disk_from(&dir, &swapped, bundles.clone()).is_err());
    // One of another form is refused, whoever made it.
    for change in [
        |index: &mut Vec<u8>| index[0] ^= 1,
        |index: &mut Vec<u8>| index[8] ^= 1,
        |index: &mut Vec<u8>| index[16] = 0,
        |index: &mut Vec<u8>| index[20] = 0,
        |index: &mut Vec<u8>| index.truncate(100),
        |index: &mut Vec<u8>| index.truncate(3),
    ] {
        let mut other = index.clone();
        change(&mut other);
        assert!(index_of(&other, &disk).is_err());
    }
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn x_nfr11_an_update_needs_only_the_pieces_the_older_disk_has_nowhere() {
    let disk = disk_in_pieces();
    let of = |disk: &[u8]| index_of(&packed(disk, &[]).1, disk).unwrap();
    let older = of(&disk);
    assert!(older.changed(&older).is_empty());
    // A piece changed, and all of them at another place.
    let mut newer = vec![0u8; PIECE as usize];
    newer.extend_from_slice(&disk);
    let changed = newer.len() - 1;
    newer[changed] ^= 1;
    let newer = of(&newer);
    assert_eq!(newer.changed(&older), [newer.sums().count() - 1]);
}

/// Hosts of 1.x make the disk from `system.vhdx` and compare it with the hash in `image.json`.
#[test]
fn x_nfr11_the_disk_that_hosts_make_today_stays_as_it_is() {
    let mut dev = RawDisk::new(Cursor::new(system_disk())).unwrap();
    let described = describe(&mut dev, &keep()).unwrap();
    assert_eq!((FORMAT, described.format), (1, 1));
    let plan = disk::plan(&mut dev, &keep()).unwrap();
    let mut disk = Vec::new();
    for index in 0..plan.units().len() {
        plan.write_unit(&mut dev, index, &mut disk, &|| false)
            .unwrap();
    }
    assert_eq!(hex(&Sha256::digest(&disk)), described.sha256);
    // Its files follow each other with nothing free between them.
    let image = plain_erofs(&lengths());
    let (_, places) = laid_out(&image, erofs_write::Layout::Packed);
    for pair in places.windows(2) {
        assert_eq!(pair[0].0 + pair[0].1.next_multiple_of(BLOCK), pair[1].0);
    }
}

/// What the signed `image.json` says of the disk is all that a host needs to know which index is of it.
#[test]
fn x_nfr11_the_image_says_which_pieces_are_its_own() {
    let disk = disk_in_pieces();
    let sums = dsx_files::pieces::Sums::of(&mut &disk[..]).unwrap();
    let said = bundles::Published::of(&sums, 4 << 20);
    assert_eq!((said.bytes, said.super_bytes), (disk.len() as u64, 4 << 20));
    let manifest = serde_json::json!({ bundles::KEY: &said });
    assert_eq!(bundles::Published::read(&manifest), Some(said.clone()));
    // An image of 1.x says nothing of it, and one of a later form nothing that this host knows.
    let none = serde_json::json!({ "direct_mapped": {} });
    assert_eq!(bundles::Published::read(&none), None);
    for (key, value) in [
        ("format", serde_json::json!(2)),
        ("pieces_sha256", serde_json::json!("ab")),
        ("pieces_sha256", serde_json::json!("g".repeat(64))),
        ("bytes", serde_json::json!(PIECE + 1)),
    ] {
        let mut other = manifest.clone();
        other[bundles::KEY][key] = value;
        assert_eq!(bundles::Published::read(&other), None, "{key}");
    }
}

/// What a start reads is found out on the disk that hosts make today, and published for the other.
#[test]
fn x_nfr11_what_a_start_reads_is_found_on_the_disk_that_comes_in_pieces() {
    let mut dev = RawDisk::new(Cursor::new(system_disk())).unwrap();
    let mut disk_of = |plan: &disk::DiskPlan| {
        let mut disk = Vec::new();
        for index in 0..plan.units().len() {
            plan.write_unit(&mut dev, index, &mut disk, &|| false)
                .unwrap();
        }
        disk
    };
    let mut source = RawDisk::new(Cursor::new(system_disk())).unwrap();
    let today = disk::plan(&mut source, &keep()).unwrap();
    let other = disk::plan_in_pieces(&mut source, &keep()).unwrap();
    let (old, new) = (disk_of(&today), disk_of(&other));
    let piece = PIECE as usize;
    for at in 0..old.len() / piece {
        let there = today.moved(&other, &[at as u64]);
        let all: Vec<&[u8]> = (there.iter())
            .flat_map(|at| new[*at as usize * piece..][..piece].chunks(BLOCK as usize))
            .collect();
        // What says how long the disk is differs between the two.
        let is_about_the_disk = at * piece < 2 * MIB + 64 * 1024 || (at + 1) * piece == old.len();
        for block in old[at * piece..][..piece].chunks(BLOCK as usize) {
            let is_there = all.contains(&block) || block.iter().all(|byte| *byte == 0);
            assert!(is_there || is_about_the_disk, "a block of the piece {at}");
        }
    }
    // In the order that they were read in, each once.
    let all = today.moved(&other, &[48, 32, 48]);
    let apart = [today.moved(&other, &[48]), today.moved(&other, &[32])].concat();
    assert_eq!(all, apart);
}

/// The same for files that are placed in another order.
#[test]
fn x_nfr11_each_block_of_a_file_is_found_where_the_other_layout_has_it() {
    let mut dev = RawDisk::new(Cursor::new(plain_erofs(&lengths()))).unwrap();
    let mut reader = Reader::new(&mut dev).unwrap();
    let mut laid = |layout| {
        let plan = erofs_write::plan(&mut reader, layout).unwrap();
        let mut copy = Vec::new();
        erofs_write::write(&mut reader, &plan, &mut copy, &|| false).unwrap();
        (plan, copy)
    };
    let (today, old) = laid(erofs_write::Layout::Packed);
    let (other, new) = laid(erofs_write::Layout::Pieces { within: 0 });
    for (at, block) in old.chunks(BLOCK as usize).enumerate().skip(2) {
        let there = today.moved(&other, at as u64 * BLOCK).unwrap() as usize;
        assert!(new[there..][..BLOCK as usize] == *block, "the block {at}");
    }
    assert_eq!(today.moved(&other, old.len() as u64), None);
}

/// A disk of four pieces that are not alike, and what is published of it.
fn small_disk() -> (Vec<u8>, Vec<u8>, Vec<u8>) {
    let disk: Vec<u8> = (0..4 * PIECE as usize)
        .map(|at| (at / 97 + at * (at / PIECE as usize + 3)) as u8)
        .collect();
    let (bundles, index) = packed(&disk, &[]);
    (disk, bundles, index)
}

/// The signed hash says which piece is where, how many there are and how long they and the disk are.
#[test]
fn x_nfr11_a_list_that_is_cut_moved_or_of_another_disk_is_refused() {
    let (disk, _, index) = small_disk();
    let sums = dsx_files::pieces::Sums::of(&mut &disk[..]).unwrap();
    let said = bundles::Published::of(&sums, 1);
    let read =
        |index: &[u8], said: &bundles::Published| bundles::Index::read(&mut &index[..], said);
    assert!(read(&index, &said).is_ok());
    // Two pieces at each other's place: the same sums, and the same length.
    let piece = PIECE as usize;
    let moved = [&disk[piece..2 * piece], &disk[..piece], &disk[2 * piece..]].concat();
    assert!(read(&packed(&moved, &[]).1, &said).is_err());
    // A list that ends early, also for one that says so itself.
    let shorter = packed(&disk[..3 * piece], &[]).1;
    assert!(read(&shorter, &said).is_err());
    let mut also = said.clone();
    also.bytes -= PIECE;
    assert!(read(&shorter, &also).is_err());
    assert!(read(&index, &also).is_err());
    // The hash of the list alone is not the signed one.
    let mut other = said.clone();
    other.pieces_sha256 = hex(&sums.sum());
    assert!(read(&index, &other).is_err());
}

/// Nothing vouches for the index but for its list. Whatever it says is refused or brings only right pieces.
#[test]
fn x_nfr11_an_index_from_a_stranger_neither_crashes_nor_takes_much_memory() {
    let (disk, bundles, index) = small_disk();
    let dir = scratch("stranger");
    // Each number of its head, its places and its lengths as the least, the most and what is just wrong.
    let numbers = 32 + 4 * 4 + 4;
    for at in (8..numbers).step_by(4) {
        for number in [0, 1, 3, 4, 5, 64, 1 << 20, u32::MAX - 1, u32::MAX] {
            let mut other = index.clone();
            put(&mut other, at, &number.to_le_bytes());
            let Ok(read) = index_of(&other, &disk) else {
                continue;
            };
            assert!(read.place(0).is_none_or(|place| place.end <= 5 * PIECE));
            if let Ok(made) = disk_from(&dir, &read, bundles.clone()) {
                assert!(made == disk, "{number} at {at}");
            }
        }
    }
    // One without an end is not read to it.
    struct Endless(u64);
    impl io::Read for Endless {
        fn read(&mut self, into: &mut [u8]) -> io::Result<usize> {
            self.0 += into.len() as u64;
            into.fill(1);
            Ok(into.len())
        }
    }
    let sums = dsx_files::pieces::Sums::of(&mut &disk[..]).unwrap();
    let said = bundles::Published::of(&sums, 1);
    let mut endless = Endless(0);
    assert!(bundles::Index::read(&mut endless, &said).is_err());
    assert!(
        endless.0 <= 2 * said.index_at_most() + 8192,
        "{}",
        endless.0
    );
    let longer = [&index[..], &[0]].concat();
    assert!(index_of(&longer, &disk).is_err());
    let _ = fs::remove_dir_all(&dir);
}

/// A bundle holds four pieces and no more, whatever it says itself.
#[test]
fn x_nfr11_a_bundle_that_is_more_than_its_pieces_is_refused() {
    let (disk, bundles, index) = small_disk();
    let read = index_of(&index, &disk).unwrap();
    assert!(read.unpack(0, &bundles).unwrap() == disk);
    let level = ruzstd::encoding::CompressionLevel::Fastest;
    let of = |bytes: &[u8]| ruzstd::encoding::compress_to_vec(bytes, level);
    // More than its pieces, a great deal more in few bytes, fewer, and none.
    let longer = [&disk[..], &[1]].concat();
    for bytes in [longer, vec![0; 64 << 20], disk[1..].to_vec(), Vec::new()] {
        assert!(read.unpack(0, &of(&bytes)).is_err(), "{}", bytes.len());
    }
    // Two frames, bytes that are none, and one that asks for half a gigabyte to be kept.
    let mut asks = bundles.clone();
    asks[5] = 19 << 3;
    for bytes in [[&bundles[..], &bundles[..]].concat(), vec![0; 100], asks] {
        assert!(read.unpack(0, &bytes).is_err());
    }
    for cut in 0..32 {
        assert!(read
            .unpack(0, &bundles[..bundles.len() * cut / 32])
            .is_err());
    }
}

/// In whatever order the pieces are published and asked for, each comes and is the disk's: a wrong list of what a
/// start reads only makes it wait longer.
#[test]
fn x_nfr11_every_piece_comes_whatever_the_order_says() {
    use dsx_files::pieces::{Pieces, Sums};
    let dir = scratch("any-order");
    let disk = disk_in_pieces();
    let count = disk.len() / PIECE as usize;
    let sums = Sums::of(&mut &disk[..]).unwrap();
    let orders = [vec![], vec![count - 1, 3], (0..count).rev().collect()];
    for (number, first) in orders.iter().enumerate() {
        let (bundles, index) = packed(&disk, first);
        let from = bundles::Disk::new(index_of(&index, &disk).unwrap(), Arc::new(bundles));
        let path = dir.join(number.to_string());
        let pieces = Pieces::make(&path, sums.clone()).unwrap();
        // One by itself as a program that waits for it, and the rest together.
        let mut wanted: Vec<u64> = (0..count as u64)
            .map(|at| (at * 7 + 5) % count as u64)
            .collect();
        wanted.extend(0..count as u64);
        let mut came = 0;
        for some in [&wanted[..1], &wanted[1..]] {
            pieces.bring(some, &from, &mut |piece, result| {
                result.unwrap_or_else(|why| panic!("the piece {piece}: {why}"));
                came += 1;
            });
        }
        assert_eq!(came, wanted.len());
        drop(pieces);
        assert!(fs::read(&path).unwrap() == disk);
    }
    // Any part of it, also across pieces and of zeros.
    let (bundles, index) = packed(&disk, &[]);
    let from = bundles::Disk::new(index_of(&index, &disk).unwrap(), Arc::new(bundles));
    use dsx_files::bytes::Bytes;
    for part in [0..10, 65_530..65_540, 3_000_000..3_300_001] {
        let got = from.take(part.start as u64, part.len()).unwrap();
        assert!(got == disk[part.clone()], "{part:?}");
    }
    assert!(from.take(disk.len() as u64 - 1, 2).is_err());
    let _ = fs::remove_dir_all(&dir);
}

/// What is not the disk's piece is told of, and nothing of it is in the disk.
#[test]
fn x_nfr11_a_wrong_piece_is_not_put_into_the_disk() {
    use dsx_files::pieces::Pieces;
    let dir = scratch("wrong-piece");
    let (disk, bundles, mut index) = small_disk();
    // The first piece is said to be where the second is.
    index.copy_within(36..40, 32);
    let from = bundles::Disk::new(index_of(&index, &disk).unwrap(), Arc::new(bundles));
    let sums = dsx_files::pieces::Sums::of(&mut &disk[..]).unwrap();
    let path = dir.join("disk");
    let pieces = Pieces::make(&path, sums).unwrap();
    let mut told = Vec::new();
    pieces.bring(&[0, 1], &from, &mut |piece, came| {
        told.push((piece, came.is_ok()))
    });
    told.sort();
    assert_eq!(told, [(0, false), (1, true)]);
    assert!(!pieces.has(0) && pieces.has(1));
    drop(pieces);
    let (piece, made) = (PIECE as usize, fs::read(&path).unwrap());
    assert!(made[..piece].iter().all(|byte| *byte == 0));
    assert!(made[piece..2 * piece] == disk[piece..2 * piece]);
    let _ = fs::remove_dir_all(&dir);
}

/// Where bundles are, as a server that ends the connection after some answers.
struct Server {
    bundles: Vec<u8>,
    asked: AtomicUsize,
    answers: AtomicUsize,
    /// Where each part ended that was asked for.
    ends: Mutex<Vec<u64>>,
}

impl dsx_files::bytes::Bytes for Server {
    fn read(&self, at: u64, into: &mut [u8]) -> io::Result<()> {
        // One question at a time is asked here.
        if self.answers.load(Ordering::SeqCst) == 0 {
            return Err(io::ErrorKind::NetworkUnreachable.into());
        }
        self.answers.fetch_sub(1, Ordering::SeqCst);
        self.asked.fetch_add(1, Ordering::SeqCst);
        self.ends.lock().unwrap().push(at + into.len() as u64);
        dsx_files::bytes::Bytes::read(&self.bundles, at, into)
    }
}

/// An image folder without a system disk, whose disk comes in pieces with those of `first` before the others.
fn image_in_pieces(dir: &Path, first: &[usize]) -> (Vec<u8>, Arc<Server>) {
    let disk = disk_in_pieces();
    let server = image_of_disk(dir, &disk, first);
    (disk, server)
}

fn image_of_disk(dir: &Path, disk: &[u8], first: &[usize]) -> Arc<Server> {
    let (bundles, index) = packed(disk, first);
    let sums = dsx_files::pieces::Sums::of(&mut &disk[..]).unwrap();
    let said = bundles::Published::of(&sums, 4 << 20);
    fs::create_dir_all(dir).unwrap();
    let manifest = serde_json::json!({ "version": "1", bundles::KEY: said });
    fs::write(dir.join("image.json"), manifest.to_string()).unwrap();
    fs::write(dir.join(coming::INDEX_FILE), index).unwrap();
    let from = coming::From {
        url: "https://dsa.invalid/system.pieces".into(),
        size: bundles.len() as u64,
    };
    let from = serde_json::to_string(&from).unwrap();
    fs::write(dir.join(coming::FROM_FILE), from).unwrap();
    Arc::new(Server {
        bundles,
        asked: AtomicUsize::new(0),
        answers: AtomicUsize::new(usize::MAX),
        ends: Mutex::default(),
    })
}

fn come(store: &Store, dir: &Path, server: &Arc<Server>) -> Result<coming::Coming, Failure> {
    come_as(store, "1", dir, server)
}

fn come_as(
    store: &Store,
    version: &str,
    dir: &Path,
    server: &Arc<Server>,
) -> Result<coming::Coming, Failure> {
    let server = Arc::clone(server);
    let remotes: coming::Remotes = Arc::new(move |_| Arc::clone(&server) as _);
    let nobody: dsx_files::folder::Reconnects = Box::new(|_| Ok(Box::new(())));
    store.come(version, dir, &remotes, nobody, &mut nothing, &|| false)
}

/// The pieces of the disk before its super partition, which begins at 2 MiB, that hold something.
fn hosts(disk: &[u8]) -> Vec<usize> {
    let pieces = disk.chunks(PIECE as usize).enumerate();
    let pieces = pieces.filter(|(_, piece)| piece.iter().any(|byte| *byte != 0));
    pieces.map(|(at, _)| at).filter(|at| *at < 32).collect()
}

#[test]
fn x_fr36_a_start_from_pieces_gets_what_it_reads_and_the_rest_comes_later() {
    // With what a start reads known, not known, and wrong.
    for (name, first) in [
        ("known", vec![48, 49]),
        ("none", vec![]),
        ("wrong", vec![5]),
    ] {
        let root = scratch(&format!("comes-{name}"));
        let dir = root.join("image");
        let (disk, server) = image_in_pieces(&dir, &first);
        let store = Store::new(root.join("copies"));
        assert!(!store.has_come("1", &dir));
        let coming = come(&store, &dir, &server).unwrap();
        assert!(store.has_come("1", &dir));
        assert_eq!(coming.ready.disk_bytes, disk.len() as u64);
        let is_there = |piece: usize| coming.by.pieces().has(piece as u64);
        for piece in hosts(&disk) {
            assert!(is_there(piece), "{name}: the host reads the piece {piece}");
        }
        assert_eq!(is_there(48), name == "known");
        // What reads the file has the disk's own bytes, and the rest comes as it is asked for.
        let file = fs::read(&coming.ready.path).unwrap();
        assert_eq!(file.len(), disk.len());
        assert!(file[..2 * MIB] == disk[..2 * MIB]);
        let all: Vec<u64> = (0..coming.by.pieces().count()).collect();
        coming.by.get_now(&all).unwrap();
        assert!(fs::read(&coming.ready.path).unwrap() == disk);
        // The next start asks nobody.
        drop(coming);
        let asked = server.asked.load(Ordering::SeqCst);
        server.answers.store(0, Ordering::SeqCst);
        come(&store, &dir, &server).unwrap();
        assert_eq!(server.asked.load(Ordering::SeqCst), asked);
        // The disk goes with its image.
        assert!(store.remove_gone_pieces(None).is_empty());
        fs::remove_dir_all(&dir).unwrap();
        assert_eq!(store.remove_gone_pieces(None).len(), 1);
        assert!(!store.has_come("1", &dir));
        let _ = fs::remove_dir_all(&root);
    }
}

#[test]
fn x_fr36_a_start_whose_connection_ends_goes_on_where_it_was() {
    let root = scratch("comes-cut");
    let dir = root.join("image");
    let (_, server) = image_in_pieces(&dir, &(32..60).collect::<Vec<_>>());
    let store = Store::new(root.join("copies"));
    server.answers.store(3, Ordering::SeqCst);
    let why = come(&store, &dir, &server).map(|_| ()).unwrap_err();
    assert!(matches!(why, Failure::Away(_)), "{why}");
    assert!(!store.has_come("1", &dir));
    let before = server.asked.load(Ordering::SeqCst);
    server.answers.store(usize::MAX, Ordering::SeqCst);
    come(&store, &dir, &server).unwrap();
    let went_on = server.asked.load(Ordering::SeqCst) - before;
    // All of it anew, on another computer.
    let other = Store::new(root.join("others"));
    let before = server.asked.load(Ordering::SeqCst);
    come(&other, &dir, &server).unwrap();
    let anew = server.asked.load(Ordering::SeqCst) - before;
    assert!(went_on < anew, "{went_on} of {anew}");
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn x_nfr11_a_disk_without_room_for_a_start_says_how_much_is_missing() {
    let root = scratch("comes-no-room");
    let dir = root.join("image");
    let (_, server) = image_in_pieces(&dir, &[48]);
    let store = Store::new(root.join("copies")).with_free_room(|_| Ok(PIECE - 1));
    let why = come(&store, &dir, &server).map(|_| ()).unwrap_err();
    assert!(
        matches!(&why, Failure::NoRoom(room) if room.bytes == 1),
        "{why}"
    );
    assert_eq!(server.asked.load(Ordering::SeqCst), 0);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn x_fr36_an_index_or_a_server_with_something_else_starts_nothing() {
    let root = scratch("comes-wrong");
    let dir = root.join("image");
    let (disk, mut server) = image_in_pieces(&dir, &[48]);
    let store = Store::new(root.join("copies"));
    let index = fs::read(dir.join(coming::INDEX_FILE)).unwrap();
    let mut others = disk.clone();
    others[0] ^= 1;
    fs::write(dir.join(coming::INDEX_FILE), packed(&others, &[]).1).unwrap();
    let why = come(&store, &dir, &server).map(|_| ()).unwrap_err();
    assert!(matches!(why, Failure::Mismatch(_)), "{why}");
    fs::write(dir.join(coming::INDEX_FILE), index).unwrap();
    // A server that has zeros where the bundles are.
    let own = Arc::get_mut(&mut server).unwrap();
    let zeros = vec![0; own.bundles.len()];
    let right = std::mem::replace(&mut own.bundles, zeros);
    assert!(come(&store, &dir, &server).is_err());
    assert!(!store.has_come("1", &dir));
    Arc::get_mut(&mut server).unwrap().bundles = right;
    come(&store, &dir, &server).unwrap();
    let _ = fs::remove_dir_all(&root);
}

/// The host reads the first partitions of the disk itself, before the kernel's process compares any piece.
#[test]
fn x_fr36_a_piece_that_changed_on_the_disk_comes_again_when_the_check_fails() {
    let root = scratch("comes-mend");
    let dir = root.join("image");
    let (disk, server) = image_in_pieces(&dir, &[]);
    let store = Store::new(root.join("copies"));
    let coming = come(&store, &dir, &server).unwrap();
    assert!(!coming.mend(), "nothing is wrong");
    drop(coming);
    let path = store.folder().join("pieces/1/system.img");
    let mut file = fs::OpenOptions::new().write(true).open(&path).unwrap();
    let at = *hosts(&disk).last().unwrap() as u64 * PIECE;
    file.seek(SeekFrom::Start(at)).unwrap();
    file.write_all(&[0xa5; 100]).unwrap();
    drop(file);
    let coming = come(&store, &dir, &server).unwrap();
    assert!(coming.mend());
    assert!(fs::read(&path).unwrap()[..2 * MIB] == disk[..2 * MIB]);
    let _ = fs::remove_dir_all(&root);
}

/// The disk of the next image: the same but for one piece, and with one more that has what another has.
fn next_disk(disk: &[u8]) -> Vec<u8> {
    let mut next = disk.to_vec();
    let piece = PIECE as usize;
    next[40 * piece..41 * piece].fill(0x5a);
    // One of zeros is there without anybody bringing it.
    assert!(disk[48 * piece..49 * piece].iter().any(|byte| *byte != 0));
    next.copy_within(48 * piece..49 * piece, 49 * piece);
    next
}

#[test]
fn x_fr36_a_new_image_gets_only_the_pieces_that_changed() {
    let root = scratch("comes-next");
    let (old, new) = (root.join("old"), root.join("new"));
    let (disk, server) = image_in_pieces(&old, &[]);
    let store = Store::new(root.join("copies"));
    let before = come(&store, &old, &server).unwrap();
    let all: Vec<u64> = (0..before.by.pieces().count()).collect();
    before.by.get_now(&all).unwrap();
    let next = next_disk(&disk);
    let its = image_of_disk(&new, &next, &[48, 49]);
    // Nobody can be asked, and a start of the new image reads nothing that changed.
    its.answers.store(0, Ordering::SeqCst);
    let after = come_as(&store, "2", &new, &its).unwrap();
    let there = after.by.pieces();
    assert!(there.has(48) && there.has(49) && !there.has(40));
    its.answers.store(usize::MAX, Ordering::SeqCst);
    after.by.get_now(&all).unwrap();
    assert_eq!(its.asked.load(Ordering::SeqCst), 1, "one piece changed");
    assert!(fs::read(&after.ready.path).unwrap() == next);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn x_fr36_a_wrong_piece_of_the_image_before_comes_from_the_server() {
    let root = scratch("comes-next-wrong");
    let (old, new) = (root.join("old"), root.join("new"));
    let (disk, server) = image_in_pieces(&old, &[48]);
    let store = Store::new(root.join("copies"));
    let path = come(&store, &old, &server).unwrap().ready.path;
    let mut file = fs::OpenOptions::new().write(true).open(&path).unwrap();
    file.seek(SeekFrom::Start(48 * PIECE)).unwrap();
    file.write_all(&[0xa5; 100]).unwrap();
    drop(file);
    let its = image_of_disk(&new, &disk, &[48]);
    let after = come_as(&store, "2", &new, &its).unwrap();
    assert_eq!(its.asked.load(Ordering::SeqCst), 1);
    assert!(after.by.pieces().check(48).unwrap());
    let _ = fs::remove_dir_all(&root);
}

/// What the user read of the image before is there without a connection after that image went, whether Android runs
/// from the new one or not, and takes no room twice.
#[test]
fn x_fr37_what_the_image_before_had_stays_when_it_goes() {
    for runs in [true, false] {
        let root = scratch(&format!("comes-moves-{runs}"));
        let (old, new) = (root.join("old"), root.join("new"));
        let (disk, server) = image_in_pieces(&old, &[]);
        let store = Store::new(root.join("copies"));
        let before = come(&store, &old, &server).unwrap();
        before.by.get_now(&[40, 48]).unwrap();
        drop(before);
        let next = next_disk(&disk);
        let its = image_of_disk(&new, &next, &[]);
        let after = come_as(&store, "2", &new, &its).unwrap();
        assert!(!after.by.pieces().has(49));
        let running = runs.then_some(after);
        its.answers.store(0, Ordering::SeqCst);
        fs::remove_dir_all(&old).unwrap();
        assert_eq!(store.remove_gone_pieces(Some(("2", &new))).len(), 1);
        assert!(!store.folder().join("pieces/1").exists());
        let after = running.unwrap_or_else(|| come_as(&store, "2", &new, &its).unwrap());
        // It has what was the piece 48 as its piece 49, and not what changed.
        let pieces = after.by.pieces();
        assert!(pieces.has(48) && pieces.has(49) && !pieces.has(40));
        assert!(pieces.check(48).unwrap() && pieces.check(49).unwrap());
        let _ = fs::remove_dir_all(&root);
    }
}

/// An image that was installed whole has all that the same image has in pieces.
#[test]
fn x_fr36_the_disk_in_pieces_can_be_made_of_the_whole_copy() {
    let mut dev = RawDisk::new(Cursor::new(system_disk())).unwrap();
    let plan = disk::plan(&mut dev, &keep()).unwrap();
    let mut whole = Vec::new();
    for index in 0..plan.units().len() {
        plan.write_unit(&mut dev, index, &mut whole, &|| false)
            .unwrap();
    }
    let mut dev = RawDisk::new(Cursor::new(whole)).unwrap();
    let plan = disk::plan_in_pieces(&mut dev, &keep()).unwrap();
    let mut again = Vec::new();
    for index in 0..plan.units().len() {
        plan.write_unit(&mut dev, index, &mut again, &|| false)
            .unwrap();
    }
    assert!(again == disk_in_pieces());
}

/// An installer for a computer without a connection has the bundles, and one may have only the first of them.
#[test]
fn x_fr37_an_image_with_its_bundles_starts_and_runs_without_a_connection() {
    let root = scratch("comes-beside");
    let dir = root.join("image");
    let (disk, server) = image_in_pieces(&dir, &[48]);
    server.answers.store(0, Ordering::SeqCst);
    fs::write(dir.join(coming::BUNDLES_FILE), &server.bundles).unwrap();
    let store = Store::new(root.join("copies"));
    let coming = come(&store, &dir, &server).unwrap();
    let all: Vec<u64> = (0..coming.by.pieces().count()).collect();
    coming.by.get_now(&all).unwrap();
    assert!(fs::read(&coming.ready.path).unwrap() == disk);
    drop(coming);
    // Half of them: the others are asked for.
    server.answers.store(usize::MAX, Ordering::SeqCst);
    let half = &server.bundles[..server.bundles.len() / 2];
    fs::write(dir.join(coming::BUNDLES_FILE), half).unwrap();
    let other = Store::new(root.join("others"));
    let coming = come(&other, &dir, &server).unwrap();
    coming.by.get_now(&all).unwrap();
    assert!(fs::read(&coming.ready.path).unwrap() == disk);
    // Only of what the file does not have: a bundle that it has the beginning of is one of those.
    let ends = server.ends.lock().unwrap();
    assert!(!ends.is_empty() && ends.iter().all(|end| *end > half.len() as u64));
    let _ = fs::remove_dir_all(&root);
}

/// The disk maker of a store of its own, which asks `server`, with what says that the connection is another.
fn maker(root: &Path, server: &Arc<Server>) -> (Arc<DirectMappedImages>, Tells) {
    let server = Arc::clone(server);
    let tells = Tells::default();
    let its = Arc::clone(&tells);
    let images = DirectMappedImages::start_asking(
        Store::new(root.join("copies")),
        Box::new(|| None),
        Box::new(|| Ok(())),
        Arc::new(|_: &str| {}),
        Arc::new(move |_| Arc::clone(&server) as _),
        Box::new(move |_| {
            let its = Arc::clone(&its);
            Box::new(move |tell| {
                // The host says at once how it is now.
                tell(false);
                its.lock().unwrap().push(tell);
                Ok(Box::new(()))
            })
        }),
    );
    (images, tells)
}

type Tells = Arc<Mutex<Vec<Box<dyn Fn(bool) + Send + Sync>>>>;

/// Waits until the notices of `news` have made `is_so` true.
fn heard(news: &std::sync::mpsc::Receiver<()>, is_so: impl Fn() -> bool) {
    while !is_so() {
        news.recv_timeout(Duration::from_secs(60))
            .expect("nothing was said");
    }
}

#[test]
fn x_fr37_a_first_start_waits_for_a_connection_and_goes_on_by_itself() {
    let root = scratch("comes-waits");
    let dir = root.join("image");
    let (_, server) = image_in_pieces(&dir, &[48]);
    server.answers.store(0, Ordering::SeqCst);
    let (images, tells) = maker(&root, &server);
    let get = || {
        let (tell, news) = std::sync::mpsc::channel();
        let changed = crate::session::PrerequisiteChange::new(move || {
            let _ = tell.send(());
        });
        (images.get_ready("1", &dir, "somebody", changed), news)
    };
    let (fetch, news) = get();
    let fetch = fetch.expect("nothing of it is there");
    let is_away = || fetch.now().is_some_and(|now| now.away.is_some());
    heard(&news, is_away);
    let away = || fetch.now().and_then(|now| now.away);
    assert_eq!(away(), Some(getting::Away::Connection));
    while tells.lock().unwrap().is_empty() {
        std::thread::yield_now();
    }
    // There is a connection, and the server does not answer: that is for the user to try again.
    tells.lock().unwrap()[0](true);
    heard(&news, || away() == Some(getting::Away::Server));
    // The host says that there is another one.
    server.answers.store(usize::MAX, Ordering::SeqCst);
    tells.lock().unwrap()[0](true);
    heard(&news, || fetch.now().is_none());
    assert!(get().0.is_none(), "all is there");
    images.stop();
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn x_fr37_a_first_start_that_the_user_stops_asks_for_nothing_more() {
    let root = scratch("comes-given-up");
    let dir = root.join("image");
    let (_, server) = image_in_pieces(&dir, &[48]);
    server.answers.store(0, Ordering::SeqCst);
    let (images, tells) = maker(&root, &server);
    let (tell, news) = std::sync::mpsc::channel();
    let changed = crate::session::PrerequisiteChange::new(move || {
        let _ = tell.send(());
    });
    let fetch = images.get_ready("1", &dir, "somebody", changed).unwrap();
    heard(&news, || fetch.now().is_some_and(|now| now.away.is_some()));
    while news.try_recv().is_ok() {}
    drop(fetch);
    // Its thread says so as it ends.
    news.recv_timeout(Duration::from_secs(60)).unwrap();
    server.answers.store(usize::MAX, Ordering::SeqCst);
    for tell in tells.lock().unwrap().iter() {
        tell(true);
    }
    assert_eq!(server.asked.load(Ordering::SeqCst), 0);
    images.stop();
    let _ = fs::remove_dir_all(&root);
}

/// Which file a piece is of is told by where the plan has each.
#[test]
fn x_nfr11_the_plan_says_where_each_file_is_on_the_disk() {
    let mut dev = RawDisk::new(Cursor::new(system_disk())).unwrap();
    let plan = disk::plan_in_pieces(&mut dev, &keep()).unwrap();
    let disk = disk_in_pieces();
    let files = plan.files();
    let find = |path: &str| {
        let found = files.iter().find(|file| file.path == path);
        found.unwrap_or_else(|| panic!("{path} is not in {files:?}"))
    };
    let of = |path: &str| {
        let file = find(path);
        disk[file.start as usize..][..file.size as usize].to_vec()
    };
    let f3: Vec<u8> = (0..5000u32).map(|i| (i * 7 % 251) as u8).collect();
    assert_eq!(of("system_a/f3"), f3);
    assert_eq!(of("system_a/f2"), repeat(PATTERN_C, 3000));
    find("system_a/d/f4");
    // A start that read one of them may need all of it, and the file systems themselves.
    let read = BTreeSet::from([find("system_a/f3").start / PIECE]);
    let parts = reserve::parts(&plan, &mut Cursor::new(&disk));
    let needed = reserve::reserve(&parts, &read);
    assert!(find("system_a/f3")
        .pieces()
        .all(|piece| needed.contains(&piece)));
    let own = plan.own();
    assert!(own.iter().any(|file| file.path == "system_a/d"));
    assert!(own
        .iter()
        .flat_map(|file| file.pieces())
        .all(|piece| needed.contains(&piece)));
    // Nothing in it is an app's.
    let list = files::features(&plan, &mut Cursor::new(&disk)).unwrap();
    let list = dsx_files::features::Features::open(list).unwrap();
    assert_eq!(list.count(), 0);
}

/// Two starts do not read the same, so what a start may need comes after the first of them, and only then is it said
/// that Android starts without a connection.
#[test]
fn x_fr37_what_another_start_may_need_comes_while_android_runs() {
    let root = scratch("comes-needed");
    let dir = root.join("image");
    let (disk, server) = image_in_pieces(&dir, &[48]);
    // The index says that a start may need every piece that is published.
    let path = dir.join(coming::INDEX_FILE);
    let mut index = fs::read(&path).unwrap();
    index.copy_within(20..24, 28);
    fs::write(&path, index).unwrap();
    let (images, _) = maker(&root, &server);
    let missing = || images.store.missing("1", &dir).unwrap().len();
    assert!(missing() > 0);
    let coming = images.come("1", &dir, "somebody").unwrap();
    let began = std::time::Instant::now();
    while missing() > 0 {
        assert!(
            began.elapsed() < Duration::from_secs(60),
            "it does not come"
        );
        std::thread::yield_now();
    }
    assert!(fs::read(&coming.ready.path).unwrap() == disk);
    assert!(coming
        .needed
        .iter()
        .all(|piece| coming.by.pieces().kept().has(*piece)));
    // It is told once the last of them was written down.
    while images.left_of("1", &dir).is_some() {
        assert!(began.elapsed() < Duration::from_secs(60), "nobody says it");
        std::thread::yield_now();
    }
    images.stop();
    let _ = fs::remove_dir_all(&root);
}

/// The first start of an image has Android run with what a start reads, and tells of the rest until it is there. One
/// that was up already waits for nothing and asks nobody.
#[test]
fn x_fr37_a_first_start_waits_for_the_rest_and_a_later_one_for_nothing() {
    let root = scratch("comes-rest");
    let dir = root.join("image");
    let (_, server) = image_in_pieces(&dir, &[48]);
    // The index says that a start may need every piece that is published.
    let path = dir.join(coming::INDEX_FILE);
    let mut index = fs::read(&path).unwrap();
    index.copy_within(20..24, 28);
    fs::write(&path, index).unwrap();
    let (images, tells) = maker(&root, &server);
    let get = || {
        let (tell, news) = std::sync::mpsc::channel();
        let changed = crate::session::PrerequisiteChange::new(move || {
            let _ = tell.send(());
        });
        (images.get_ready("1", &dir, "somebody", changed), news)
    };
    let (fetch, news) = get();
    let fetch = fetch.unwrap();
    heard(&news, || fetch.may_begin());
    // What is left is told as it goes over the connection, and not as it is on the disk.
    let left = fetch.now().and_then(|now| now.left).unwrap();
    assert!(left < server.bundles.len() as u64, "{left}");
    assert_eq!(left, images.to_get("1", &dir).1);
    assert!(left < images.store.needed_left("1", &dir));
    assert!(images.store.needed_left("1", &dir) > 0);
    // Nobody can be asked for the rest at first, and the user has it asked for again.
    server.answers.store(0, Ordering::SeqCst);
    let coming = images.come("1", &dir, "somebody").unwrap();
    let away = || fetch.now().and_then(|now| now.away);
    heard(&news, || away().is_some());
    server.answers.store(usize::MAX, Ordering::SeqCst);
    let began = std::time::Instant::now();
    while fetch.now().is_some() {
        // What fails meanwhile hears of the connection the next time.
        for tell in tells.lock().unwrap().iter() {
            tell(true);
        }
        fetch.again();
        assert!(began.elapsed() < Duration::from_secs(60), "it stays away");
        std::thread::yield_now();
    }
    assert_eq!(images.store.needed_left("1", &dir), 0);
    drop(coming);
    assert!(get().0.is_none(), "all is there");

    // It was up, which counts whatever the index says now.
    let disk = images.store.folder().join("pieces/1/system.img.started");
    fs::write(disk, []).unwrap();
    fs::remove_file(&path).unwrap();
    let asked = server.asked.load(Ordering::SeqCst);
    assert!(get().0.is_none());
    assert_eq!(server.asked.load(Ordering::SeqCst), asked);
    images.stop();
    let _ = fs::remove_dir_all(&root);
}

/// On a full disk the apps go that were not used for longest, and what a start needs stays: what the image says of it,
/// and what a start on this computer read besides.
#[test]
fn x_nfr11_on_a_full_disk_the_longest_unused_apps_go_and_android_still_starts() {
    use dsx_files::feature_store::write_uses;
    let root = scratch("room");
    let dir = root.join("image");
    let mut disk = disk_in_pieces();
    let [needed, nobodys, started, old, new] = [40, 41, 42, 43, 44u64];
    for piece in needed..=new {
        let start = (piece * PIECE) as usize;
        disk[start..start + PIECE as usize].fill(piece as u8);
    }
    let server = image_of_disk(&dir, &disk, &[needed as usize]);
    let app = |name, piece: u64| (name, piece..piece + 1);
    let list = [app("started", started), app("old", old), app("new", new)];
    list_apps(&dir, &disk, &list);

    let (images, _) = maker(&root, &server);
    let get = || {
        let coming = images.come("1", &dir, "somebody").unwrap();
        let all: Vec<u64> = (0..coming.by.pieces().count()).collect();
        coming.by.get_now(&all).unwrap();
        coming
    };
    let coming = get();
    let mut read = dsx_files::pieces::Here::none(coming.by.pieces().count());
    read.set(started, true);
    let note = coming.ready.path.with_extension("img.started");
    fs::write(note, read.bytes()).unwrap();
    let apps = (images.store).apps("1", &dir, &images.remotes, Box::new(|| {}));
    for (app, day) in [(0, 1), (1, 2), (2, 3)] {
        write_uses(&apps, &[app].into(), |one| one.on(day)).unwrap();
    }
    let there = |coming: &coming::Coming| {
        let here = coming.by.pieces().here();
        [needed, nobodys, started, old, new].map(|piece| here.has(piece))
    };
    let looks = || images.looked.lock().unwrap()["1"].looks.clone();
    assert!(looks().make_room(1));
    let now = there(&coming);
    assert!(!now[3] && now[4] && now[2] && now[0], "{now:?}");
    looks().make_room(u64::MAX);
    assert_eq!(there(&coming), [true, false, true, false, false]);
    assert!(!looks().make_room(1), "nothing is left to go");
    assert!(images.store.has_come("1", &dir));

    // Nobody else makes room of a disk that a start has. Once none has it, whoever needs room does.
    assert_eq!(images.store.make_room(&images.remotes, 1), 0);
    drop(coming);
    drop(get());
    let began = std::time::Instant::now();
    while images.store.make_room(&images.remotes, u64::MAX) == 0 {
        // What brought the pieces may still end.
        assert!(began.elapsed() < Duration::from_secs(60), "no room is made");
        std::thread::yield_now();
    }
    let coming = images.come("1", &dir, "somebody").unwrap();
    assert_eq!(there(&coming), [true, false, true, false, false]);
    drop(coming);
    images.stop();
    let _ = fs::remove_dir_all(&root);
}

/// What nobody used for long goes once the host's maintenance asks for it, whether Android has the disk or not, and
/// the day on which the next goes is known for that.
#[test]
fn x_fr38_what_nobody_used_for_long_goes_when_the_hosts_maintenance_comes() {
    use dsx_files::feature_store::{today, write_uses, Home};
    use dsx_files::pieces::Pieces;
    let root = scratch("apps-tidy");
    let dir = root.join("image");
    let mut disk = disk_in_pieces();
    let piece = PIECE as usize;
    for at in 44..47 {
        disk[at * piece..(at + 1) * piece].fill(at as u8);
    }
    let server = image_of_disk(&dir, &disk, &[48]);
    list_apps(
        &dir,
        &disk,
        &[("old", 44..45), ("older", 45..46), ("new", 46..47)],
    );
    let (images, _) = maker(&root, &server);
    assert_eq!(images.upkeep.next_day(), None, "nothing is here");
    let apps = || (images.store).apps("1", &dir, &images.remotes, Box::new(|| {}));
    let used = |app: u32, day| write_uses(&apps(), &[app].into(), |one| one.on(day)).unwrap();
    let coming = images.come("1", &dir, "somebody").unwrap();
    coming.by.get_now(&[44, 45, 46]).unwrap();
    let there = |coming: &coming::Coming| {
        let here = coming.by.pieces().here();
        [44, 45, 46].map(|piece| here.has(piece))
    };
    used(0, today());
    used(1, 1);
    used(2, today());
    assert!(images.upkeep.next_day().is_some_and(|day| day <= today()));
    images.tidy().unwrap();
    assert_eq!(there(&coming), [true, false, true]);
    assert!(images.upkeep.next_day().is_some_and(|day| day > today()));

    // Android has it no more, or for a moment still, as what brought the pieces ends. It goes either way. What is noted
    // of an app is never set back to an earlier day, so the note is a new one.
    fs::remove_file(apps().uses_path()).unwrap();
    used(0, 1);
    used(2, today());
    drop(coming);
    images.tidy().unwrap();
    let is_here = |piece| {
        let path = images.store.folder().join("pieces/1/system.img");
        let (here, _) = Pieces::look(&path, disk.len() as u64).unwrap();
        here.has(piece)
    };
    assert!(!is_here(44) && is_here(46));
    images.stop();
    let _ = fs::remove_dir_all(&root);
}

/// All of the default apps comes without anybody opening them. What the user chose, used and removed of an image holds
/// for the one after it, by the names of the apps, wherever their pieces are now.
#[test]
fn x_fr38_the_users_apps_are_the_same_after_an_update() {
    use dsx_files::feature_book::{Use, NAMED};
    use dsx_files::feature_store::{write_uses, Change, Store as Apps};
    let root = scratch("apps-next");
    let (old, new) = (root.join("old"), root.join("new"));
    let piece = PIECE as usize;
    let mut disk = disk_in_pieces();
    for at in 40..48 {
        disk[at * piece..(at + 1) * piece].fill(at as u8);
    }
    let mut next = disk.clone();
    // Of one app a piece is another, and one app is somewhere else. Between them is what no app has.
    next[42 * piece..43 * piece].fill(0xc2);
    next.copy_within(44 * piece..46 * piece, 50 * piece);
    let (clock, calculator) = ("com.android.deskclock", "com.android.calculator2");
    let image = |dir: &Path, disk: &[u8], apps: &[(&str, std::ops::Range<u64>)]| {
        let server = image_of_disk(dir, disk, &[48]);
        list_apps(dir, disk, apps);
        server
    };
    let before = [
        (clock, 40..41),
        (calculator, 41..42),
        ("changed", 42..44),
        ("same", 44..46),
    ];
    let its = image(&old, &disk, &before);
    let (images, _) = maker(&root, &its);
    let coming = images.come("1", &old, "somebody").unwrap();
    let wait_for = |coming: &coming::Coming, these: &[u64]| {
        let began = std::time::Instant::now();
        while !these.iter().all(|piece| coming.by.pieces().has(*piece)) {
            assert!(began.elapsed() < Duration::from_secs(60), "{these:?}");
            std::thread::yield_now();
        }
    };
    wait_for(&coming, &[40, 41]);
    assert!(!coming.by.pieces().has(42), "nobody asked for it");
    let home = |version: &str, dir: &Path| {
        (images.store).apps(version, dir, &images.remotes, Box::new(|| {}))
    };
    // How much one takes that is not here is said before it opens. One that is no app takes nothing.
    let absent = |package| home("1", &old).absent(package).unwrap();
    assert!(absent("same").is_some_and(|bytes| bytes > 0 && bytes < 2 * PIECE));
    assert_eq!((absent(clock), absent("no.app")), (None, None));
    coming.by.get_now(&[42, 44]).unwrap();
    assert_eq!(absent("same"), None);
    let apps = home("1", &old);
    let removes = Change {
        remove: vec![calculator.into()],
        ..Change::default()
    };
    let store = Apps::brought(&apps, Arc::clone(&coming.by));
    store.change(&removes).unwrap();
    assert!(!coming.by.pieces().has(41));
    assert!(apps.comes(coming.by.pieces()).is_empty(), "it comes back");
    write_uses(&apps, &[2].into(), |one| one.on(7)).unwrap();
    write_uses(&apps, &[3].into(), |one| one.on(8)).unwrap();
    fs::write(coming.ready.path.with_extension("img.started"), []).unwrap();
    drop((store, coming));

    let after = [
        ("another", 39..40),
        (calculator, 40..41),
        (clock, 41..42),
        ("changed", 42..44),
        ("same", 50..52),
    ];
    let its = image(&new, &next, &after);
    let (images, _) = maker(&root, &its);
    let coming = images.come("2", &new, "somebody").unwrap();
    // The clock whole, all of the one that changed, and of the other what was here of it.
    wait_for(&coming, &[41, 42, 43, 50]);
    let pieces = coming.by.pieces();
    assert!(!pieces.has(40) && !pieces.has(51));
    assert!(pieces.kept().has(41) && !pieces.kept().has(42));
    let uses = fs::read(coming.ready.path.with_extension("img.uses")).unwrap();
    let uses = Use::read(&uses, after.len());
    let known: Vec<(u32, u32)> = uses.iter().map(|one| (one.last, one.roots)).collect();
    assert_eq!(known, [(0, 0), (0, 0), (0, NAMED), (7, 0), (8, 0)]);
    drop(coming);
    images.stop();
    let _ = fs::remove_dir_all(&root);
}

/// Writes the list of the apps `apps` of `disk`, each with its pieces, into the image's folder `dir`.
fn list_apps(dir: &Path, disk: &[u8], apps: &[(&str, std::ops::Range<u64>)]) {
    use dsx_files::features::{self, Feature, Places};
    let app = |(name, pieces): &(&str, std::ops::Range<u64>)| Feature {
        name: (*name).into(),
        pieces: pieces.clone(),
        needs: Vec::new(),
        apps: vec![(*name).into()],
    };
    let list: Vec<Feature> = apps.iter().map(app).collect();
    let places = Places {
        blocks: Vec::new(),
        end: disk.len() as u64,
    };
    let list = features::bytes(&list, &places).unwrap();
    fs::write(dir.join(files::FEATURES_FILE), list).unwrap();
}

/// Without a list of what a start may need nobody promises that it does without a connection.
#[test]
fn x_fr37_an_image_that_does_not_say_what_a_start_needs_promises_nothing() {
    let root = scratch("comes-unknown");
    let dir = root.join("image");
    let (_, server) = image_in_pieces(&dir, &[]);
    let (images, _) = maker(&root, &server);
    let coming = images.come("1", &dir, "somebody").unwrap();
    assert!(images.left_of("1", &dir).is_some());
    let asked = server.asked.load(Ordering::SeqCst);
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(
        server.asked.load(Ordering::SeqCst),
        asked,
        "all of it comes"
    );
    drop(coming);
    images.stop();
    let _ = fs::remove_dir_all(&root);
}
