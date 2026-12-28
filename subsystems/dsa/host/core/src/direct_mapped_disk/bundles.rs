//! The system's disk as it is published to come in pieces: one file of bundles, and an index of it.
//!
//! The disk is cut in pieces of 64 KiB (`dsx/files/pieces.rs`). Each piece that is anywhere on it is
//! published once, some of them compressed together as a bundle. The order of the bundles is not the
//! disk's: what a start of Android reads comes first, so it is one stretch of the file to download. The
//! index says which bundle holds each piece of the disk, and what each piece is, so an update finds what
//! it has already by the pieces' sums, wherever they were ([`Index::changed`]).
//!
//! `guest/image/pack-pieces.py` writes both. The index is small and is read whole. What vouches for the disk is
//! the image's signed `image.json` ([`Published`]): it has one hash of how the disk is laid out, how long it and a
//! piece are, how many pieces it has, and which SHA-256 each of them has. That is known as the image is made, while
//! the order of the bundles is known only once the image was started. So nothing vouches for the rest of the index,
//! nor for the bundles, and they are read as what a stranger sent: they may be refused, take no more memory than an
//! honest one, and bring no piece that is not the disk's, since each is compared with its sum before it is put into
//! the disk. All its numbers are little-endian:
//!
//! ```text
//! 8 bytes    "dsabndl1"
//! u64        the disk's length: a whole number of pieces
//! u32        how many pieces a bundle holds; the last one may hold fewer
//! u32        how many pieces are published
//! u32        how many of those a start reads, which are the first; none when that is not known
//! u32        how many some start may need, which are those and the next; as many when that is not known
//! u32 ..     for each piece of the disk, which of the published ones it is; all ones for one of zeros,
//!            which is not published
//! u32 ..     for each bundle, how long it is in the file; the bundles follow each other
//! ..         the list of the SHA-256 of each piece of the disk (`dsx_files::pieces::Sums`)
//! ```
//!
//! No image is published so yet: the Image test makes both files and compares the disk made from them.

use std::collections::{BTreeSet, HashMap};
use std::io::{self, Read};
use std::ops::Range;
use std::sync::Arc;

use dsx_files::bytes::{length_of, Bytes, Taker};
use dsx_files::folder::Sparse;
use dsx_files::pieces::{self, place, Sum, Sums, PIECE};
use ruzstd::decoding::{BlockDecodingStrategy, FrameDecoder};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

const MAGIC: &[u8; 8] = b"dsabndl1";
const HEAD: usize = 32;
/// A piece that holds zeros only.
const ZEROS: u32 = u32::MAX;
/// The most pieces a bundle may hold, so that a broken index asks for no more memory than that.
const MOST: u32 = 4;
/// The most that a bundle may ask to be kept of it as it is unpacked.
const LONGEST_WINDOW: u64 = 1 << 20;
/// What `image.json` has it under.
pub const KEY: &str = "pieces";
/// How the disk is laid out and the files are made.
const FORMAT: u32 = 1;

/// What `image.json` says of the disk that comes in pieces.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Published {
    pub format: u32,
    /// How long the disk and its super partition are.
    pub bytes: u64,
    pub super_bytes: u64,
    /// The SHA-256 of [`FORMAT`], how long a piece and the disk are and how many pieces it has, and then the
    /// SHA-256 of each piece in the disk's order, in hexadecimal.
    pub pieces_sha256: String,
}

impl Published {
    /// Of the disk whose pieces are `sums`.
    pub fn of(sums: &Sums, super_bytes: u64) -> Self {
        Self {
            format: FORMAT,
            bytes: sums.length(),
            super_bytes,
            pieces_sha256: super::hex(&hash_of(sums)),
        }
    }

    /// What `manifest`, an `image.json`, says. `None` when it has none that this host knows.
    pub fn read(manifest: &serde_json::Value) -> Option<Self> {
        let said: Self = serde_json::from_value(manifest.get(KEY)?.clone()).ok()?;
        (said.format == FORMAT && said.known().is_some() && said.bytes % PIECE == 0).then_some(said)
    }

    /// How long the index of its disk is at the most.
    pub fn index_at_most(&self) -> u64 {
        // Which published piece each is, how long as many bundles are, and the list with its beginning.
        HEAD as u64 + pieces::count(self.bytes).saturating_mul(4 + 4 + 32) + 16
    }

    fn known(&self) -> Option<Sum> {
        let text = self.pieces_sha256.as_bytes();
        let digit = |one: u8| char::from(one).to_digit(16);
        let mut known = Sum::default();
        if text.len() != 2 * known.len() {
            return None;
        }
        for (byte, two) in known.iter_mut().zip(text.chunks_exact(2)) {
            *byte = (digit(two[0])? << 4 | digit(two[1])?) as u8;
        }
        Some(known)
    }
}

fn wrong(why: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, why.into())
}

/// The `length` bytes that `bytes` hold, one frame of zstd. Nothing is made of a frame that holds more or fewer, or
/// that asks for more memory than a bundle needs.
fn unpack(bytes: &[u8], length: usize) -> Result<Vec<u8>, String> {
    // The mark of a frame, a byte of what its head has, and one that says how much of it is to be kept.
    let window = match bytes {
        [0x28, 0xb5, 0x2f, 0xfd, about, window, ..] if about & 0x20 == 0 => {
            let whole = 1u64 << (10 + (window >> 3));
            whole + whole / 8 * u64::from(window & 7)
        }
        _ => return Err("it is not of the kind that is published".into()),
    };
    if window > LONGEST_WINDOW {
        return Err(format!("it asks for {window} bytes of memory"));
    }
    let mut whole = vec![0; length];
    let (mut left, mut done) = (bytes, 0);
    let mut decoder = FrameDecoder::new();
    decoder.init(&mut left).map_err(|why| why.to_string())?;
    while !decoder.is_finished() {
        let some = BlockDecodingStrategy::UptoBytes(PIECE as usize);
        (decoder.decode_blocks(&mut left, some)).map_err(|why| why.to_string())?;
        done += (decoder.read(&mut whole[done..])).map_err(|why| why.to_string())?;
        if decoder.can_collect() > 0 {
            return Err(format!("it holds more than {length} bytes"));
        }
    }
    match done == length && left.is_empty() {
        true => Ok(whole),
        false => Err(format!(
            "it holds {done} bytes and {} are left of it",
            left.len()
        )),
    }
}

/// What the signed manifest has one hash of: everything that says what the disk is.
fn hash_of(sums: &Sums) -> Sum {
    let mut hash = Sha256::new();
    hash.update(MAGIC);
    hash.update(FORMAT.to_le_bytes());
    for number in [PIECE, sums.length(), sums.count()] {
        hash.update(number.to_le_bytes());
    }
    sums.each().for_each(|sum| hash.update(sum));
    hash.finalize().into()
}

/// Which bundle holds each piece of the disk, and what each piece is.
#[derive(Debug)]
pub struct Index {
    /// Which published piece each piece of the disk is.
    published: Vec<u32>,
    /// How many are published, and how many of them a bundle holds.
    count: u32,
    in_each: u32,
    /// How many of the first of those a start reads.
    first: u32,
    /// How many of the first of those some start may need.
    needed: u32,
    /// Where each bundle is in the file.
    places: Vec<Range<u64>>,
    sums: Sums,
}

impl Index {
    /// The index in `from`, whose pieces are those of the disk that the image says, or none. No more is read than
    /// such an index has.
    pub fn read(from: &mut dyn Read, of: &Published) -> io::Result<Self> {
        let most = of.index_at_most();
        let mut bytes = Vec::new();
        from.take(most + 1).read_to_end(&mut bytes)?;
        let index = match bytes.len() as u64 > most {
            true => None,
            false => Self::parse(&bytes, of.bytes),
        };
        let index = index.ok_or_else(|| wrong("the index is of a form that is not known here"))?;
        if Some(hash_of(&index.sums)) != of.known() {
            return Err(wrong("the index is not of this image's disk"));
        }
        Ok(index)
    }

    /// The index in `bytes` of a disk that is `of` bytes long.
    fn parse(bytes: &[u8], of: u64) -> Option<Self> {
        let (head, rest) = bytes.split_at_checked(HEAD)?;
        let length = u64::from_le_bytes(head.strip_prefix(MAGIC)?.first_chunk().copied()?);
        let number = |at: usize| Some(u32::from_le_bytes(*head.get(at..)?.first_chunk()?));
        let (in_each, count) = (number(16)?, number(20)?);
        let (first, needed) = (number(24)?, number(28)?);
        if !(1..=MOST).contains(&in_each) || length != of || length % PIECE != 0 {
            return None;
        }
        let numbers = |bytes: &[u8]| -> Vec<u32> {
            let each = bytes.chunks_exact(4);
            each.map(|four| u32::from_le_bytes([four[0], four[1], four[2], four[3]]))
                .collect()
        };
        let pieces = usize::try_from(length / PIECE).ok()?;
        // Each is published once, so there are no more than the disk has.
        if count as usize > pieces || needed > count || first > needed {
            return None;
        }
        let (published, rest) = rest.split_at_checked(pieces.checked_mul(4)?)?;
        let published = numbers(published);
        let (lengths, sums) = rest.split_at_checked(count.div_ceil(in_each) as usize * 4)?;
        if published.iter().any(|one| *one >= count && *one != ZEROS) {
            return None;
        }
        // One that gains nothing by its compression is a little longer than what it holds.
        let longest = u64::from(in_each) * PIECE + PIECE;
        let lengths = numbers(lengths);
        if lengths.iter().any(|length| u64::from(*length) > longest) {
            return None;
        }
        let mut end = 0u64;
        let places = lengths.into_iter().map(|length| {
            let start = end;
            end += u64::from(length);
            start..end
        });
        let places = places.collect();
        let sums = Sums::read(sums.to_vec(), &Sha256::digest(sums).into()).ok()?;
        (sums.length() == length).then_some(Self {
            published,
            count,
            in_each,
            first,
            needed,
            places,
            sums,
        })
    }

    /// How long the disk is.
    pub fn length(&self) -> u64 {
        self.sums.length()
    }

    pub fn sums(&self) -> &Sums {
        &self.sums
    }

    /// The pieces of the disk that a start reads, in the order in which they are published. Nothing vouches for
    /// this.
    pub fn first(&self) -> Vec<u64> {
        self.up_to(self.first)
    }

    /// Those, and then the ones that some start may need though no recorded one read them: with all of them there,
    /// Android starts without a connection. Nothing vouches for this either.
    pub fn needed(&self) -> Vec<u64> {
        self.up_to(self.needed)
    }

    fn up_to(&self, end: u32) -> Vec<u64> {
        let each = (0..).zip(&self.published);
        let mut first: Vec<(u32, u64)> = each
            .filter(|(_, one)| **one < end)
            .map(|(piece, one)| (*one, piece))
            .collect();
        first.sort_unstable();
        first.into_iter().map(|(_, piece)| piece).collect()
    }

    /// Which bundle holds the piece `piece` of the disk. `None` for one of zeros, which is made without
    /// one, and past the disk's end.
    pub fn bundle_of(&self, piece: u64) -> Option<usize> {
        let one = *self.published.get(usize::try_from(piece).ok()?)?;
        (one != ZEROS).then_some((one / self.in_each) as usize)
    }

    /// What the piece `piece` of the disk is, as its SHA-256.
    pub fn sum_of(&self, piece: u64) -> Option<&[u8]> {
        self.sums.each().nth(usize::try_from(piece).ok()?)
    }

    /// How much of the file is to be got for `pieces`, without its first `here` bytes, which are there: a bundle comes
    /// whole, whichever of its pieces is wanted.
    pub fn to_get(&self, pieces: impl IntoIterator<Item = u64>, here: u64) -> u64 {
        let bundles = pieces.into_iter().filter_map(|piece| self.bundle_of(piece));
        let bundles: BTreeSet<usize> = bundles.collect();
        let places = bundles.into_iter().filter_map(|bundle| self.place(bundle));
        let absent = places.filter(|place| place.end > here);
        absent.map(|place| place.end - place.start).sum()
    }

    /// Where a bundle is in the file.
    pub fn place(&self, bundle: usize) -> Option<Range<u64>> {
        self.places.get(bundle).cloned()
    }

    /// The pieces in a bundle, one after the other, out of `bytes`, which are all of it.
    pub fn unpack(&self, bundle: usize, bytes: &[u8]) -> io::Result<Vec<u8>> {
        let before = bundle as u64 * u64::from(self.in_each);
        let pieces = u64::from(self.count).saturating_sub(before);
        let length = (pieces.min(u64::from(self.in_each)) * PIECE) as usize;
        unpack(bytes, length).map_err(|why| wrong(format!("the bundle {bundle} is broken: {why}")))
    }

    /// The piece `piece` of the disk out of the pieces of its bundle ([`Index::unpack`]). An error when it
    /// is not what the index says of it.
    pub fn piece<'a>(&self, piece: u64, unpacked: &'a [u8]) -> io::Result<&'a [u8]> {
        let one = usize::try_from(piece)
            .ok()
            .and_then(|at| self.published.get(at));
        let one = one.filter(|one| **one != ZEROS).copied();
        let at = one.map(|one| (one % self.in_each) as usize * PIECE as usize);
        at.and_then(|at| unpacked.get(at..at + PIECE as usize))
            .filter(|bytes| self.sums.is(piece, bytes))
            .ok_or_else(|| wrong(format!("the piece {piece} is not the one of this image")))
    }

    /// The pieces that `older` has nowhere: what an update to this disk needs from its publisher.
    pub fn changed(&self, older: &Index) -> Vec<u64> {
        let there: BTreeSet<&[u8]> = older.sums.each().collect();
        let each = self.sums.each().zip(&self.published).enumerate();
        each.filter(|(_, (sum, one))| **one != ZEROS && !there.contains(sum))
            .map(|(piece, _)| piece as u64)
            .collect()
    }

    /// Writes all of the disk to `disk`, which is as long as it and holds nothing yet, from the bundles in
    /// `file`. A piece of zeros stays a hole.
    pub fn write_disk(&self, file: &dyn Bytes, disk: &Sparse) -> io::Result<()> {
        let mut of_bundle = vec![Vec::new(); self.places.len()];
        let zeros = vec![0; PIECE as usize];
        for piece in 0..self.sums.count() {
            match self.bundle_of(piece) {
                Some(bundle) => of_bundle[bundle].push(piece),
                None if self.sums.is(piece, &zeros) => {}
                None => return Err(wrong(format!("the piece {piece} is not published"))),
            }
        }
        file.read_each(&self.places, &mut |bundle, bytes| {
            let unpacked = self.unpack(bundle, &bytes)?;
            for &piece in &of_bundle[bundle] {
                let at = place(piece, self.length()).start;
                disk.write(at, self.piece(piece, &unpacked)?)?;
            }
            Ok(())
        })
    }
}

/// The disk, made of the bundles as it is read: where its pieces come from ([`dsx_files::pieces::Pieces`], which
/// compares each with its sum before it puts it into the disk).
pub struct Disk {
    index: Index,
    bundles: Arc<dyn Bytes>,
}

/// The most bytes of the disk that are asked for in one go. Those that come before others which are given first
/// are in memory meanwhile, and in the order that the pieces are published in that is none.
const AT_ONCE: u64 = 256 << 20;

/// Some bytes of a wanted part that a bundle has.
struct Share {
    part: usize,
    at: usize,
    from: usize,
    length: usize,
}

impl Disk {
    pub fn new(index: Index, bundles: Arc<dyn Bytes>) -> Self {
        Self { index, bundles }
    }

    pub fn index(&self) -> &Index {
        &self.index
    }

    /// Gives `got` the parts `wanted`, the first of which has the number `before`.
    fn some(&self, wanted: &[Range<u64>], before: usize, got: Taker<'_>) -> io::Result<()> {
        let lengths: io::Result<Vec<usize>> = wanted.iter().map(length_of).collect();
        let lengths = lengths?;
        // Each has its memory from when some of it came until it is given.
        let mut parts: Vec<Vec<u8>> = vec![Vec::new(); wanted.len()];
        // The bundles in the order in which they are needed first, so that what somebody waits for comes first.
        let mut order: Vec<usize> = Vec::new();
        let mut shares: HashMap<usize, Vec<Share>> = HashMap::new();
        let mut left = vec![0; wanted.len()];
        for (part, one) in wanted.iter().enumerate() {
            if one.end > self.index.length() {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            for piece in one.start / PIECE..one.end.div_ceil(PIECE) {
                // One of zeros is there as it is.
                let Some(bundle) = self.index.bundle_of(piece) else {
                    continue;
                };
                let start = piece * PIECE;
                let (from, to) = (one.start.max(start), one.end.min(start + PIECE));
                let its = shares.entry(bundle).or_insert_with(|| {
                    order.push(bundle);
                    Vec::new()
                });
                let number = self.index.published[piece as usize] % self.index.in_each;
                its.push(Share {
                    part,
                    at: (from - one.start) as usize,
                    from: number as usize * PIECE as usize + (from - start) as usize,
                    length: (to - from) as usize,
                });
                left[part] += 1;
            }
        }
        let mut given = 0;
        let mut give = |parts: &mut Vec<Vec<u8>>, left: &[usize]| {
            while given < parts.len() && left[given] == 0 {
                let mut part = std::mem::take(&mut parts[given]);
                part.resize(lengths[given], 0);
                given += 1;
                got(before + given - 1, part)?;
            }
            io::Result::Ok(())
        };
        give(&mut parts, &left)?;
        if order.is_empty() {
            return Ok(());
        }
        let places = order
            .iter()
            .map(|bundle| self.index.places[*bundle].clone());
        let places: Vec<_> = places.collect();
        self.bundles.read_each(&places, &mut |number, bytes| {
            let bundle = order[number];
            let unpacked = self.index.unpack(bundle, &bytes)?;
            for share in &shares[&bundle] {
                let own = unpacked.get(share.from..share.from + share.length);
                let own =
                    own.ok_or_else(|| wrong("a bundle has fewer pieces than the index says"))?;
                parts[share.part].resize(lengths[share.part], 0);
                parts[share.part][share.at..][..share.length].copy_from_slice(own);
                left[share.part] -= 1;
            }
            give(&mut parts, &left)
        })
    }
}

impl Bytes for Disk {
    fn read(&self, at: u64, into: &mut [u8]) -> io::Result<()> {
        let end = at.checked_add(into.len() as u64);
        let wanted = at..end.ok_or(io::ErrorKind::UnexpectedEof)?;
        self.some(&[wanted], 0, &mut |_, bytes| {
            into.copy_from_slice(&bytes);
            Ok(())
        })
    }

    fn read_each(&self, wanted: &[Range<u64>], got: Taker<'_>) -> io::Result<()> {
        let mut done = 0;
        while done < wanted.len() {
            let mut bytes = 0;
            let some = wanted[done..].iter().take_while(|one| {
                let is_first = bytes == 0;
                bytes += one.end.saturating_sub(one.start);
                is_first || bytes <= AT_ONCE
            });
            let count = some.count();
            self.some(&wanted[done..done + count], done, got)?;
            done += count;
        }
        Ok(())
    }

    fn rest(&self) {
        self.bundles.rest();
    }

    fn close(&self) {
        self.bundles.close();
    }
}
