//! The copy of the system disk, read and written in several places at once.
//!
//! One thread hashes 2.5 GB in seconds, and a start of Android waits for them. The disk's hash is
//! made of the hashes of its pieces ([`SystemDisk::pieces_sha256`](super::SystemDisk)), so several
//! threads read and hash one piece each, and every byte is still checked before anything boots.
//! A copy that a boot waits for is written the same way.

use std::collections::BTreeSet;
use std::fs;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc;

use sha2::{Digest, Sha256};

use super::disk::DiskPlan;
use super::{hex, why_not_written, Failure, Progress};

/// The size of a piece that is hashed for itself. The image's hash depends on it.
const PIECE: u64 = 4 << 20;
/// The most threads that work on the copy, each with a buffer of its own.
const MOST_THREADS: usize = 8;
/// What a thread reads or writes at a time.
const BUFFER: usize = 1 << 20;

/// How many threads share `parts` parts.
fn threads(parts: usize) -> usize {
    std::thread::available_parallelism()
        .map_or(1, usize::from)
        .min(MOST_THREADS)
        .min(parts)
}

/// The hash of the pieces of what is given to it in order.
#[derive(Default)]
pub struct Pieces {
    piece: Sha256,
    filled: u64,
    all: Sha256,
}

impl Pieces {
    pub fn update(&mut self, mut bytes: &[u8]) {
        while !bytes.is_empty() {
            let take = (PIECE - self.filled).min(bytes.len() as u64) as usize;
            let (now, rest) = bytes.split_at(take);
            self.piece.update(now);
            self.filled += take as u64;
            if self.filled == PIECE {
                self.end_piece();
            }
            bytes = rest;
        }
    }

    fn end_piece(&mut self) {
        self.all.update(self.piece.finalize_reset());
        self.filled = 0;
    }

    /// The hash, in hexadecimal. The last piece may be shorter than the others.
    pub fn finish(mut self) -> String {
        if self.filled > 0 {
            self.end_piece();
        }
        hex(&self.all.finalize())
    }
}

/// The hash [`Pieces`] makes of the first `bytes` bytes of the file at `path`.
pub fn hash_file(
    path: &Path,
    bytes: u64,
    progress: &mut dyn FnMut(&Progress),
    stop: &dyn Fn() -> bool,
) -> Result<String, Failure> {
    let count = bytes.div_ceil(PIECE) as usize;
    let mut hashes = vec![[0u8; 32]; count];
    let mut done = 0;
    let read = |file: &mut fs::File, buffer: &mut [u8], number: usize| -> io::Result<[u8; 32]> {
        let at = number as u64 * PIECE;
        let mut left = (bytes - at).min(PIECE);
        let mut hash = Sha256::new();
        file.seek(SeekFrom::Start(at))?;
        while left > 0 {
            let take = left.min(buffer.len() as u64) as usize;
            file.read_exact(&mut buffer[..take])?;
            hash.update(&buffer[..take]);
            left -= take as u64;
        }
        Ok(hash.finalize().into())
    };
    share(
        0..count,
        || {
            let mut file = fs::File::open(path)
                .map_err(|e| Failure::Failed(format!("opening {}: {e}", path.display())))?;
            let mut buffer = vec![0u8; BUFFER];
            Ok(move |number: usize, _: &AtomicBool| {
                read(&mut file, &mut buffer, number)
                    .map_err(|e| Failure::Mismatch(format!("reading {}: {e}", path.display())))
            })
        },
        &mut |number, hash| {
            hashes[number] = hash;
            done += (bytes - number as u64 * PIECE).min(PIECE);
            progress(&Progress {
                phase: "checking",
                done,
                total: bytes,
            });
        },
        stop,
    )?;
    let mut all = Sha256::new();
    for hash in &hashes {
        all.update(hash);
    }
    Ok(hex(&all.finalize()))
}

/// Writes the stretches of the copy `plan` lays out from number `first` on into the file at `part`,
/// reading the image's disk at `source`. One that fails says how many stretches from the copy's
/// start on are written whole.
pub fn write_beside(
    plan: &DiskPlan,
    source: &Path,
    part: &Path,
    first: usize,
    progress: &mut dyn FnMut(&Progress),
    stop: &dyn Fn() -> bool,
) -> Result<(), (usize, Failure)> {
    let units = plan.units();
    let mut done = units[..first].iter().map(|unit| unit.len).sum();
    let mut whole = first;
    let mut apart = BTreeSet::new();
    let written = share(
        first..units.len(),
        || {
            let failed = |path: &Path, e: io::Error| {
                Failure::Failed(format!("opening {}: {e}", path.display()))
            };
            let mut dev = crate::vhdx::open_disk(source).map_err(|e| failed(source, e))?;
            let mut file = fs::OpenOptions::new()
                .write(true)
                .open(part)
                .map_err(|e| failed(part, e))?;
            let units = &units;
            Ok(move |number: usize, ended: &AtomicBool| {
                let failed =
                    |e: io::Error| Failure::Failed(format!("writing {}: {e}", part.display()));
                file.seek(SeekFrom::Start(units[number].offset))
                    .map_err(failed)?;
                let mut out = io::BufWriter::with_capacity(BUFFER, &mut file);
                plan.write_unit(dev.as_mut(), number, &mut out, &|| {
                    ended.load(Ordering::Relaxed)
                })
                .map_err(why_not_written)?;
                out.flush().map_err(failed)
            })
        },
        &mut |number, ()| {
            apart.insert(number);
            while apart.remove(&whole) {
                whole += 1;
            }
            done += units[number].len;
            progress(&Progress {
                phase: "making",
                done,
                total: plan.disk_bytes,
            });
        },
        stop,
    );
    written.map_err(|why| (whole, why))
}

/// Has several threads do the parts `parts`, the first ones first. Each thread works with what
/// `start` makes for it, and `finished` hears of each part on the calling thread. The first failure
/// ends it, and so does `stop`, which is asked after each part.
fn share<T: Send, W: FnMut(usize, &AtomicBool) -> Result<T, Failure>>(
    parts: std::ops::Range<usize>,
    start: impl Fn() -> Result<W, Failure> + Sync,
    finished: &mut dyn FnMut(usize, T),
    stop: &dyn Fn() -> bool,
) -> Result<(), Failure> {
    if parts.is_empty() {
        return Ok(());
    }
    let next = AtomicUsize::new(parts.start);
    let ended = AtomicBool::new(false);
    let (say, heard) = mpsc::channel();
    std::thread::scope(|scope| {
        for _ in 0..threads(parts.len()) {
            let say = say.clone();
            let (next, ended, start, end) = (&next, &ended, &start, parts.end);
            scope.spawn(move || {
                let mut work = match start() {
                    Ok(work) => work,
                    Err(why) => {
                        let _ = say.send(Err(why));
                        return;
                    }
                };
                while !ended.load(Ordering::Relaxed) {
                    let number = next.fetch_add(1, Ordering::Relaxed);
                    if number >= end {
                        return;
                    }
                    if say
                        .send(work(number, ended).map(|made| (number, made)))
                        .is_err()
                    {
                        return;
                    }
                }
            });
        }
        drop(say);
        let mut result = Ok(());
        // It ends once every thread did.
        for one in heard {
            match one {
                Ok((number, made)) => finished(number, made),
                Err(why) if result.is_ok() => result = Err(why),
                Err(_) => {}
            }
            if result.is_ok() && stop() {
                result = Err(Failure::Stopped);
            }
            if result.is_err() {
                ended.store(true, Ordering::Relaxed);
            }
        }
        result
    })
}
