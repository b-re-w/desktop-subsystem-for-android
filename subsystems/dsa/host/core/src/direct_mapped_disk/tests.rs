//! The direct-mapped system disk made from a small system disk built here the way Android's
//! build lays one out: a GPT with a boot partition and the super partition, liblp metadata,
//! an erofs `system_a` with LZ4 clusters (full and compact indexes), inline data, a symbolic
//! link, a folder and extended attributes, an `odm_a` kept as it is, and an empty `system_b`.

use std::collections::BTreeMap;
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
    let plan = erofs_write::plan(&mut reader).unwrap();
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
    let (source, expected) = image(&dir);
    fs::rename(&source, dir.join("system.img")).unwrap();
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
    let plan = erofs_write::plan(&mut reader).unwrap();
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
