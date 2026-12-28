//! A disk that comes in pieces, with what other images on this computer have of it.
//!
//! An update changes some pieces of the disk and leaves the others as they are, though often at another
//! place. Those that the disk of another image has are read from there, and only the others are asked for
//! over the network. Which ones they are is found by their SHA-256, and a piece from there is compared like
//! one from the server, so nothing has to be known of the other disk but where it is.

use std::collections::HashMap;
use std::fs;
use std::io;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use dsx_files::bytes::{Bytes, Taker};
use dsx_files::pieces::{sums_path, Here, Pieces, Sum, Sums, PIECE};
use sha2::{Digest, Sha256};

use super::bundles::Disk;

/// How many pieces are moved before the disk they come from has their room back: 16 MiB.
const AT_ONCE: usize = 256;

/// The disk of another image.
struct Other {
    path: PathBuf,
    file: Mutex<fs::File>,
    length: u64,
    /// What its list of pieces is known by.
    list: Sum,
    /// For each piece of the disk that comes, one more than the number of the same piece here, or 0.
    same: Vec<u32>,
}

impl Other {
    fn of(path: &Path, sums: &Sums) -> io::Result<Self> {
        let bytes = fs::read(sums_path(path))?;
        // Nobody vouches for it here: it only says where to look.
        let list = Sha256::digest(&bytes).into();
        let its = Sums::read(bytes, &list)?;
        let places: HashMap<&[u8], u32> = its.each().zip(1..).collect();
        let same = sums.each().map(|sum| places.get(sum).copied().unwrap_or(0));
        Ok(Self {
            path: path.to_owned(),
            file: Mutex::new(fs::File::open(path)?),
            length: its.length(),
            list,
            same: same.collect(),
        })
    }

    fn here(&self) -> io::Result<Here> {
        Ok(Pieces::look(&self.path, self.length)?.0)
    }

    /// The number here of the piece `piece` of the disk that comes, when `here` has it.
    fn has(&self, here: &Here, piece: u64) -> Option<u64> {
        let number = self
            .same
            .get(usize::try_from(piece).ok()?)?
            .checked_sub(1)?;
        Some(u64::from(number)).filter(|number| here.has(*number))
    }

    fn read(&self, number: u64, length: usize) -> io::Result<Vec<u8>> {
        use std::io::{Read as _, Seek as _};
        let mut bytes = vec![0; length];
        let mut file = self.file.lock().unwrap_or_else(PoisonError::into_inner);
        file.seek(io::SeekFrom::Start(number * PIECE))?;
        file.read_exact(&mut bytes)?;
        Ok(bytes)
    }
}

/// The disk `disk`, made of what others have of it and of its bundles.
pub struct Known {
    disk: Disk,
    others: Mutex<Vec<Arc<Other>>>,
}

impl Known {
    /// `others` are the disks to look in. One that cannot be read has nothing.
    pub fn new(disk: Disk, others: impl IntoIterator<Item = PathBuf>) -> Self {
        let sums = disk.index().sums();
        let others = others.into_iter();
        let others = others.filter_map(|path| Other::of(&path, sums).ok().map(Arc::new));
        let others = Mutex::new(others.collect());
        Self { disk, others }
    }

    pub fn disk(&self) -> &Disk {
        &self.disk
    }

    /// The others, with what each has now.
    fn others(&self) -> Vec<(Arc<Other>, Here)> {
        let others = self.others.lock().unwrap_or_else(PoisonError::into_inner);
        let each = others.iter();
        each.filter_map(|other| Some((Arc::clone(other), other.here().ok()?)))
            .collect()
    }

    /// `these` with those first that no server is asked for.
    pub fn known_first(&self, these: &[u64]) -> Vec<u64> {
        let others = self.others();
        let is_known =
            |piece: &u64| (others.iter()).any(|(other, here)| other.has(here, *piece).is_some());
        let (known, rest): (Vec<u64>, Vec<u64>) = these.iter().partition(|piece| is_known(piece));
        [known, rest].concat()
    }

    /// Those of `these` that no other disk here has.
    pub fn unknown(&self, these: impl IntoIterator<Item = u64>) -> Vec<u64> {
        let others = self.others();
        let is_known =
            |piece: u64| (others.iter()).any(|(other, here)| other.has(here, piece).is_some());
        these
            .into_iter()
            .filter(|piece| !is_known(*piece))
            .collect()
    }

    /// Moves what the disk at `path` has of this one into `pieces`, which is this one's file, and lets go of the
    /// file. What was moved takes room only once but for a few pieces.
    pub fn take_over(&self, path: &Path, pieces: &Pieces) -> io::Result<()> {
        let others = self.others();
        let Some((other, here)) = others.into_iter().find(|(other, _)| other.path == path) else {
            return Ok(());
        };
        let from = Pieces::open(path, &other.list)?;
        let missing = (0..pieces.count()).filter(|piece| !pieces.has(*piece));
        let both: Vec<(u64, u64)> = missing
            .filter_map(|piece| Some((piece, other.has(&here, piece)?)))
            .collect();
        for some in both.chunks(AT_ONCE) {
            for (piece, number) in some {
                let bytes = other.read(*number, piece_length(*piece, pieces.length()))?;
                match pieces.put(*piece, &bytes) {
                    // It is not what its list says, so it is nothing to take over.
                    Err(why) if why.kind() == io::ErrorKind::InvalidData => {}
                    put => put?,
                }
            }
            pieces.sync()?;
            for (_, number) in some {
                from.leave(*number)?;
            }
        }
        self.forget(path);
        Ok(())
    }

    /// Looks no more in the disk at `path`, and has no file of it open.
    pub fn forget(&self, path: &Path) {
        let mut others = self.others.lock().unwrap_or_else(PoisonError::into_inner);
        others.retain(|other| other.path != path);
    }
}

fn piece_length(piece: u64, length: u64) -> usize {
    let place = dsx_files::pieces::place(piece, length);
    (place.end - place.start) as usize
}

impl Bytes for Known {
    fn read(&self, at: u64, into: &mut [u8]) -> io::Result<()> {
        self.disk.read(at, into)
    }

    fn read_each(&self, wanted: &[Range<u64>], got: Taker<'_>) -> io::Result<()> {
        let others = self.others();
        let index = self.disk.index();
        // Where a whole piece is that another disk has. One of zeros is nowhere.
        let near = |part: &Range<u64>| {
            let piece = part.start / PIECE;
            let is_whole = *part == dsx_files::pieces::place(piece, index.length());
            index.bundle_of(piece).filter(|_| is_whole)?;
            let mut each = others.iter();
            let (other, number) =
                each.find_map(|(other, here)| Some((other, other.has(here, piece)?)))?;
            let bytes = other.read(number, piece_length(piece, index.length()));
            bytes.ok().filter(|bytes| index.sums().is(piece, bytes))
        };
        let is_near = |part: &Range<u64>| {
            let piece = part.start / PIECE;
            (others.iter()).any(|(other, here)| other.has(here, piece).is_some())
        };
        let far: Vec<usize> = (0..wanted.len())
            .filter(|at| !is_near(&wanted[*at]))
            .collect();
        let mut given = 0;
        // Those before the part `end` that did not come from the bundles.
        let mut give = |end: usize, got: Taker<'_>| {
            while given < end {
                let part = &wanted[given];
                let bytes = match near(part) {
                    Some(bytes) => bytes,
                    // The other disk changed since, or it is not what its list says.
                    None => self
                        .disk
                        .take(part.start, (part.end - part.start) as usize)?,
                };
                got(given, bytes)?;
                given += 1;
            }
            // The next is given by who called.
            given += 1;
            io::Result::Ok(())
        };
        give(far.first().copied().unwrap_or(wanted.len()), &mut *got)?;
        if far.is_empty() {
            return Ok(());
        }
        let parts: Vec<Range<u64>> = far.iter().map(|at| wanted[*at].clone()).collect();
        self.disk.read_each(&parts, &mut |number, bytes| {
            got(far[number], bytes)?;
            give(
                far.get(number + 1).copied().unwrap_or(wanted.len()),
                &mut *got,
            )
        })
    }

    fn rest(&self) {
        self.disk.rest();
    }

    fn close(&self) {
        let mut others = self.others.lock().unwrap_or_else(PoisonError::into_inner);
        others.clear();
        drop(others);
        self.disk.close();
    }
}
