//! What the host takes when two threads write two files of one volume at once, as a guest's kernel
//! does: one writes a file of `/data`, and the other what the guest's ext4 has on its disk. No kernel
//! runs here, so what is slow here is the host's own, and what is not is the kernel's process.
//!
//! `overlap <folder>...` does it in each folder, each on a volume of its own, in every way the two
//! may differ. It says for each kind of call how often it was made, its median and longest time, and
//! how many took [`TICK`] or more, which is about a tick of the host's clock and far more than its disk
//! takes. The last lines name the ways in which such calls were a tenth of any kind.

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::RwLock;
use std::time::{Duration, Instant};

use dsx_files::folder::{Errno, Folders, DIRECT, FILE, READ, WRITE};

const TICK: Duration = Duration::from_millis(8);
const ROUNDS: u64 = 100;
/// What a program writes to its file in a round.
const PIECE: usize = 64 << 10;
/// What the journal writes at a time, how often in a round, and what it goes round in.
const PAGE: usize = 4 << 10;
const WRITES: u64 = 18;
const JOURNAL: u64 = 4 << 20;
/// What the disk has no room for behind the journal, and lets go of again.
const EMPTY: u64 = 64 << 20;

/// What goes past the host's cache comes from whole pages.
#[repr(align(4096))]
struct Pages([u8; PIECE]);

static BYTES: Pages = Pages([0x5a; PIECE]);

/// What becomes of the file's bytes before each time they are written.
#[derive(Clone, Copy, PartialEq)]
enum File {
    /// Nothing: they are written over, where the disk has them already.
    WrittenOver,
    /// They are a hole.
    Cleared,
    /// The file is cut to nothing. It never has a hole.
    Cut,
    /// The other thread makes them a hole, whenever it gets there.
    ClearedByTheOther,
    /// The file is cut before them, and has a hole elsewhere.
    TailCut,
    /// Nothing was there ever: each time they go into the next piece of a long hole.
    New,
    /// They are a hole, which is looked for, and a write that finds one waits until no other is
    /// under way and has none begin beside it.
    ClearedInTurn,
}

impl File {
    fn at(self, round: u64) -> u64 {
        match self {
            File::TailCut => PIECE as u64,
            File::New => (1 + round) * PIECE as u64,
            _ => 0,
        }
    }
}

/// What the other thread does over and over.
#[derive(Clone, Copy, PartialEq)]
enum Other {
    Nothing,
    Writes,
    /// It writes, and has it on the disk.
    Syncs,
    /// The same, and then a part of its file that holds nothing is made a hole again.
    Clears,
}

#[derive(Clone, Copy)]
struct Way {
    file: File,
    other: Other,
    /// The other's file has a hole.
    sparse: bool,
    /// Past the host's cache.
    direct: bool,
}

impl Way {
    fn said(self) -> String {
        let file = match self.file {
            File::WrittenOver => "a file is written over",
            File::Cleared => "a file is cleared and written",
            File::Cut => "a file is cut to nothing and written",
            File::ClearedByTheOther => "a file is written, and the other thread clears it",
            File::TailCut => "a file with a hole is cut and written where it ends",
            File::New => "a file is written in a hole that never held anything",
            File::ClearedInTurn => "a file is cleared, and written with no other write beside it,",
        };
        let other = match self.other {
            Other::Nothing => "alone",
            Other::Writes => "while another is written",
            Other::Syncs => "while another is written and synced",
            Other::Clears => "while another is written, synced and cleared",
        };
        let sparse = if self.sparse { ", which is sparse" } else { "" };
        let cache = if self.direct { "" } else { ", in the cache" };
        format!("{file} {other}{sparse}{cache}")
    }
}

fn ways() -> Vec<Way> {
    let mut ways = Vec::new();
    for file in [
        File::WrittenOver,
        File::Cleared,
        File::Cut,
        File::TailCut,
        File::New,
        File::ClearedInTurn,
    ] {
        for (other, sparse) in [
            (Other::Nothing, false),
            (Other::Writes, false),
            (Other::Writes, true),
            (Other::Syncs, false),
            (Other::Syncs, true),
            (Other::Clears, true),
        ] {
            ways.push(Way {
                file,
                other,
                sparse,
                direct: true,
            });
        }
    }
    ways.push(Way {
        file: File::ClearedByTheOther,
        other: Other::Syncs,
        sparse: true,
        direct: true,
    });
    for other in [Other::Nothing, Other::Syncs] {
        ways.push(Way {
            file: File::Cleared,
            other,
            sparse: other != Other::Nothing,
            direct: false,
        });
    }
    ways
}

/// How long each call of one kind took.
struct Calls {
    kind: &'static str,
    took: Vec<Duration>,
}

impl Calls {
    fn new(kind: &'static str) -> Self {
        Self {
            kind,
            took: Vec::new(),
        }
    }

    fn time<T>(&mut self, call: impl FnOnce() -> Result<T, Errno>) -> Result<T, Errno> {
        let began = Instant::now();
        let answer = call();
        self.took.push(began.elapsed());
        answer
    }

    fn long(&self) -> usize {
        self.took.iter().filter(|took| **took >= TICK).count()
    }

    fn say(&mut self) {
        if self.took.is_empty() {
            return;
        }
        self.took.sort_unstable();
        println!(
            "  {} {}: median {} us, longest {} us, {} of 8 ms or more, {} us in all",
            self.kind,
            self.took.len(),
            self.took[self.took.len() / 2].as_micros(),
            self.took[self.took.len() - 1].as_micros(),
            self.long(),
            self.took.iter().sum::<Duration>().as_micros(),
        );
    }
}

/// Makes the file `name`, with `length` bytes on the disk.
fn made(folders: &Folders, name: &[u8], length: u64, direct: bool) -> Result<u64, Errno> {
    let how = READ | WRITE | if direct { DIRECT } else { 0 };
    folders.make(0, name, FILE)?;
    let (open, _) = folders.open(0, name, how)?;
    let mut at = 0;
    while at < length {
        at += folders.write(open, at, &BYTES.0)? as u64;
    }
    folders.sync(open)?;
    Ok(open)
}

/// The two threads, in one way. Whether one kind of call was often as long as a tick.
fn overlap(folders: &Folders, way: Way) -> Result<bool, Errno> {
    let file = made(folders, b"/file", PIECE as u64, way.direct)?;
    let disk = made(folders, b"/disk", JOURNAL, way.direct)?;
    if way.sparse {
        folders.resize(disk, JOURNAL + EMPTY)?;
        folders.clear(disk, JOURNAL, EMPTY)?;
    }
    if matches!(way.file, File::TailCut | File::New) {
        folders.clear(file, 0, PIECE as u64)?;
    }
    if way.file == File::New {
        folders.resize(file, way.file.at(ROUNDS))?;
    }
    let over = AtomicBool::new(false);
    let in_turn = way.file == File::ClearedInTurn;
    let turns = RwLock::new(());
    let mut calls = std::thread::scope(|scope| {
        let other = scope.spawn(|| -> Result<Vec<Calls>, Errno> {
            let mut writes = Calls::new("the other's writes");
            let mut syncs = Calls::new("the other's syncs");
            let mut clears = Calls::new("the other's clears");
            let mut at = 0;
            while way.other != Other::Nothing && !over.load(Ordering::Relaxed) {
                for _ in 0..WRITES {
                    writes.time(|| {
                        let _turn = in_turn.then(|| turns.read());
                        folders.write(disk, at, &BYTES.0[..PAGE])
                    })?;
                    at = (at + PAGE as u64) % JOURNAL;
                }
                if way.other != Other::Writes {
                    syncs.time(|| folders.sync(disk))?;
                }
                if way.other == Other::Clears {
                    clears.time(|| folders.clear(disk, JOURNAL, EMPTY))?;
                }
                if way.file == File::ClearedByTheOther {
                    clears.time(|| folders.clear(file, 0, PIECE as u64))?;
                }
            }
            Ok(vec![writes, syncs, clears])
        });
        let mut writes = Calls::new("the file's writes");
        let mut lets_go = Calls::new("what is before them");
        let mut looks = Calls::new("the looks for its hole");
        let mut done = Ok(());
        for round in 0..ROUNDS {
            let at = way.file.at(round);
            done = match way.file {
                File::Cleared | File::ClearedInTurn => lets_go
                    .time(|| folders.clear(file, 0, PIECE as u64))
                    .map(drop),
                File::Cut | File::TailCut => lets_go.time(|| folders.resize(file, at)),
                File::WrittenOver | File::ClearedByTheOther | File::New => Ok(()),
            }
            .and_then(|()| {
                let hole = in_turn
                    && !looks
                        .time(|| folders.hole(file, at, PIECE as u64))?
                        .is_empty();
                writes
                    .time(|| {
                        let _turn = hole.then(|| turns.write());
                        folders.write(file, at, &BYTES.0)
                    })
                    .map(drop)
            });
            if done.is_err() {
                break;
            }
        }
        over.store(true, Ordering::Relaxed);
        let others = other.join().expect("the other thread ends");
        done?;
        let mut calls = vec![writes, lets_go, looks];
        calls.extend(others?);
        Ok::<_, Errno>(calls)
    })?;
    for open in [file, disk] {
        folders.close(open);
    }
    for name in [b"/file", b"/disk"] {
        folders.remove(0, name, FILE)?;
    }
    println!("{}:", way.said());
    for one in &mut calls {
        one.say();
    }
    Ok(calls.iter().any(|one| one.long() * 10 > one.took.len()))
}

fn all(at: &Path) -> Result<Vec<Way>, Errno> {
    let folders = Folders::new(&[("here".into(), at.to_path_buf())])
        .map_err(|why| why.raw_os_error().unwrap_or_default().unsigned_abs())?;
    let mut waited = Vec::new();
    for way in ways() {
        if overlap(&folders, way)? {
            waited.push(way);
        }
    }
    Ok(waited)
}

fn main() -> ExitCode {
    let places: Vec<PathBuf> = std::env::args_os().skip(1).map(PathBuf::from).collect();
    let mut said = Vec::new();
    for place in &places {
        println!("== {}", place.display());
        match all(place) {
            Ok(waited) if waited.is_empty() => said.push(format!(
                "{}: no kind of call was often 8 ms or more: the host alone does not wait",
                place.display()
            )),
            Ok(waited) => said.extend(waited.iter().map(|way| {
                format!(
                    "{}: calls were often 8 ms or more: {}",
                    place.display(),
                    way.said()
                )
            })),
            Err(why) => {
                eprintln!("{}: the host refused a call: {why}", place.display());
                return ExitCode::FAILURE;
            }
        }
    }
    println!("==");
    for line in said {
        println!("{line}");
    }
    ExitCode::SUCCESS
}
