//! A file whose content comes a piece at a time.
#![cfg(any(windows, target_os = "linux", target_os = "macos"))]

use std::io;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use dsx_files::bytes::{Bytes, Taker};
use dsx_files::pieces::{self, Pieces, Sums, PIECE};

struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let folder = std::env::temp_dir().join(format!("dsx-pieces-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(&folder).unwrap();
        Self(folder)
    }

    fn file(&self) -> PathBuf {
        self.0.join("system.erofs")
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Some pieces and a part of one.
fn whole() -> Vec<u8> {
    let length = 40 * PIECE as usize + 5000;
    (0..length).map(|at| (at / 11 % 253) as u8 + 1).collect()
}

/// Where a file comes from, which gives a wrong piece as often as it is told to and ends early at another.
struct From {
    file: Vec<u8>,
    wrong: Mutex<u32>,
    ends: Option<u64>,
    asked: Mutex<Vec<Range<u64>>>,
}

impl From {
    fn new(file: &[u8]) -> Self {
        Self {
            file: file.to_vec(),
            wrong: Mutex::new(0),
            ends: None,
            asked: Mutex::default(),
        }
    }
}

impl Bytes for From {
    fn read(&self, at: u64, into: &mut [u8]) -> io::Result<()> {
        if self.ends.is_some_and(|end| at >= end) {
            return Err(io::ErrorKind::ConnectionReset.into());
        }
        self.file.read(at, into)?;
        let mut wrong = self.wrong.lock().unwrap();
        if at == 3 * PIECE && *wrong > 0 {
            *wrong -= 1;
            into[77] ^= 1;
        }
        Ok(())
    }

    fn read_each(&self, wanted: &[Range<u64>], got: Taker<'_>) -> io::Result<()> {
        self.asked.lock().unwrap().extend_from_slice(wanted);
        for (index, one) in wanted.iter().enumerate() {
            got(index, self.take(one.start, (one.end - one.start) as usize)?)?;
        }
        Ok(())
    }
}

fn bring(file: &Pieces, wanted: &[u64], from: &From) -> Vec<(u64, Option<io::ErrorKind>)> {
    let mut told = Vec::new();
    file.bring(wanted, from, &mut |piece, came| {
        told.push((piece, came.err().map(io::Error::kind)));
    });
    told
}

fn make(path: &Path, whole: &[u8]) -> (Pieces, pieces::Sum) {
    let sums = Sums::of(&mut &whole[..]).unwrap();
    let known = sums.sum();
    (Pieces::make(path, sums).unwrap(), known)
}

#[test]
fn x_fr36_a_file_has_its_length_first_and_each_piece_once_it_is_asked_for() {
    let scratch = Scratch::new("come");
    let whole = whole();
    let from = From::new(&whole);
    let (file, known) = make(&scratch.file(), &whole);
    let length = whole.len() as u64;
    assert_eq!(std::fs::metadata(scratch.file()).unwrap().len(), length);
    assert_eq!((file.here().count(), file.room()), (0, 0));
    // The last piece is shorter.
    assert_eq!(
        bring(&file, &[7, 40, 7], &from),
        [(7, None), (40, None), (7, None)]
    );
    assert_eq!(file.room(), PIECE + 5000);
    let now = std::fs::read(scratch.file()).unwrap();
    let place = pieces::place(7, length);
    let place = place.start as usize..place.end as usize;
    assert!(now[place.clone()] == whole[place]);
    assert!(now[40 * PIECE as usize..] == whole[40 * PIECE as usize..]);
    assert!(now[..7 * PIECE as usize].iter().all(|byte| *byte == 0));

    // It is there when the file is opened again, and is not asked for again.
    drop(file);
    let file = Pieces::open(&scratch.file(), &known).unwrap();
    from.asked.lock().unwrap().clear();
    assert_eq!(bring(&file, &[7, 8], &from), [(7, None), (8, None)]);
    assert_eq!(
        from.asked.lock().unwrap().as_slice(),
        &[pieces::place(8, length)]
    );
    assert!(file.check(8).unwrap() && !file.check(9).unwrap());
    let past = bring(&file, &[41], &from);
    assert_eq!(past, [(41, Some(io::ErrorKind::InvalidInput))]);
}

#[test]
fn x_fr36_a_piece_that_is_not_the_right_one_is_never_there() {
    let scratch = Scratch::new("wrong");
    let whole = whole();
    let from = From::new(&whole);
    let (file, _) = make(&scratch.file(), &whole);
    // Once wrong is asked for again, and the others wait for nothing.
    *from.wrong.lock().unwrap() = 1;
    assert_eq!(bring(&file, &[3, 4], &from), [(4, None), (3, None)]);
    file.leave(3).unwrap();
    *from.wrong.lock().unwrap() = 9;
    let told = bring(&file, &[3, 5], &from);
    assert_eq!(told, [(5, None), (3, Some(io::ErrorKind::InvalidData))]);
    assert!(!file.has(3));
    let now = std::fs::read(scratch.file()).unwrap();
    assert!(now[3 * PIECE as usize..4 * PIECE as usize]
        .iter()
        .all(|byte| *byte == 0));

    // What a computer that lost its power left is found by who reads it.
    file.doubt(4).unwrap();
    assert!(!file.has(4));
    assert_eq!(bring(&file, &[4], &from), [(4, None)]);
}

#[test]
fn x_fr36_what_came_before_the_connection_ended_stays() {
    let scratch = Scratch::new("cut");
    let whole = whole();
    let from = From {
        ends: Some(9 * PIECE),
        ..From::new(&whole)
    };
    let (file, _) = make(&scratch.file(), &whole);
    let reset = Some(io::ErrorKind::ConnectionReset);
    assert_eq!(
        bring(&file, &[8, 9, 10], &from),
        [(8, None), (9, reset), (10, reset)]
    );
    assert_eq!(file.here().count(), 1);
}

#[test]
fn x_nfr11_a_piece_that_is_let_go_of_gives_its_room_back_and_can_come_again() {
    let scratch = Scratch::new("leave");
    let whole = whole();
    let from = From::new(&whole);
    let (file, known) = make(&scratch.file(), &whole);
    let all: Vec<u64> = (0..41).collect();
    assert!(bring(&file, &all, &from)
        .iter()
        .all(|(_, why)| why.is_none()));
    assert!(std::fs::read(scratch.file()).unwrap() == whole);
    assert_eq!(file.room(), whole.len() as u64);
    for piece in 10..20 {
        file.leave(piece).unwrap();
    }
    assert_eq!(file.room(), whole.len() as u64 - 10 * PIECE);
    drop(file);
    let options = std::fs::File::options()
        .read(true)
        .write(true)
        .open(scratch.file());
    let sparse = dsx_files::folder::Sparse::of(options.unwrap(), whole.len() as u64).unwrap();
    // A volume without holes says nothing of them.
    if let Some(hole) = sparse.hole(0..whole.len() as u64).unwrap() {
        assert_eq!(hole, 10 * PIECE..20 * PIECE);
    }
    let file = Pieces::open(&scratch.file(), &known).unwrap();
    assert!(!file.has(10) && file.has(9));
    assert_eq!(bring(&file, &[15], &from), [(15, None)]);
    assert!(file.check(15).unwrap());
}

#[test]
fn x_nfr11_what_the_user_chose_goes_only_when_the_user_says_so() {
    let scratch = Scratch::new("kept");
    let whole = whole();
    let from = From::new(&whole);
    let (file, known) = make(&scratch.file(), &whole);
    assert_eq!(file.kept().count(), 0);
    // One that is kept before it comes, and one that came by itself and is chosen then.
    bring(&file, &[1, 2], &from);
    file.keep(&[2, 9, 99], true).unwrap();
    drop(file);
    let file = Pieces::open(&scratch.file(), &known).unwrap();
    bring(&file, &[9], &from);
    assert_eq!(file.leave_unused(&[0, 1, 2, 9]).unwrap(), 1);
    assert!(!file.has(1) && file.has(2) && file.has(9));
    file.leave(9).unwrap();
    assert!(!file.has(9));
    file.keep(&[2], false).unwrap();
    assert_eq!(file.leave_unused(&[2]).unwrap(), 1);
    drop(file);

    // Where it is not known any more what was chosen, nothing goes by itself.
    let mut note = scratch.file().into_os_string();
    note.push(".here");
    std::fs::write(&note, [0b10]).unwrap();
    let file = Pieces::open(&scratch.file(), &known).unwrap();
    assert!(file.has(1));
    assert_eq!(file.leave_unused(&[1]).unwrap(), 0);
}

#[test]
fn x_nfr11_nothing_goes_of_a_file_that_a_kernel_has() {
    let scratch = Scratch::new("lent");
    let whole = whole();
    let from = From::new(&whole);
    let (file, _) = make(&scratch.file(), &whole);
    let file = std::sync::Arc::new(file);
    bring(&file, &[1, 2], &from);
    let (one, other) = (file.lend(), file.lend());
    drop(one);
    let busy = io::ErrorKind::ResourceBusy;
    assert_eq!(file.leave(1).unwrap_err().kind(), busy);
    assert_eq!(file.leave_unused(&[1, 2]).unwrap_err().kind(), busy);
    assert!(file.has(1) && file.check(1).unwrap());
    // More of it may come.
    assert_eq!(bring(&file, &[3], &from), [(3, None)]);
    drop(other);
    assert_eq!(file.leave_unused(&[1, 2]).unwrap(), 2);
}

#[test]
fn x_fr36_no_other_list_of_pieces_is_taken() {
    let scratch = Scratch::new("list");
    let whole = whole();
    let (file, known) = make(&scratch.file(), &whole);
    drop(file);
    let path = pieces::sums_path(&scratch.file());
    let list = std::fs::read(&path).unwrap();
    assert_eq!(list.len(), 16 + 41 * 32);
    let mut other = list.clone();
    other[100] ^= 1;
    std::fs::write(&path, &other).unwrap();
    let why = Pieces::open(&scratch.file(), &known).err().unwrap();
    assert_eq!(why.kind(), io::ErrorKind::InvalidData);
    // A list that is known and says of itself what is not so.
    let cut = list[..list.len() - 1].to_vec();
    let sum = Sums::read(cut.clone(), &known).unwrap_err();
    assert_eq!(sum.kind(), io::ErrorKind::InvalidData);
    let empty = Sums::of(&mut io::empty()).unwrap();
    assert_eq!((empty.length(), empty.count()), (0, 0));
    assert!(Sums::read(empty.bytes().to_vec(), &empty.sum()).is_ok());
}
