//! A file of the guest's system whose content comes a piece at a time: the kernel's process asks for what it
//! reads, and a program beside its container has it brought.

use std::collections::BTreeMap;
use std::io;
use std::ops::Range;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex};

use dsx_files::bytes::Bytes;
use dsx_files::errno;
use dsx_files::folder::{Bringing, Connect, Folders, Offered, Reconnects, READ};
use dsx_files::pieces::{Pieces, Sums, PIECE};
use dsx_process::link_listener::{connect_passing, Carries, Keeper, LinkListener};

struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Scratch {
        // A socket's path is short on every host.
        let folder = std::env::temp_dir().join(format!("dsx-come-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(folder.join("system")).unwrap();
        Scratch(std::fs::canonicalize(folder).unwrap())
    }

    fn place(&self) -> String {
        if cfg!(windows) {
            let name = self.0.file_name().unwrap().to_string_lossy();
            format!(r"\\.\pipe\{name}")
        } else {
            self.0.join("place").display().to_string()
        }
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Where the pieces come from. Each may be held until the test lets it go, or refused.
struct From {
    file: Vec<u8>,
    held: Mutex<BTreeMap<u64, bool>>,
    /// The computer has no connection.
    away: AtomicBool,
    /// The pieces that belong together.
    together: Range<u64>,
    changed: Condvar,
    /// How often each piece was read here.
    read: Mutex<BTreeMap<u64, usize>>,
}

impl From {
    /// Holds a piece from now on, or refuses it.
    fn hold(&self, piece: u64, refused: bool) {
        self.held.lock().unwrap().insert(piece, refused);
    }

    fn let_go(&self, piece: u64) {
        self.held.lock().unwrap().remove(&piece);
        self.changed.notify_all();
    }

    fn times(&self, piece: u64) -> usize {
        let read = self.read.lock().unwrap();
        read.get(&piece).copied().unwrap_or(0)
    }
}

impl Bytes for From {
    fn read(&self, at: u64, into: &mut [u8]) -> io::Result<()> {
        if self.away.load(Ordering::SeqCst) {
            return Err(io::ErrorKind::NetworkUnreachable.into());
        }
        let piece = at / PIECE;
        *self.read.lock().unwrap().entry(piece).or_default() += 1;
        let mut held = self.held.lock().unwrap();
        while let Some(refused) = held.get(&piece) {
            if *refused {
                return Err(io::ErrorKind::ConnectionRefused.into());
            }
            held = self.changed.wait(held).unwrap();
        }
        self.file.read(at, into)
    }

    fn along(&self, part: Range<u64>) -> io::Result<Range<u64>> {
        let is_of = part.start < self.together.end && self.together.start < part.end;
        Ok(if is_of { self.together.clone() } else { part })
    }
}

/// The two programs, and the file open in the kernel's.
struct Both {
    scratch: Scratch,
    whole: Vec<u8>,
    from: Arc<From>,
    offered: Arc<Offered>,
    folders: Arc<Folders>,
    open: u64,
    by: Arc<Bringing>,
    follows: Mutex<Receiver<Box<dyn Fn() + Send + Sync>>>,
    news: Mutex<Receiver<()>>,
}

const PATH: &str = "/system.erofs";

fn both(name: &str) -> Both {
    let scratch = Scratch::new(name);
    let whole: Vec<u8> = (0..20 * PIECE + 100)
        .map(|at| (at / 13 % 251) as u8)
        .collect();
    let folder = scratch.0.join("system");
    let sums = Sums::of(&mut &whole[..]).unwrap();
    let pieces = Pieces::make(&folder.join("system.erofs"), sums).unwrap();
    let from = Arc::new(From {
        file: whole.clone(),
        held: Mutex::default(),
        away: AtomicBool::new(false),
        together: 14 * PIECE + 5..17 * PIECE - 5,
        changed: Condvar::new(),
        read: Mutex::default(),
    });
    let offered = Arc::new(Offered::new());
    // The host's word on the connection is the test's to give, once somebody asked for it.
    let (follow, follows) = channel::<Box<dyn Fn() + Send + Sync>>();
    let follow: Mutex<Sender<_>> = Mutex::new(follow);
    let reconnects: Reconnects = Box::new(move |tell| {
        follow.lock().unwrap().send(tell).unwrap();
        Ok(Box::new(()))
    });
    let by = Bringing::with_connection(Arc::new(pieces), Arc::clone(&from) as _, reconnects);
    offered.bring("a", PATH, Arc::clone(&by));
    offered.lend("a", &folder).unwrap();

    let place = scratch.place();
    let mut listener = LinkListener::bind(&place, Carries::Bytes, None).unwrap();
    let serves = Arc::clone(&offered);
    std::thread::spawn(move || {
        while let Ok(connection) = listener.accept_passing() {
            let serves = Arc::clone(&serves);
            std::thread::spawn(move || serves.serve(connection));
        }
    });
    let folders = Folders::new(&[]).unwrap();
    let (tell, news) = channel();
    let tell = Mutex::new(tell);
    folders.on_pieces(move || {
        let _ = tell.lock().unwrap().send(());
    });
    let connect = Connect::new(move || connect_passing(&place, Keeper::User));
    folders.follow(connect).unwrap();
    let number = folders.find("a").unwrap();
    let (open, about) = folders.open(number, PATH.as_bytes(), READ).unwrap();
    assert_eq!(about.size, whole.len() as u64);
    assert_eq!(folders.comes(open), Ok(true));
    Both {
        scratch,
        whole,
        from,
        offered,
        folders: Arc::new(folders),
        open,
        by,
        follows: Mutex::new(follows),
        news: Mutex::new(news),
    }
}

impl Both {
    fn ready(&self, piece: u64, asked: &mut u64) -> Result<Option<u64>, u32> {
        self.folders.ready(self.open, piece * PIECE, 4096, asked)
    }

    /// As the kernel waits: until it is told, and then asks again.
    fn wait(&self, piece: u64, asked: &mut u64) -> Result<u64, u32> {
        let news = self.news.lock().unwrap();
        loop {
            if let Some(compared) = self.ready(piece, asked)? {
                return Ok(compared);
            }
            news.recv().unwrap();
        }
    }

    fn is_whole(&self, piece: u64) -> bool {
        let at = (piece * PIECE) as usize;
        let mut bytes = vec![0; 4096];
        self.folders.read(self.open, at as u64, &mut bytes).unwrap();
        bytes == self.whole[at..at + 4096]
    }
}

#[test]
fn x_fr36_a_piece_that_takes_long_holds_up_no_other() {
    let both = both("slow");
    both.from.hold(3, false);
    let mut slow = 0;
    assert_eq!(both.ready(3, &mut slow), Ok(None));
    // The next one comes meanwhile, and one that is there is there.
    assert_eq!(both.wait(7, &mut 0), Ok(1));
    assert!(both.is_whole(7));
    assert_eq!(both.ready(7, &mut 0), Ok(Some(0)), "it is compared once");
    assert_eq!(both.ready(3, &mut slow), Ok(None));
    assert_eq!(
        both.ready(3, &mut 0),
        Ok(None),
        "another waits for the same"
    );
    both.from.let_go(3);
    assert_eq!(both.wait(3, &mut slow), Ok(1));
    assert!(both.is_whole(3));
    assert_eq!(both.from.times(3), 1, "it is got once for all who wait");
    // A stretch over two pieces needs both, the last of which is shorter.
    let length = 2 * PIECE;
    let stretch = |asked: &mut u64| {
        both.folders
            .ready(both.open, 18 * PIECE + 100, length, asked)
    };
    let mut asked = 0;
    while stretch(&mut asked).unwrap().is_none() {
        both.news.lock().unwrap().recv().unwrap();
    }
    let past = both.folders.ready(both.open, 20 * PIECE, 101, &mut 0);
    assert_eq!(past, Err(errno::EINVAL));
}

#[test]
fn x_fr36_a_piece_that_does_not_come_is_an_error_and_can_be_asked_for_again() {
    let both = both("refused");
    both.from.hold(5, true);
    assert_eq!(both.wait(5, &mut 0), Err(errno::EIO));
    // Who asks anew after that hears nothing of the old answer.
    both.from.let_go(5);
    assert_eq!(both.wait(5, &mut 0), Ok(1));
    assert!(both.is_whole(5));
}

#[test]
fn x_fr36_with_a_piece_comes_what_belongs_to_it_and_nobody_waits_for_that() {
    let both = both("along");
    both.from.hold(16, false);
    assert_eq!(both.wait(15, &mut 0), Ok(1));
    // One of them is held, and no other piece is for that.
    assert_eq!(both.wait(3, &mut 0), Ok(1));
    let mut asked = 0;
    assert_eq!(both.ready(16, &mut asked), Ok(None));
    both.from.let_go(16);
    assert_eq!(both.wait(16, &mut asked), Ok(1));
    assert_eq!(both.wait(14, &mut 0), Ok(1));
    for piece in 14..17 {
        assert_eq!(both.from.times(piece), 1, "piece {piece} is asked for once");
    }
    assert_eq!((both.from.times(13), both.from.times(17)), (0, 0));
}

#[test]
fn x_nfr11_a_folder_that_was_taken_back_can_go_while_a_piece_is_on_its_way() {
    let both = both("back-again");
    both.from.hold(3, false);
    assert_eq!(both.ready(3, &mut 0), Ok(None));
    let folder = both.scratch.0.join("system");
    // The kernel has it open.
    let busy = both.offered.take_back("a").unwrap_err();
    assert_eq!(busy.kind(), io::ErrorKind::ResourceBusy);
    both.folders.close(both.open);
    both.offered.take_back("a").unwrap();
    std::fs::rename(&folder, both.scratch.0.join("elsewhere")).unwrap();
    both.from.let_go(3);
}

#[test]
fn x_fr37_a_piece_waits_for_a_connection_and_comes_once_there_is_one() {
    let both = both("away");
    both.from.away.store(true, Ordering::SeqCst);
    let mut asked = 0;
    assert_eq!(both.ready(6, &mut asked), Ok(None));
    // Whoever has the pieces brought asks the host now, and nobody hears of an error.
    let tell = both.follows.lock().unwrap().recv().unwrap();
    assert_eq!(both.by.away(), 1);
    assert!(both.news.lock().unwrap().try_recv().is_err());
    // The connection is another, and still leads nowhere: it goes on waiting.
    tell();
    assert_eq!(both.ready(6, &mut asked), Ok(None));
    both.from.away.store(false, Ordering::SeqCst);
    // Whether that was before the last try or after it, this is one more.
    tell();
    assert_eq!(both.wait(6, &mut asked), Ok(1));
    assert!(both.is_whole(6));
}

#[test]
fn x_fr37_a_piece_that_comes_says_that_the_connection_is_back() {
    let both = both("back");
    both.from.away.store(true, Ordering::SeqCst);
    let mut asked = 0;
    assert_eq!(both.ready(6, &mut asked), Ok(None));
    let _tell = both.follows.lock().unwrap().recv().unwrap();
    both.from.away.store(false, Ordering::SeqCst);
    assert_eq!(both.wait(9, &mut 0), Ok(1));
    assert_eq!(both.wait(6, &mut asked), Ok(1));
}

#[test]
fn x_fr36_who_waits_hears_that_the_program_that_brings_the_pieces_ended() {
    let both = both("ended");
    both.from.hold(2, false);
    let mut asked = 0;
    assert_eq!(both.ready(2, &mut asked), Ok(None));
    assert_eq!(both.wait(4, &mut 0), Ok(1));
    both.offered.end();
    assert_eq!(both.wait(2, &mut asked), Err(errno::EIO));
    assert_eq!(both.ready(6, &mut 0), Err(errno::EIO));
    // What was found right before stays.
    assert_eq!(both.ready(4, &mut 0), Ok(Some(0)));
    both.from.let_go(2);
}

#[test]
fn x_fr36_a_piece_that_is_not_right_on_the_disk_comes_again() {
    let both = both("wrong");
    assert_eq!(both.wait(8, &mut 0), Ok(1));
    // As a computer that lost its power may leave one: the note says it is there.
    let file = both.scratch.0.join("system/system.erofs");
    both.folders.close(both.open);
    let mut bytes = std::fs::read(&file).unwrap();
    bytes[8 * PIECE as usize + 9] ^= 1;
    std::fs::write(&file, bytes).unwrap();
    let number = both.folders.find("a").unwrap();
    let (open, _) = both.folders.open(number, PATH.as_bytes(), READ).unwrap();
    assert_eq!(both.folders.comes(open), Ok(true));
    let both = Both { open, ..both };
    assert_eq!(both.wait(8, &mut 0), Ok(1));
    assert!(both.is_whole(8));
    assert_eq!(both.from.times(8), 2);
}

#[test]
fn x_fr36_a_file_that_nobody_brings_is_not_read_as_zeros() {
    let scratch = Scratch::new("nobody");
    let folder = scratch.0.join("system");
    std::fs::write(folder.join("whole"), [1; 5000]).unwrap();
    let sums = Sums::of(&mut &[2; 5000][..]).unwrap();
    drop(Pieces::make(&folder.join("part"), sums).unwrap());
    let folders = Folders::new(&[("a".to_owned(), folder)]).unwrap();
    let number = folders.find("a").unwrap();
    let (whole, _) = folders.open(number, b"/whole", READ).unwrap();
    assert_eq!(folders.comes(whole), Ok(false));
    let (part, _) = folders.open(number, b"/part", READ).unwrap();
    assert_eq!(folders.comes(part), Err(errno::EIO));
}
