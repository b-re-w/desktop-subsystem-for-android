//! Files of a folder whose content comes a piece at a time ([`crate::pieces`]), between the kernel's process,
//! which reads them, and the program beside its container that has the pieces brought ([`Bringing`]).
//!
//! The kernel's process never writes such a file. It asks for a piece that is not there and goes on; the
//! program gets it, puts it into the file and says so, or says why it did not come. Before the kernel has
//! anything of a piece the first time, this process compares it with the list of the file's pieces, once
//! for as long as the file is open. A piece that is not what the list says is told of and comes again.
//!
//! Two connections are for each file ([`Connect`]). Over the first, which begins with [`NEWS`], the program
//! says which pieces are there, and then each that comes or does not, and which are to go. Over the other
//! ([`WANTS`]) it is told which are wanted, which of those went, and which programs used. When either ends nobody brings anything any more: whoever waits hears so at once, and
//! the next one who asks begins the connections anew. All numbers are little-endian.

use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::fmt;
use std::fs::File;
use std::io::{self, ErrorKind};
use std::ops::Range;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{channel, Sender};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};

use dsx_transport::Closer;

use crate::bytes::Bytes;
use crate::pieces::{self, Here, Lent, Pieces, Sum, HEAD};

use super::host::{self, For};
use super::offered::lock;
use super::{errno, number_of, Connect, Errno, Opener, Passing};

pub(super) const NEWS: &[u8] = b"news of ";
pub(super) const WANTS: &[u8] = b"wants of ";

/// Those who asked for room on a full volume ([`super::Folders::want_room`]).
#[derive(Default)]
pub(super) struct Rooms(Mutex<Asked>);

#[derive(Default)]
struct Asked {
    last: u64,
    all: HashMap<u64, AskedOne>,
}

struct AskedOne {
    bytes: u64,
    /// Who is asked now, and who is after that when it has none.
    asks: Option<Arc<Coming>>,
    left: Vec<Arc<Coming>>,
    /// The answer.
    made: Option<bool>,
}

impl Rooms {
    pub(super) fn want(&self, left: Vec<Arc<Coming>>, bytes: u64) -> u64 {
        if left.is_empty() {
            return 0;
        }
        let number = {
            let mut asked = lock(&self.0);
            asked.last += 1;
            let one = AskedOne {
                bytes,
                asks: None,
                left,
                made: None,
            };
            let number = asked.last;
            asked.all.insert(number, one);
            number
        };
        self.ask_next(number);
        number
    }

    /// Asks the next one, until there is none. Whether the answer is known now.
    fn ask_next(&self, number: u64) -> bool {
        loop {
            let (next, bytes) = {
                let mut asked = lock(&self.0);
                let Some(one) = asked.all.get_mut(&number) else {
                    return false;
                };
                one.asks = one.left.pop();
                if one.asks.is_none() {
                    one.made = Some(false);
                    return true;
                }
                (one.asks.clone(), one.bytes)
            };
            // Without the lock: the answer may be here before this is done.
            if next.is_some_and(|next| next.want_room(number, bytes)) {
                return false;
            }
        }
    }

    /// Whether somebody waits for this answer.
    fn answered(&self, number: u64, made: bool) -> bool {
        if !made {
            return self.ask_next(number);
        }
        let mut asked = lock(&self.0);
        let one = asked.all.get_mut(&number);
        one.is_some_and(|one| {
            one.asks = None;
            one.made = Some(true);
            true
        })
    }

    /// `coming` answers nothing any more. Whether somebody has an answer by that.
    fn without(&self, coming: *const Coming) -> bool {
        let numbers: Vec<u64> = {
            let asked = lock(&self.0);
            let waits = asked.all.iter().filter(|(_, one)| {
                let asks = one.asks.as_ref();
                asks.is_some_and(|asks| std::ptr::eq(Arc::as_ptr(asks), coming))
            });
            waits.map(|(number, _)| *number).collect()
        };
        let answered = numbers.iter().filter(|&&number| self.ask_next(number));
        answered.count() > 0
    }

    pub(super) fn made(&self, number: u64) -> Option<bool> {
        let mut asked = lock(&self.0);
        let made = asked.all.get(&number).map_or(Some(false), |one| one.made);
        if made.is_some() {
            asked.all.remove(&number);
        }
        made
    }
}

/// What is told: a piece is there, or did not come, with the [`Errno`] that says why.
const CAME: u8 = 1;
const FAILED: u8 = 2;
/// The pieces that are to go, with [`UNUSED`] on those that somebody may still use.
const GOES: u8 = 3;
/// On the number of a piece that is to go: it stays when a program has it in its memory.
pub(super) const UNUSED: u64 = 1 << 63;
/// Added to the number of a piece that is wanted: it was said to be there, and is not what it should be.
const DOUBTED: u64 = 1 << 63;
/// The answer to [`FULL`]: its number, and whether there is room now.
const ROOM: u8 = 4;
/// The pieces that cannot come now, as nobody can be reached.
const AWAY: u8 = 5;
/// The program with this number is to end, and waits no longer.
const CLOSES: u8 = 6;
/// On a piece that is to go as well: it only is shown no more, and stays on the disk. The answer is whether it was
/// shown until then.
const RESTS: u64 = 1 << 62;
/// On a number instead: the piece went, or stays, or a program used it.
const LEFT: u64 = 1 << 62;
const STAYS: u64 = 1 << 61;
const USED: u64 = 1 << 60;
/// On the number of a request for room, with how many bytes after it: the guest found the volume full.
const FULL: u64 = 1 << 59;

/// On what a program that waits for one of [`AWAY`] is like, with its number, the one that it has in its own
/// namespace, and its name.
const WAITS: u64 = 1 << 58;

/// What the kernel says with that: the program has a terminal, begins to wait, or does no longer.
pub(super) const WAITS_AT_TERMINAL: u64 = 1;
pub(super) const WAITS_BEGINS: u64 = 2;
pub(super) const WAITS_ENDS: u64 = 4;
/// How long a program's name is at the most.
pub(super) const WAITS_NAME: usize = 16;

/// A program of the guest that waits for a piece that cannot come now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Waiter {
    /// The kernel's number of it.
    pub number: u64,
    /// The number that the programs beside it know it by.
    pub seen: u64,
    /// It was begun at a terminal.
    pub at_terminal: bool,
    pub name: String,
}

/// What [`Bringing::on_waits`] is told.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Waits {
    Begins(Waiter),
    /// It has its piece, or was ended.
    Ends(u64),
    /// It was tried again, and those that wait go on waiting.
    StillAway,
}

/// How many uses are told together at the most. Whoever is told wants them once a program ends, not at each.
const USES: usize = 512;

/// How many batches are asked for at the same time: one that takes long holds up no other piece.
const MOST_AT_ONCE: usize = 6;

/// What there is to ask for ([`super::Folders::on_pieces`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PieceNews {
    /// A piece came or did not.
    Came,
    /// Pieces are to go ([`super::Folders::goes`]).
    Goes,
}

/// What is done with it.
pub(super) type News = Arc<OnceLock<Box<dyn Fn(PieceNews) + Send + Sync>>>;

fn numbers(bytes: &[u8]) -> impl Iterator<Item = u64> + Clone + '_ {
    let each = bytes.chunks_exact(8);
    each.map(|number| u64::from_le_bytes(number.try_into().unwrap_or_default()))
}

/// Which file a connection is about, and the number that both connections of one reader have.
fn about(what: &[u8], reader: u64, folder: &str, path: &str) -> Vec<u8> {
    let length = (folder.len() as u32).to_le_bytes();
    let parts = [what, &reader.to_le_bytes(), &length, folder.as_bytes()];
    [&parts.concat()[..], path.as_bytes()].concat()
}

/// The reader, the folder and the path that [`about`] wrote after `what`.
fn read_about<'a>(what: &[u8], bytes: &'a [u8]) -> Option<(u64, &'a str, &'a str)> {
    let rest = bytes.strip_prefix(what)?;
    let (reader, rest) = rest.split_first_chunk()?;
    let (length, rest) = rest.split_first_chunk()?;
    let (folder, path) = rest.split_at_checked(u32::from_le_bytes(*length) as usize)?;
    let text = |bytes| std::str::from_utf8(bytes).ok();
    Some((u64::from_le_bytes(*reader), text(folder)?, text(path)?))
}

/// A bit for each piece, which many threads read and set.
struct Marks(Vec<AtomicU64>);

impl Marks {
    fn none(count: u64) -> Self {
        Self((0..count.div_ceil(64)).map(|_| AtomicU64::new(0)).collect())
    }

    fn has(&self, piece: u64) -> bool {
        let word = self.0.get((piece / 64) as usize);
        word.is_some_and(|word| word.load(Ordering::Acquire) >> (piece % 64) & 1 != 0)
    }

    fn set(&self, piece: u64, is_so: bool) {
        let bit = 1 << (piece % 64);
        match (self.0.get((piece / 64) as usize), is_so) {
            (Some(word), true) => word.fetch_or(bit, Ordering::Release),
            (Some(word), false) => word.fetch_and(!bit, Ordering::Release),
            (None, _) => 0,
        };
    }
}

/// An open file whose content comes, in the kernel's process.
pub(super) struct Coming {
    connect: Connect,
    folder: String,
    path: String,
    /// The list of the pieces, which stays on the disk: it is long, and each part of it is read once.
    sums: File,
    known: Sum,
    length: u64,
    /// What the program says is there, and what was found right since the file was opened.
    here: Marks,
    right: Marks,
    /// The kernel was told that they are to go, and nobody looked for them since. Who does has them stay. Set and
    /// cleared with `state` held.
    leaving: Marks,
    state: Mutex<State>,
    /// The connection that says what is wanted, while the program is there.
    wants: Mutex<Option<Link>>,
    news: News,
    rooms: Arc<Rooms>,
    /// The host's number of the volume that the file is on.
    volume: Option<u64>,
    /// The note of what is there and what is kept, which whoever brings the pieces writes.
    note: Option<File>,
}

/// The two connections. Both end with it.
struct Link {
    wants: Passing,
    number: u64,
    news: Closer,
}

impl Drop for Link {
    fn drop(&mut self) {
        self.news.close();
    }
}

#[derive(Default)]
struct State {
    /// The pieces that were asked for and neither came nor failed.
    asked: BTreeSet<u64>,
    /// Those that did not come: how many had not before, and why.
    failed: HashMap<u64, (u64, Errno)>,
    failures: u64,
    /// Those that were found wrong since they were right last.
    wrong: HashSet<u64>,
    /// Those that are to go and that the kernel was not told of yet.
    goes: VecDeque<u64>,
    /// Those of them that stay on the disk ([`RESTS`]).
    resting: HashSet<u64>,
    /// Those that are compared with the list now, by how many threads. None of them goes meanwhile: what was read
    /// of it would say nothing of what is there after.
    compared: HashMap<u64, usize>,
    /// Those that programs used, until it is told.
    used: Vec<u64>,
    /// Those that were asked for and cannot come now.
    away: BTreeSet<u64>,
    /// The programs that wait for one of these, with how many threads.
    waiting: HashMap<u64, usize>,
    /// The programs that are to end.
    closing: HashSet<u64>,
}

impl State {
    fn fail(&mut self, piece: u64, why: Errno) {
        self.asked.remove(&piece);
        self.away.remove(&piece);
        self.failures += 1;
        self.failed.insert(piece, (self.failures, why));
    }
}

/// The next number that a file's two connections are told to belong together by.
static READERS: AtomicU64 = AtomicU64::new(1);

impl Coming {
    /// The file at `path` of `folder`, when it is one whose content comes: it has a list of its pieces
    /// beside it. One with such a list that nobody brings is an error, since what is not there of it
    /// would be read as zeros.
    pub(super) fn of(
        opener: &dyn Opener,
        connect: Option<Connect>,
        folder: &str,
        (path, length, volume): (&str, u64, Option<u64>),
        (news, rooms): (News, Arc<Rooms>),
    ) -> Result<Option<Arc<Self>>, Errno> {
        let sums = match opener.open(&format!("{path}{}", pieces::SUMS), For::Reading) {
            Ok(sums) => sums.file.ok_or(errno::EIO)?,
            Err(errno::ENOENT) => return Ok(None),
            Err(why) => return Err(why),
        };
        let connect = connect.ok_or(errno::EIO)?;
        let count = pieces::count(length);
        let (link, known, here) = join(&connect, folder, path)?;
        let coming = Arc::new(Self {
            connect,
            folder: folder.to_owned(),
            path: path.to_owned(),
            known,
            length,
            here: Marks::none(count),
            right: Marks::none(count),
            leaving: Marks::none(count),
            state: Mutex::default(),
            wants: Mutex::new(None),
            news,
            rooms,
            volume,
            note: opener
                .open(&format!("{path}{}", pieces::HERE), For::Reading)
                .ok()
                .and_then(|note| note.file),
            sums,
        });
        coming.check_list().map_err(number_of)?;
        coming.follow(link, &here)?;
        Ok(Some(coming))
    }

    /// Whether the list on the disk is the one that is known, for a file of this length.
    fn check_list(&self) -> io::Result<()> {
        let mut sum = Sha256::new();
        let mut room = vec![0; 1 << 16];
        let (mut at, mut head) = (0, Vec::new());
        loop {
            match host::read_at(&self.sums, at, &mut room) {
                Ok(0) => break,
                Ok(read) => {
                    if head.len() < HEAD {
                        head.extend_from_slice(&room[..read.min(HEAD - head.len())]);
                    }
                    sum.update(&room[..read]);
                    at += read as u64;
                }
                Err(why) if why.kind() == ErrorKind::Interrupted => {}
                Err(why) => return Err(why),
            }
        }
        let is_known = sum.finalize()[..] == self.known[..]
            && pieces::length_said(&head) == Some(self.length)
            && at == HEAD as u64 + pieces::count(self.length) * 32;
        is_known
            .then_some(())
            .ok_or_else(|| ErrorKind::InvalidData.into())
    }

    /// Takes `here` for what is there, and hears of what comes from now on. The thread sleeps until it is
    /// told something, and ends with the connection.
    fn follow(self: &Arc<Self>, link: Joined, here: &Here) -> Result<(), Errno> {
        for piece in 0..pieces::count(self.length) {
            self.here.set(piece, here.has(piece));
        }
        let Joined {
            reader: number,
            mut news,
            wants,
        } = link;
        let closer = news.closer().map_err(number_of)?;
        *lock(&self.wants) = Some(Link {
            wants,
            number,
            news: closer,
        });
        let of = Arc::downgrade(self);
        let heard = std::thread::Builder::new()
            .name("pieces of a file".into())
            .spawn(move || {
                while let Ok(Some((told, _))) = news.receive() {
                    let Some(of) = of.upgrade() else {
                        return;
                    };
                    of.hear(&told);
                }
                if let Some(of) = of.upgrade() {
                    of.is_alone(number);
                }
            });
        heard.map(drop).map_err(|_| {
            *lock(&self.wants) = None;
            errno::EIO
        })
    }

    fn hear(&self, told: &[u8]) {
        match told.split_first() {
            Some((&CAME, rest)) => {
                // First that it is there, so that who finds it no longer asked for finds it here.
                for piece in numbers(rest) {
                    self.here.set(piece, true);
                    let mut state = lock(&self.state);
                    state.asked.remove(&piece);
                    state.away.remove(&piece);
                    state.failed.remove(&piece);
                }
            }
            Some((&FAILED, rest)) if rest.len() == 16 => {
                let mut both = numbers(rest);
                if let (Some(piece), Some(why)) = (both.next(), both.next()) {
                    lock(&self.state).fail(piece, why as Errno);
                }
            }
            Some((&AWAY, rest)) => {
                let mut state = lock(&self.state);
                let away = numbers(rest).filter(|piece| state.asked.contains(piece));
                let away: Vec<u64> = away.collect();
                state.away.extend(away);
            }
            Some((&CLOSES, rest)) => {
                let mut state = lock(&self.state);
                let closing = numbers(rest).filter(|number| state.waiting.contains_key(number));
                let closing: Vec<u64> = closing.collect();
                state.closing.extend(closing);
            }
            Some((&GOES, rest)) => {
                // One that nothing of the kernel's looked at rests already.
                let is_shown = |number: &u64| self.right.has(number & !(UNUSED | RESTS));
                let (known, rest): (Vec<u64>, Vec<u64>) =
                    numbers(rest).partition(|number| number & RESTS == 0 || is_shown(number));
                let rest: Vec<u64> = rest
                    .iter()
                    .map(|it| it & !(UNUSED | RESTS) | LEFT)
                    .collect();
                if !rest.is_empty() {
                    self.say(&rest);
                }
                {
                    let mut state = lock(&self.state);
                    let resting = known.iter().filter(|&number| number & RESTS != 0);
                    state
                        .resting
                        .extend(resting.map(|number| number & !(UNUSED | RESTS)));
                    state
                        .goes
                        .extend(known.iter().map(|number| number & !RESTS));
                }
                return self.tell(PieceNews::Goes);
            }
            Some((&ROOM, rest)) if rest.len() == 16 => {
                let mut both = numbers(rest);
                let (number, made) = (both.next().unwrap_or(0), both.next());
                if !self.rooms.answered(number, made == Some(1)) {
                    return;
                }
            }
            _ => return,
        }
        self.tell(PieceNews::Came);
    }

    fn tell(&self, what: PieceNews) {
        if let Some(news) = self.news.get() {
            news(what);
        }
    }

    pub(super) fn goes(&self, into: &mut [u64]) -> usize {
        let mut state = lock(&self.state);
        let count = into.len().min(state.goes.len());
        for (to, piece) in into.iter_mut().zip(state.goes.drain(..count)) {
            // Before the kernel looks who uses it: whoever it does not find then finds this.
            self.leaving.set(piece & !UNUSED, true);
            *to = piece;
        }
        count
    }

    pub(super) fn left(&self, piece: u64, gone: bool) {
        let (gone, rests) = {
            let mut state = lock(&self.state);
            let rests = state.resting.remove(&piece);
            // Who looked for it since the kernel was told may read it now, and who asked for it waits for it.
            let is_wanted = !self.leaving.has(piece)
                || state.compared.contains_key(&piece)
                || state.asked.contains(&piece);
            let gone = gone && !is_wanted;
            // Before it is said, so that whoever reads it from now on asks for it anew.
            if gone && !rests {
                self.here.set(piece, false);
            }
            if gone {
                self.right.set(piece, false);
            }
            self.leaving.set(piece, false);
            (gone, rests)
        };
        self.say(&[piece | if gone && !rests { LEFT } else { STAYS }]);
    }

    pub(super) fn used(&self, piece: u64, ends: bool) {
        let used = {
            let used = &mut lock(&self.state).used;
            used.push(piece | USED);
            match ends || used.len() == USES {
                true => std::mem::take(used),
                false => return,
            }
        };
        self.say(&used);
    }

    /// A program waits for one of [`AWAY`], as [`WAITS_BEGINS`] and the others say. Whether it is to end.
    pub(super) fn waits(&self, number: u64, seen: u64, how: u64, name: &[u8]) -> bool {
        let (told, closes) = {
            let mut state = lock(&self.state);
            let threads = state.waiting.entry(number).or_insert(0);
            let told = if how & WAITS_BEGINS != 0 {
                *threads += 1;
                *threads == 1
            } else if how & WAITS_ENDS != 0 {
                *threads = threads.saturating_sub(1);
                *threads == 0
            } else {
                false
            };
            if *threads == 0 {
                state.waiting.remove(&number);
                state.closing.remove(&number);
            }
            (told, state.closing.contains(&number))
        };
        if told {
            let mut whole = [0; WAITS_NAME];
            let length = name.len().min(WAITS_NAME);
            whole[..length].copy_from_slice(&name[..length]);
            let mut said = vec![WAITS | how, number, seen];
            said.extend(numbers(&whole));
            self.say(&said);
        }
        closes
    }

    pub(super) fn volume(&self) -> Option<u64> {
        self.volume
    }

    /// Asks for room. False when nobody is there who could make some.
    fn want_room(&self, number: u64, bytes: u64) -> bool {
        let mut wants = lock(&self.wants);
        let asked = bytes_of(&[number | FULL, bytes]);
        (wants.as_mut()).is_some_and(|link| link.wants.send(&asked, None).is_ok())
    }

    /// How many bytes go at once when the volume is full: of the pieces that are there and not kept, those that
    /// nothing of this kernel's has looked at.
    pub(super) fn spare(&self) -> u64 {
        let count = pieces::count(self.length);
        let half = count.div_ceil(8) as usize;
        let mut note = vec![0; 2 * half + 1];
        let read = self.note.as_ref().map(|file| read_all(file, 0, &mut note));
        if !matches!(read, Some(Ok(()))) || lock(&self.wants).is_none() {
            return 0;
        }
        if note.pop() != Some(0) {
            // All of them are kept.
            return 0;
        }
        let (here, kept) = note.split_at(half);
        let (here, kept) = (Here::from(here.to_vec()), Here::from(kept.to_vec()));
        let spare = (0..count).filter(|&piece| here.has(piece) && !kept.has(piece));
        let spare = spare.filter(|&piece| !self.right.has(piece));
        let places = spare.map(|piece| pieces::place(piece, self.length));
        places.map(|place| place.end - place.start).sum()
    }

    /// Says something that nobody waits for here. When the program is not there it does not matter.
    fn say(&self, numbers: &[u64]) {
        if let Some(link) = lock(&self.wants).as_mut() {
            let _ = link.wants.send(&bytes_of(numbers), None);
        }
    }

    /// The connection `number` ended: what was asked for over it never comes.
    fn is_alone(&self, number: u64) {
        {
            let mut wants = lock(&self.wants);
            if wants.as_ref().is_some_and(|link| link.number != number) {
                return;
            }
            // Dropped with the lock held: who asks next begins anew, and only after this.
            *wants = None;
            let mut state = lock(&self.state);
            for piece in std::mem::take(&mut state.asked) {
                state.fail(piece, errno::EIO);
            }
        }
        self.rooms.without(self);
        self.tell(PieceNews::Came);
    }

    /// Somebody looks for a piece. If it is to go it stays. If it went, that is known when this returns.
    fn stays(&self, piece: u64) {
        if self.leaving.has(piece) {
            let _state = lock(&self.state);
            self.leaving.set(piece, false);
        }
    }

    /// The piece is about to be compared with the list, and stays until [`Coming::compared`]. False when it is not
    /// there.
    fn compares(&self, piece: u64) -> bool {
        let mut state = lock(&self.state);
        let is_here = self.here.has(piece);
        if is_here {
            *state.compared.entry(piece).or_insert(0) += 1;
        }
        is_here
    }

    /// It was compared, and is what it should be or not.
    fn compared(&self, piece: u64, is_right: bool) {
        let mut state = lock(&self.state);
        if let Some(count) = state.compared.get_mut(&piece) {
            *count -= 1;
            if *count == 0 {
                state.compared.remove(&piece);
            }
        }
        if is_right {
            self.right.set(piece, true);
            state.wrong.remove(&piece);
        }
    }

    /// Whether all of the `length` bytes from `at` of `file` are there and right: `Some` with how many pieces
    /// were compared for it, or `None` when some are asked for now, and [`News`] says when to ask again.
    /// `asked` is 0 the first time and is given back as it was left: a piece that did not come since then
    /// is an error, and one that did not come before is asked for again. [`errno::EAGAIN`] is as `None`, where
    /// one of them cannot come now.
    pub(super) fn ready(
        self: &Arc<Self>,
        file: &File,
        at: u64,
        length: u64,
        asked: &mut u64,
    ) -> Result<Option<u64>, Errno> {
        let end = at.checked_add(length).filter(|end| *end <= self.length);
        let end = end.ok_or(errno::EINVAL)?;
        let (mut compared, mut missing) = (0, Vec::new());
        for piece in at / pieces::PIECE..end.div_ceil(pieces::PIECE) {
            self.stays(piece);
            if self.right.has(piece) {
                continue;
            }
            if self.compares(piece) {
                compared += 1;
                let is_right = self.is_right(file, piece);
                self.compared(piece, matches!(is_right, Ok(true)));
                if is_right.map_err(number_of)? {
                    continue;
                }
                // Once it comes anew. A disk that gives other bytes than were written to it has no end.
                if !lock(&self.state).wrong.insert(piece) {
                    lock(&self.state).wrong.remove(&piece);
                    self.here.set(piece, false);
                    self.want(&[piece | DOUBTED])?;
                    return Err(errno::EIO);
                }
                self.here.set(piece, false);
                missing.push(piece | DOUBTED);
            } else {
                missing.push(piece);
            }
        }
        if missing.is_empty() {
            return Ok(Some(compared));
        }
        let is_away = {
            let mut state = lock(&self.state);
            if *asked == 0 {
                *asked = state.failures + 1;
            }
            for piece in &missing {
                match state.failed.get(&(piece & !DOUBTED)) {
                    Some(&(number, why)) if number >= *asked => return Err(why),
                    _ => {}
                }
            }
            let mut wanted = missing.iter().map(|piece| piece & !DOUBTED);
            let is_away = wanted.any(|piece| state.away.contains(&piece));
            // One that came since it was looked for is there at the next look, for which it was told.
            missing.retain(|piece| {
                let number = piece & !DOUBTED;
                !self.here.has(number) && state.asked.insert(number)
            });
            is_away
        };
        self.want(&missing)?;
        match is_away {
            true => Err(errno::EAGAIN),
            false => Ok(None),
        }
    }

    /// Asks for pieces that are noted as asked for. When nobody is there to ask, they are not any more.
    fn want(self: &Arc<Self>, wanted: &[u64]) -> Result<(), Errno> {
        if wanted.is_empty() {
            return Ok(());
        }
        let bytes = bytes_of(wanted);
        let sent = self.joined().and_then(|()| {
            let mut wants = lock(&self.wants);
            let link = wants.as_mut().ok_or(errno::EIO)?;
            link.wants.send(&bytes, None).map_err(|_| errno::EIO)
        });
        sent.inspect_err(|&why| {
            {
                let mut state = lock(&self.state);
                for piece in wanted {
                    state.fail(piece & !DOUBTED, why);
                }
            }
            // Others may wait for what this one asked for.
            self.tell(PieceNews::Came);
        })
    }

    /// Has the connections, which a program that ended and came again needs anew.
    fn joined(self: &Arc<Self>) -> Result<(), Errno> {
        if lock(&self.wants).is_some() {
            return Ok(());
        }
        let (link, known, here) = join(&self.connect, &self.folder, &self.path)?;
        if known != self.known {
            return Err(errno::EIO);
        }
        self.follow(link, &here)
    }

    fn is_right(&self, file: &File, piece: u64) -> io::Result<bool> {
        let place = pieces::place(piece, self.length);
        let mut bytes = vec![0; (place.end - place.start) as usize];
        read_all(file, place.start, &mut bytes)?;
        let mut sum = [0; 32];
        read_all(&self.sums, HEAD as u64 + piece * 32, &mut sum)?;
        Ok(Sha256::digest(&bytes)[..] == sum[..])
    }
}

impl Drop for Coming {
    /// The file is closed: what programs used of it is told now.
    fn drop(&mut self) {
        let used = std::mem::take(&mut lock(&self.state).used);
        if !used.is_empty() {
            self.say(&used);
        }
    }
}

fn bytes_of(numbers: &[u64]) -> Vec<u8> {
    numbers
        .iter()
        .flat_map(|number| number.to_le_bytes())
        .collect()
}

fn read_all(file: &File, at: u64, into: &mut [u8]) -> io::Result<()> {
    let mut done = 0;
    while done < into.len() {
        match host::read_at(file, at + done as u64, &mut into[done..]) {
            Ok(0) => return Err(ErrorKind::UnexpectedEof.into()),
            Ok(read) => done += read,
            Err(why) if why.kind() == ErrorKind::Interrupted => {}
            Err(why) => return Err(why),
        }
    }
    Ok(())
}

struct Joined {
    reader: u64,
    news: Passing,
    wants: Passing,
}

/// Begins the two connections for a file: with them come the SHA-256 of its list and what is there.
fn join(connect: &Connect, folder: &str, path: &str) -> Result<(Joined, Sum, Here), Errno> {
    let begun = || -> io::Result<(Joined, Sum, Here)> {
        let reader = READERS.fetch_add(1, Ordering::Relaxed);
        let mut news = connect.begin()?;
        news.send(&about(NEWS, reader, folder, path), None)?;
        let (told, _) = news.receive()?.ok_or(ErrorKind::UnexpectedEof)?;
        let (known, here) = told.split_first_chunk().ok_or(ErrorKind::NotFound)?;
        let mut wants = connect.begin()?;
        wants.send(&about(WANTS, reader, folder, path), None)?;
        let joined = Joined {
            reader,
            news,
            wants,
        };
        Ok((joined, *known, Here::from(here.to_vec())))
    };
    begun().map_err(|_| errno::EIO)
}

/// Has the host call `tell` with whether the computer has a connection to the rest of the world: once as it is
/// now, and each time it is another, on any thread, until what this gives is dropped, which waits for a call
/// under way. The host calls because something happened, and never on a timer.
pub type Reconnects =
    Box<dyn Fn(Box<dyn Fn(bool) + Send + Sync>) -> io::Result<Box<dyn Send>> + Send + Sync>;

/// Has the pieces of a file brought when the kernel's process wants them, in the program that has the
/// file. It is the only one that writes it.
///
/// A piece that nobody can be asked for, as the computer has no connection
/// ([`ErrorKind::NetworkUnreachable`]), is no error: whoever wants it goes on waiting, and it is asked for
/// again when the host says that the connection is another ([`Bringing::with_connection`]), when another
/// piece comes, and when the user says so ([`Bringing::try_again`]).
///
/// The programs that wait so long are told of ([`Bringing::on_waits`]) once the host says that there is no
/// connection, or the piece did not come at a second try though there is one: then only the server is away. A
/// connection that was cut for a moment is neither.
pub struct Bringing {
    pieces: Arc<Pieces>,
    from: Arc<dyn Bytes>,
    reconnects: Option<Reconnects>,
    state: Mutex<Brings>,
    /// Held by who has pieces go: one at a time.
    leaves: Mutex<()>,
    on_used: OnceLock<Uses>,
    on_full: OnceLock<Room>,
    on_waits: OnceLock<Waiting>,
    on_came: OnceLock<Came>,
    on_stream: OnceLock<Streams>,
    /// A piece came, or does not come any more.
    moved: Condvar,
}

/// Hears how each answer of the server's went.
type Streams = Box<dyn Fn(&Went) + Send + Sync>;

/// Hears that some pieces came.
type Came = Box<dyn Fn() + Send + Sync>;

/// Hears of the programs that wait for a connection.
type Waiting = Box<dyn Fn(Waits) + Send + Sync>;
/// Hears which pieces programs used.
type Uses = Box<dyn Fn(&[u64]) + Send + Sync>;
/// Makes so many bytes of room on the host's disk, and says whether it made any.
type Room = Box<dyn Fn(u64) -> bool + Send + Sync>;

/// How many pieces may come before one that somebody waits for: 4 MiB. A server far away takes a third of a second
/// to answer another question, in which it could have sent about so much.
const SOON: usize = 64;

/// A file of at most so many pieces comes whole: 256 KiB, as text and what Python and Perl make of it mostly have.
const SMALL: u64 = 4;

/// How many of the pieces that nobody waits for come at a time, before it is told that they did.
const TOGETHER: usize = 256;

/// How much room is asked for where a write of the guest's found none.
const SOME_ROOM: u64 = 64 << 20;

/// Pieces that the kernel is asked to let go of.
struct Going {
    /// The kernel's process that was asked, and those of which it said nothing yet.
    reader: u64,
    left: BTreeSet<u64>,
    /// Those of them that were to be told as there since. The kernel hears that only if they stay: it may have let
    /// go of one already, and would read what is not there any more.
    held: BTreeSet<u64>,
    /// They stay on the disk, and `gone` are those that were not shown.
    rests: bool,
    also_kept: bool,
    gone: Vec<u64>,
    failed: Option<io::Error>,
    /// Dropped when each has its answer, or when nobody is there any more to give one.
    over: Sender<()>,
}

#[derive(Default)]
struct Brings {
    /// Who is told of what comes, by the number each chose.
    readers: HashMap<u64, Sender<Vec<u8>>>,
    /// The pieces that somebody asked for, until they came or failed, and those of them nobody gets yet.
    asked: BTreeSet<u64>,
    waiting: Vec<u64>,
    getting: usize,
    /// Those that wait for a connection, which are asked for as well.
    away: BTreeSet<u64>,
    /// The pieces that come though nobody waits for them, until they came or did not, and those of them
    /// that were not asked for yet, those that belong together in one. One thread gets them, over one
    /// connection, while nobody waits for another.
    more: BTreeSet<u64>,
    queue: VecDeque<Vec<u64>>,
    is_queued: bool,
    /// What comes now: one for each question to the server, which has an answer that may be long.
    streams: Vec<Stream>,
    last_stream: u64,
    /// Somebody waited for a piece, and no program ended since: more is likely to be read soon.
    is_read: bool,
    /// None is to come yet ([`Bringing::hold_more`]).
    holds: bool,
    /// Since then nobody could be reached, and does not wait for it; and whether somebody did without a piece.
    is_cut: bool,
    lacks: bool,
    /// Those of which nobody waits for any, and that come once there is a connection.
    later: BTreeSet<u64>,
    going: Option<Going>,
    /// The host's word on the connection, while some wait for it. It is followed from when `follow` has a number, which
    /// is before the host said that it does.
    follows: Option<Box<dyn Send>>,
    follow: Option<u64>,
    last_follow: u64,
    /// What the host said last, since it is followed.
    connected: Option<bool>,
    /// Those that did not come though there is a connection, and were asked for again since it is there.
    tried: BTreeSet<u64>,
    /// The programs that wait for one of `away`, by the kernel's numbers of them.
    waiters: HashSet<u64>,
    /// The file is another's by now.
    is_over: bool,
}

/// What one answer of the server's brings.
struct Stream {
    number: u64,
    /// The pieces that did not come yet, in the order in which they do.
    left: VecDeque<u64>,
    /// Those of them that somebody waits for.
    waited: BTreeSet<u64>,
    /// Somebody waits for something else: it ends once nobody waits for any of these, and the rest comes later.
    yields: bool,
}

/// What became of the pieces of a [`Stream`] that did not come.
#[derive(Default)]
struct NotCome {
    /// Those that somebody waits for here.
    waited: BTreeSet<u64>,
    /// Nobody could be asked for them.
    away: Vec<u64>,
    /// The disk has no room.
    full: Vec<u64>,
    /// They were left for others.
    left: Vec<u64>,
    failed: Vec<(u64, Errno, String)>,
}

/// How a [`Stream`] went, for who looks for what a user waits for ([`Bringing::on_stream`]).
#[derive(Debug, Clone, Copy)]
pub struct Went {
    /// The first piece that somebody waited for as it began, how many those were, and how many were to come in all.
    pub first_waited: Option<u64>,
    pub waited: usize,
    pub pieces: usize,
    /// How many of them came, and how many that somebody began to wait for on the way.
    pub came: usize,
    pub joined: usize,
    /// How many others came at the same time as it began.
    pub beside: usize,
    /// From the question to the first piece, to the last that somebody waited for, and to the end.
    pub first: Duration,
    pub answered: Duration,
    pub whole: Duration,
    /// How long it took of that to compare the pieces and to write them.
    pub put: Duration,
}

impl Brings {
    /// Whether to have something come that nobody waits for.
    fn may_have_more(&self) -> bool {
        self.getting == 0 && !self.holds && !self.is_over && !self.queue.is_empty()
    }

    /// Whether a piece is to come. One that waited for a connection and is asked for again is in nobody's hands for a
    /// moment: noted as asked for, and not got yet.
    fn is_wanted(&self) -> bool {
        !self.asked.is_empty() || !self.queue.is_empty()
    }

    /// Has `these`, of which nobody asked for any, come once nobody waits for another.
    fn queue_up(&mut self, these: impl Iterator<Item = u64>) {
        let these: Vec<u64> = these.filter(|&piece| self.more.insert(piece)).collect();
        if !these.is_empty() {
            // What was read last is likely to be read on.
            self.queue.push_front(these);
        }
    }

    /// The host is not followed any more: what it said does not count later.
    fn follow_no_more(&mut self) -> Option<Box<dyn Send>> {
        self.follow = None;
        self.connected = None;
        self.tried.clear();
        self.follows.take()
    }

    /// Somebody waits for `piece`. `None` when it is not on its way. Else whether it is there about as soon as it
    /// would be if it was asked for by itself, and then its stream brings it for them.
    fn joins(&mut self, piece: u64) -> Option<bool> {
        let behind = |stream: &Stream| stream.left.iter().position(|one| *one == piece);
        let found = self.streams.iter_mut();
        let found = found.filter_map(|one| Some((behind(one)?, one)));
        let (behind, stream) = found.min_by_key(|(behind, _)| *behind)?;
        let is_soon = behind < SOON;
        if is_soon {
            stream.waited.insert(piece);
        }
        Some(is_soon)
    }

    fn stream(&mut self, number: u64) -> Option<&mut Stream> {
        self.streams.iter_mut().find(|one| one.number == number)
    }
}

impl fmt::Debug for Bringing {
    /// What is on its way and what waits, for who looks for why something does not come.
    fn fmt(&self, to: &mut fmt::Formatter<'_>) -> fmt::Result {
        let state = lock(&self.state);
        let streams = state.streams.iter();
        let streams = streams.map(|it| (it.number, it.left.len(), &it.waited, it.yields));
        to.debug_struct("Bringing")
            .field("here", &self.pieces.here().count())
            .field("asked", &state.asked)
            .field("getting", &state.getting)
            .field("waiting", &state.waiting)
            .field("streams", &streams.collect::<Vec<_>>())
            .field("away", &state.away)
            .field("later", &state.later)
            .field("more", &state.more.len())
            .field(
                "queue",
                &state.queue.iter().map(Vec::len).collect::<Vec<_>>(),
            )
            .field("is_queued", &state.is_queued)
            .field("holds", &state.holds)
            .field("follow", &(state.follow, state.follows.is_some()))
            .field("connected", &state.connected)
            .field("tried", &state.tried)
            .field("readers", &state.readers.len())
            .field("is_over", &state.is_over)
            .finish()
    }
}

impl Bringing {
    /// `pieces` come from `from` as they are wanted.
    pub fn new(pieces: Arc<Pieces>, from: Arc<dyn Bytes>) -> Arc<Self> {
        Arc::new(Self {
            pieces,
            from,
            reconnects: None,
            state: Mutex::default(),
            leaves: Mutex::default(),
            on_used: OnceLock::new(),
            on_full: OnceLock::new(),
            on_waits: OnceLock::new(),
            on_came: OnceLock::new(),
            on_stream: OnceLock::new(),
            moved: Condvar::new(),
        })
    }

    /// As [`Bringing::new`], where pieces wait for a connection that is not there. Without this they do
    /// not come then, which is an error for who wants them.
    pub fn with_connection(
        pieces: Arc<Pieces>,
        from: Arc<dyn Bytes>,
        reconnects: Reconnects,
    ) -> Arc<Self> {
        Arc::new(Self {
            pieces,
            from,
            reconnects: Some(reconnects),
            state: Mutex::default(),
            leaves: Mutex::default(),
            on_used: OnceLock::new(),
            on_full: OnceLock::new(),
            on_waits: OnceLock::new(),
            on_came: OnceLock::new(),
            on_stream: OnceLock::new(),
            moved: Condvar::new(),
        })
    }

    /// Nobody reads the file any more, and nothing has it open when this returns. What is still on its way is
    /// not put in.
    fn end(&self) {
        self.nobody_waits();
        let follows = {
            let mut state = lock(&self.state);
            state.is_over = true;
            state.readers.clear();
            state.waiting.clear();
            state.queue.clear();
            state.later.clear();
            state.away.clear();
            state.going = None;
            state.follow_no_more()
        };
        self.moved.notify_all();
        drop(follows);
        self.from.close();
        self.pieces.close();
    }

    /// Has `tell` called with the pieces that programs used, as they end or once many were. Said once.
    pub fn on_used(&self, tell: impl Fn(&[u64]) + Send + Sync + 'static) {
        let _ = self.on_used.set(Box::new(tell));
    }

    /// Has `make` called when the host's disk is full, on a thread that may wait for [`Bringing::leave`]. Said
    /// once.
    pub fn on_full(&self, make: impl Fn(u64) -> bool + Send + Sync + 'static) {
        let _ = self.on_full.set(Box::new(make));
    }

    /// Has `tell` called as a program begins to wait for a piece that cannot come now, and as it no longer does.
    /// Said once.
    pub fn on_waits(&self, tell: impl Fn(Waits) + Send + Sync + 'static) {
        let _ = self.on_waits.set(Box::new(tell));
    }

    /// Has `tell` called once some pieces came, and not for each. Said once.
    pub fn on_came(&self, tell: impl Fn() + Send + Sync + 'static) {
        let _ = self.on_came.set(Box::new(tell));
    }

    /// Has `tell` called with how each question went, for who looks for what a user waits for. Said once.
    pub fn on_stream(&self, tell: impl Fn(&Went) + Send + Sync + 'static) {
        let _ = self.on_stream.set(Box::new(tell));
    }

    fn tell_came(&self) {
        if let Some(tell) = self.on_came.get() {
            tell();
        }
    }

    /// Has the guest end a program that waits, by the number in [`Waiter`].
    pub fn close(&self, waiter: u64) {
        self.say([&[CLOSES][..], &waiter.to_le_bytes()].concat());
    }

    /// Has `these` there when it returns, on the caller's thread. A program that wants one meanwhile has it
    /// too. An error is of the first that did not come.
    pub fn get_now(self: &Arc<Self>, these: &[u64]) -> io::Result<()> {
        let mut failed = None;
        self.pieces
            .bring(these, &*self.from, &mut |piece, came| match came {
                Ok(()) => self.came(piece),
                Err(why) if failed.is_none() => {
                    failed = Some(io::Error::new(why.kind(), why.to_string()));
                }
                Err(_) => {}
            });
        self.rest();
        failed.map_or(Ok(()), Err)
    }

    /// Lets go of those of `these` that are there, and gives which went, once the host has their room back.
    /// The kernel takes each from every program first. One that somebody uses at that moment stays.
    ///
    /// With `unused` one stays as well that a program has in its memory or that is kept ([`Pieces::keep`]).
    /// Without it such a program has it come anew when it goes on.
    pub fn leave(&self, these: &[u64], unused: bool) -> io::Result<Vec<u64>> {
        self.go(these, unused, false)
    }

    /// Those of `these` that the kernel looked at since it has the file open. All stay on the disk, but the kernel
    /// shows those no more that no program has in its memory: when somebody reads one after this it is told as a
    /// use ([`Bringing::on_used`]).
    pub fn rest_all(&self, these: &[u64]) -> io::Result<BTreeSet<u64>> {
        let unshown: BTreeSet<u64> = self.go(these, true, true)?.into_iter().collect();
        let here = self.pieces.here();
        let shown = these.iter().copied();
        let shown = shown.filter(|piece| here.has(*piece) && !unshown.contains(piece));
        Ok(shown.collect())
    }

    fn go(&self, these: &[u64], unused: bool, rests: bool) -> io::Result<Vec<u64>> {
        let _one = lock(&self.leaves);
        if !rests {
            // Nor do those come that nobody waits for.
            let going: HashSet<u64> = these.iter().copied().collect();
            let mut state = lock(&self.state);
            for some in &mut state.queue {
                some.retain(|piece| !going.contains(piece));
            }
            state.queue.retain(|some| !some.is_empty());
            state.later.retain(|piece| !going.contains(piece));
            state.more.retain(|piece| !going.contains(piece));
            drop(state);
            self.moved.notify_all();
        }
        let mut gone = Vec::new();
        // Those that stay had their answer.
        let mut answered = BTreeSet::new();
        loop {
            let over = {
                let mut state = lock(&self.state);
                if state.is_over {
                    return Err(ErrorKind::BrokenPipe.into());
                }
                let here = self.pieces.here();
                let kept = self.pieces.kept();
                let left: BTreeSet<u64> = (these.iter().copied())
                    .filter(|&piece| here.has(piece) && !(unused && kept.has(piece)))
                    .filter(|piece| !answered.contains(piece))
                    .collect();
                match state.readers.len() {
                    // No kernel has the file open. One that opens it now waits to hear what is there.
                    0 if rests => {
                        gone.extend(left);
                        return Ok(gone);
                    }
                    0 => {
                        for piece in left {
                            if self.pieces.let_go(piece, !unused)? {
                                gone.push(piece);
                            }
                        }
                        return Ok(gone);
                    }
                    1 if left.is_empty() => return Ok(gone),
                    1 => {}
                    // Each would have to let go of it.
                    _ => return Err(ErrorKind::ResourceBusy.into()),
                }
                let mark = if unused { UNUSED } else { 0 } | if rests { RESTS } else { 0 };
                answered.extend(&left);
                let numbers: Vec<u64> = left.iter().map(|piece| piece | mark).collect();
                let (tell, over) = channel();
                state.going = Some(Going {
                    reader: state.readers.keys().next().copied().unwrap_or(0),
                    left,
                    held: BTreeSet::new(),
                    rests,
                    also_kept: !unused,
                    gone: Vec::new(),
                    failed: None,
                    over: tell,
                });
                let said = [&[GOES][..], &bytes_of(&numbers)].concat();
                state
                    .readers
                    .retain(|_, reader| reader.send(said.clone()).is_ok());
                over
            };
            // It ends with what tells of it.
            let _ = over.recv();
            let going = {
                let mut state = lock(&self.state);
                let going = state.going.take();
                // Whoever was asked is gone, and another may wait for these.
                for &piece in going.iter().flat_map(|going| &going.held) {
                    self.say_came(&mut state, piece);
                }
                going
            };
            let Some(mut going) = going else {
                return Err(ErrorKind::BrokenPipe.into());
            };
            gone.append(&mut going.gone);
            if let Some(why) = going.failed {
                return Err(why);
            }
            if going.left.is_empty() {
                return Ok(gone);
            }
            answered.retain(|piece| !going.left.contains(piece));
            // The kernel's process went before it answered: what is left may go without it.
        }
    }

    /// What the kernel's process says of a piece that is to go.
    fn left(&self, reader: u64, piece: u64, is_let_go: bool) {
        let mut state = lock(&self.state);
        let Some(going) = state.going.as_mut() else {
            return;
        };
        if going.reader != reader || !going.left.remove(&piece) {
            return;
        }
        let is_held = going.held.remove(&piece);
        if is_let_go && going.rests {
            going.gone.push(piece);
        } else if is_let_go {
            match self.pieces.let_go(piece, going.also_kept) {
                Ok(true) => going.gone.push(piece),
                Ok(false) => {}
                Err(why) => going.failed = Some(why),
            }
        }
        if going.left.is_empty() {
            let _ = going.over.send(());
        }
        if is_held {
            self.say_came(&mut state, piece);
        }
    }

    /// A reader went.
    fn without(&self, reader: u64) {
        let mut state = lock(&self.state);
        state.readers.remove(&reader);
        if let Some(going) = state.going.as_ref().filter(|going| going.reader == reader) {
            let _ = going.over.send(());
        }
        let is_last = state.readers.is_empty();
        drop(state);
        if is_last {
            self.nobody_waits();
        }
    }

    /// The kernel's process is gone, with every program.
    fn nobody_waits(&self) {
        let waiters = std::mem::take(&mut lock(&self.state).waiters);
        for one in waiters {
            self.tell_waits(Waits::Ends(one));
        }
    }

    fn tell_waits(&self, what: Waits) {
        if let Some(tell) = self.on_waits.get() {
            tell(what);
        }
    }

    /// What the kernel's process says with [`WAITS`].
    fn waits(&self, how: u64, said: &[u8]) {
        let mut both = numbers(said);
        let (Some(number), Some(seen)) = (both.next(), both.next()) else {
            return;
        };
        if how & WAITS_ENDS != 0 {
            if lock(&self.state).waiters.remove(&number) {
                self.tell_waits(Waits::Ends(number));
            }
            return;
        }
        if !lock(&self.state).waiters.insert(number) {
            return;
        }
        let name = said[16..].split(|byte| *byte == 0).next();
        self.tell_waits(Waits::Begins(Waiter {
            number,
            seen,
            at_terminal: how & WAITS_AT_TERMINAL != 0,
            name: String::from_utf8_lossy(name.unwrap_or_default()).into_owned(),
        }));
    }

    /// The file that comes.
    pub fn pieces(&self) -> &Pieces {
        &self.pieces
    }

    /// How many pieces wait for a connection now.
    pub fn away(&self) -> usize {
        lock(&self.state).away.len()
    }

    /// Whether nothing is on its way, nor waits for that.
    pub fn is_idle(&self) -> bool {
        let state = lock(&self.state);
        let is_quiet = state.getting == 0 && !state.is_queued && !state.is_wanted();
        is_quiet && state.later.is_empty() && state.away.is_empty()
    }

    /// Asks again for the pieces that wait for a connection, and has those come that were on their way as it
    /// went.
    pub fn try_again(self: &Arc<Self>) {
        let these = {
            let mut state = lock(&self.state);
            let later = std::mem::take(&mut state.later);
            state.queue_up(later.into_iter());
            std::mem::take(&mut state.away)
        };
        self.start(these.into_iter().collect());
        self.go_on();
    }

    /// `these` wait until the computer has a connection.
    fn wait_for_connection(self: &Arc<Self>, these: &[u64], reconnects: &Reconnects) {
        let again = {
            let mut state = lock(&self.state);
            if state.is_over {
                return;
            }
            state.away.extend(these);
            let mut again = Vec::new();
            if state.connected == Some(true) {
                // It may have been cut for a moment only. So each is asked for a second time.
                again.extend(these.iter().filter(|&&piece| state.tried.insert(piece)));
                state.away.retain(|piece| !again.contains(piece));
            }
            again
        };
        // Nobody else has these now.
        self.start(again);
        if !self.follow_connection(reconnects) {
            // What the host said before these were noted counts for them too.
            self.say_away();
        }
    }

    /// Tells the kernel of those that wait, once it is known that they cannot come now.
    fn say_away(&self) {
        let (away, has_waiters) = {
            let state = lock(&self.state);
            let is_known = |piece: &&u64| match state.connected {
                Some(true) => state.tried.contains(piece),
                Some(false) => true,
                None => false,
            };
            let away: Vec<u64> = state.away.iter().filter(is_known).copied().collect();
            (away, !state.waiters.is_empty())
        };
        if away.is_empty() {
            return;
        }
        if lock(&self.state).holds {
            lock(&self.state).away.retain(|piece| !away.contains(piece));
            return self.do_without(&away);
        }
        self.say([&[AWAY][..], &bytes_of(&away)].concat());
        if has_waiters {
            self.tell_waits(Waits::StillAway);
        }
    }

    /// The host says whether the computer has a connection, to who follows it by this number.
    fn is_connected(self: &Arc<Self>, follow: u64, is_so: bool) {
        {
            let mut state = lock(&self.state);
            // Who followed before says nothing that counts. Whoever follows since is told how it is now, and of each
            // change after that, so no last word is passed over here.
            if state.follow != Some(follow) {
                return;
            }
            state.connected = Some(is_so);
            state.is_cut &= !is_so;
            state.tried = match is_so {
                true => state.away.clone(),
                false => BTreeSet::new(),
            };
        }
        match is_so {
            true => self.try_again(),
            // One that went is nothing to ask over.
            false => self.say_away(),
        }
    }

    /// Has the host say when the computer may have a connection again. False when it does already, though it may not
    /// have said anything yet.
    fn follow_connection(self: &Arc<Self>, reconnects: &Reconnects) -> bool {
        let follow = {
            let mut state = lock(&self.state);
            if state.is_over || state.follow.is_some() {
                return false;
            }
            state.last_follow += 1;
            state.follow = Some(state.last_follow);
            state.last_follow
        };
        // The host says at once how it is now: what came back since the piece was asked for counts too.
        let of = Arc::downgrade(self);
        let told = reconnects(Box::new(move |is_so| {
            if let Some(of) = of.upgrade() {
                of.is_connected(follow, is_so);
            }
        }));
        match told {
            Ok(follows) => {
                let mut state = lock(&self.state);
                let over = match state.follow == Some(follow) {
                    true => state.follows.replace(follows),
                    false => Some(follows),
                };
                drop(state);
                drop(over);
            }
            Err(why) => {
                eprintln!("nobody says when the connection is back: {why}");
                let away = {
                    let mut state = lock(&self.state);
                    state.follow_no_more();
                    state.later.clear();
                    std::mem::take(&mut state.away)
                };
                away.iter()
                    .for_each(|&piece| self.failed(piece, errno::EIO));
                self.moved.notify_all();
            }
        }
        true
    }

    /// The host is no longer asked for its word on the connection when nothing waits for it.
    fn rest(&self) {
        let (rests, over) = {
            let mut state = lock(&self.state);
            // As the guest starts the next is wanted at once.
            let rests = state.getting == 0 && !state.is_queued && !state.holds;
            let waits = state.is_wanted() || !state.later.is_empty();
            // While it is only about to be followed, somebody still gets some.
            let over = match !waits && rests && state.follows.is_some() {
                true => state.follow_no_more(),
                false => None,
            };
            (rests, over)
        };
        if rests {
            self.let_source_rest();
            self.tell_came();
        }
        // Without the lock: it waits for a call of the host's, which may want it.
        drop(over);
    }

    /// The connections to where the pieces come from end once nobody gets any, and the program that did ended. Until
    /// then it asks for one after the other, and each would begin with a new connection.
    fn let_source_rest(&self) {
        let rests = {
            let state = lock(&self.state);
            let nobody_gets = state.getting == 0 && !state.is_queued && !state.is_wanted();
            nobody_gets && !state.holds && !state.is_read
        };
        if rests {
            self.from.rest();
        }
    }

    /// Tells a reader what is there and what comes, on the caller's thread, until the reader's other
    /// connection ends.
    pub(super) fn tell(&self, reader: u64, connection: &mut Passing) -> io::Result<()> {
        let (to, told) = channel();
        let here = {
            let mut state = lock(&self.state);
            if state.is_over {
                return Ok(());
            }
            // In one with what is there: what comes after that is told after it.
            state.readers.insert(reader, to);
            let mut here = self.pieces.here();
            // Another kernel's process may have let go of these. Who wants one of them asks for it.
            for &piece in state.going.iter().flat_map(|going| &going.left) {
                here.set(piece, false);
            }
            here
        };
        let known = self.pieces.sum();
        let first = [&known[..], here.bytes()].concat();
        let said = connection.send(&first, None);
        let done = said.and_then(|()| {
            told.into_iter()
                .try_for_each(|one| connection.send(&one, None))
        });
        self.without(reader);
        done
    }

    /// Hears what a reader wants, on the caller's thread, until the connection ends. The other end is not
    /// trusted: what is no piece of the file is passed over.
    pub(super) fn hear(self: &Arc<Self>, reader: u64, connection: &mut Passing) -> io::Result<()> {
        let heard = loop {
            match connection.receive() {
                Ok(Some((said, _))) => self.heard(reader, &said),
                Ok(None) => break Ok(()),
                Err(why) => break Err(why),
            }
        };
        self.without(reader);
        heard
    }

    /// Makes some room for the guest, which waits for the answer. This thread hears what the kernel says, which
    /// that waits for.
    fn is_full(self: &Arc<Self>, number: u64, bytes: u64) {
        let of = Arc::clone(self);
        let begun = std::thread::Builder::new()
            .name("room".into())
            .spawn(move || {
                // Another write is likely to follow.
                let bytes = bytes.max(SOME_ROOM);
                let made = of.on_full.get().is_some_and(|make| make(bytes));
                of.say_room(number, made);
            });
        if let Err(why) = begun {
            eprintln!("no room is made on a full disk: {why}");
            self.say_room(number, false);
        }
    }

    fn say_room(&self, number: u64, made: bool) {
        self.say([&[ROOM][..], &bytes_of(&[number, made.into()])].concat());
    }

    fn heard(self: &Arc<Self>, reader: u64, said: &[u8]) {
        let mut both = numbers(said);
        let first = both.clone().next().unwrap_or(0);
        if first & WAITS != 0 && said.len() == 24 + WAITS_NAME {
            return self.waits(first & !WAITS, &said[8..]);
        }
        if let (16, Some(number), Some(bytes)) = (said.len(), both.next(), both.next()) {
            if number & FULL != 0 {
                return self.is_full(number & !FULL, bytes);
            }
        }
        let mut used = Vec::new();
        let mut wanted = Vec::new();
        for number in numbers(said) {
            let piece = number & !(DOUBTED | LEFT | STAYS | USED);
            match number & !piece {
                LEFT => self.left(reader, piece, true),
                STAYS => self.left(reader, piece, false),
                USED if piece < self.pieces.count() => used.push(piece),
                0 | DOUBTED => wanted.push(number),
                _ => {}
            }
        }
        // First what somebody waits for.
        self.want(wanted.into_iter());
        if used.is_empty() {
            return;
        }
        // It is told as a program ends.
        lock(&self.state).is_read = false;
        self.let_source_rest();
        if let Some(tell) = self.on_used.get() {
            tell(&used);
        }
    }

    fn say(&self, what: Vec<u8>) {
        let readers = &mut lock(&self.state).readers;
        readers.retain(|_, reader| reader.send(what.clone()).is_ok());
    }

    fn came(self: &Arc<Self>, piece: u64) {
        let is_gone = {
            let state = &mut *lock(&self.state);
            state.more.remove(&piece);
            for stream in &mut state.streams {
                stream.waited.remove(&piece);
            }
            // It may have been let go of since it was put in, and somebody have asked for it after that.
            let is_gone = !self.pieces.has(piece);
            if !is_gone {
                state.asked.remove(&piece);
                self.say_came(state, piece);
            }
            is_gone && state.asked.contains(&piece)
        };
        self.moved.notify_all();
        if is_gone {
            self.start(vec![piece]);
        }
    }

    /// Tells of a piece that is there, unless the kernel is to let go of it: then only once it said that it stays.
    fn say_came(&self, state: &mut Brings, piece: u64) {
        if !self.pieces.has(piece) {
            return;
        }
        match &mut state.going {
            Some(going) if going.left.contains(&piece) => drop(going.held.insert(piece)),
            _ => {
                let said = [&[CAME][..], &piece.to_le_bytes()].concat();
                (state.readers).retain(|_, reader| reader.send(said.clone()).is_ok());
            }
        }
    }

    fn failed(&self, piece: u64, why: Errno) {
        lock(&self.state).asked.remove(&piece);
        self.moved.notify_all();
        let numbers = [piece.to_le_bytes(), u64::from(why).to_le_bytes()].concat();
        self.say([&[FAILED][..], &numbers].concat());
    }

    fn want(self: &Arc<Self>, wanted: impl Iterator<Item = u64>) {
        let mut these = Vec::new();
        let mut is_beside = false;
        for piece in wanted {
            let number = piece & !DOUBTED;
            if number >= self.pieces.count() {
                continue;
            }
            if piece & DOUBTED != 0 && !matches!(self.pieces.check(number), Ok(true)) {
                // One that cannot be noted as gone is brought all the same.
                let _ = self.pieces.doubt(number);
            }
            if self.pieces.has(number) {
                self.came(number);
            } else {
                let mut state = lock(&self.state);
                if !state.asked.insert(number) {
                    continue;
                }
                let on_its_way = state.joins(number);
                is_beside |= on_its_way.is_some();
                if on_its_way != Some(true) {
                    these.push(number);
                }
            }
        }
        // What comes behind is likely to be read next when it has this one. It goes on beside it then. Else it is in
        // the way, unless little is left of it: to cut that off ends its connection, and a new one takes longer.
        if !these.is_empty() {
            let mut state = lock(&self.state);
            state.is_read = true;
            if !is_beside {
                let long = state.streams.iter_mut().filter(|it| it.left.len() > SOON);
                long.for_each(|stream| stream.yields = true);
            }
        }
        self.start(these);
    }

    /// Has `these`, which are noted as asked for, got.
    fn start(self: &Arc<Self>, mut these: Vec<u64>) {
        if these.is_empty() {
            return;
        }
        let does_without = {
            let state = lock(&self.state);
            state.holds && state.is_cut
        };
        if does_without {
            return self.do_without(&these);
        }
        {
            let mut state = lock(&self.state);
            if state.is_over {
                return;
            }
            if state.getting == MOST_AT_ONCE {
                // The first of those that is done goes on with all that wait then.
                state.waiting.extend(these);
                return;
            }
            state.getting += 1;
        }
        // There is a thread only while there is something to get, and one for these alone: what somebody
        // asked for together comes together, and waits for nothing that others asked for.
        let (of, mine) = (Arc::clone(self), these.clone());
        let begun = std::thread::Builder::new()
            .name("pieces to get".into())
            .spawn(move || of.get(mine));
        if begun.is_err() {
            {
                let mut state = lock(&self.state);
                state.getting -= 1;
                if state.getting == 0 {
                    these.append(&mut state.waiting);
                }
            }
            these
                .iter()
                .for_each(|&piece| self.failed(piece, errno::EIO));
        }
    }

    /// What is best had with `these`, which somebody waits for: more of their files, and once the guest started what
    /// is known to be read after them. It is one question with them, since a server far away answers one about as
    /// fast as it answers more. Nobody waits for it.
    ///
    /// A small file is read whole by whoever reads it. Of a long one, a program or a library, much is never read: as
    /// many more pieces come as are there of it already, so one of which most is read is there after a few questions,
    /// and one of which only the head is read stays a head.
    fn along(&self, these: &[u64]) -> Vec<u64> {
        let length = self.pieces.length();
        let here = self.pieces.here();
        let numbers =
            |part: &Range<u64>| part.start / pieces::PIECE..part.end.div_ceil(pieces::PIECE);
        let starts = lock(&self.state).holds;
        let (mut along, mut more) = (Vec::new(), Vec::new());
        for &piece in these {
            let part = pieces::place(piece, length);
            // Without the answer only the piece itself comes, and says why it does not.
            let Ok(files) = self.from.along(part.clone()) else {
                break;
            };
            for file in files {
                let all = numbers(&(file.start..file.end.min(length)));
                let was_read = all.clone().filter(|&one| here.has(one)).count();
                let most = match all.end - all.start <= SMALL {
                    true => SMALL as usize,
                    false => was_read.clamp(SMALL as usize - 1, SOON),
                };
                // Those behind it first.
                let behind = piece.max(all.start)..all.end;
                let before = (all.start..behind.start).rev();
                let missing = behind.chain(before);
                along.extend(
                    missing
                        .filter(|&one| one != piece && !here.has(one))
                        .take(most),
                );
            }
            match self.from.more(part) {
                Ok(_) if starts => {}
                Ok(parts) => more.extend(parts.iter().flat_map(numbers)),
                Err(why) => eprintln!("what is read after piece {piece} is not known: {why}"),
            }
        }
        // What is read next is likely to be behind this one in its file.
        if let Some(first) = these.first() {
            along.sort_by_key(|piece| (piece < first, *piece));
        }
        let state = &mut *lock(&self.state);
        let count = self.pieces.count();
        // What was left of it for others goes on with it.
        let (of_it, others): (VecDeque<_>, _) = (std::mem::take(&mut state.queue).into_iter())
            .partition(|some| some.iter().any(|piece| these.contains(piece)));
        state.queue = others;
        let mut seen: BTreeSet<u64> = (state.streams.iter())
            .flat_map(|stream| stream.left.iter().copied())
            .collect();
        let all = along
            .into_iter()
            .chain(more)
            .chain(of_it.into_iter().flatten());
        let all = all.filter(|&piece| piece < count && !here.has(piece));
        let all = all.filter(|piece| !state.asked.contains(piece));
        let all: Vec<u64> = all.filter(|&piece| seen.insert(piece)).collect();
        // Nor does it come by itself any more.
        for some in &mut state.queue {
            some.retain(|piece| !seen.contains(piece));
        }
        state.queue.retain(|some| !some.is_empty());
        state.more.extend(&all);
        all
    }

    /// Has `these` come after what somebody waits for, or once there is a connection. One that does not come for
    /// another reason is asked for again once somebody reads it.
    pub fn have(self: &Arc<Self>, these: impl Iterator<Item = u64>) {
        let count = self.pieces.count();
        {
            let mut state = lock(&self.state);
            let these = these.filter(|&piece| piece < count && !self.pieces.has(piece));
            let these: Vec<u64> = these.filter(|it| !state.asked.contains(it)).collect();
            state.queue_up(these.into_iter());
        }
        self.go_on();
    }

    /// Has nothing come that nobody waits for before [`Bringing::go_on_with_more`]: the guest starts, for which
    /// every piece is wanted at once. It reads a little of many packages then, and the rest of those does not come
    /// for that.
    ///
    /// Nor does anybody wait for a connection meanwhile. A piece that cannot come is an error at once, since a
    /// program that is held up holds up the start, which the guest gives up after a while. So one program fails
    /// and the guest starts. The piece comes once there is a connection.
    pub fn hold_more(&self) {
        let mut state = lock(&self.state);
        state.holds = true;
        state.is_cut = false;
        state.lacks = false;
    }

    /// The guest started: what nobody waits for may come from now on. Whether some program had to do without a
    /// piece.
    pub fn go_on_with_more(self: &Arc<Self>) -> bool {
        let (lacks, again) = {
            let mut state = lock(&self.state);
            state.holds = false;
            let lacks = std::mem::take(&mut state.lacks);
            // Whoever could not be reached then, over a connection that is there, is asked once more now.
            (lacks, lacks && state.connected == Some(true))
        };
        if again {
            self.try_again();
        }
        self.go_on();
        self.rest();
        lacks
    }

    /// These are read by who starts, and cannot come.
    fn do_without(&self, these: &[u64]) {
        {
            let state = &mut *lock(&self.state);
            state.is_cut = true;
            state.lacks = true;
            // Those that are to come anyway do so from there.
            let others = these.iter().filter(|piece| !state.more.contains(piece));
            state.later.extend(others);
        }
        these
            .iter()
            .for_each(|&piece| self.failed(piece, errno::EIO));
    }

    /// Has `these` come as [`Bringing::have`] does, and returns once they are there, however long that takes. An error
    /// says that one does not come.
    pub fn have_all(self: &Arc<Self>, these: &[u64]) -> io::Result<()> {
        self.have(these.iter().copied());
        let comes = |state: &mut Brings| {
            let mut left = these.iter().filter(|&&piece| !self.pieces.has(piece));
            let is_coming = |piece: &&u64| {
                let all = [&state.more, &state.asked, &state.later, &state.away];
                all.iter().any(|some| some.contains(piece))
            };
            !state.is_over && left.any(|piece| is_coming(&piece))
        };
        drop(self.moved.wait_while(lock(&self.state), comes));
        match these.iter().all(|&piece| self.pieces.has(piece)) {
            true => Ok(()),
            false => Err(io::Error::other("some of its pieces did not come")),
        }
    }

    /// Has those come that nobody waits for, unless somebody waits for another now: whoever is the last of those
    /// calls this again.
    fn go_on(self: &Arc<Self>) {
        {
            let mut state = lock(&self.state);
            if state.is_queued || !state.may_have_more() {
                return;
            }
            state.is_queued = true;
        }
        let of = Arc::clone(self);
        let begun = std::thread::Builder::new()
            .name("more pieces".into())
            .spawn(move || of.get_queued());
        if begun.is_err() {
            let mut state = lock(&self.state);
            state.is_queued = false;
            state.queue.clear();
            state.more.clear();
            drop(state);
            self.moved.notify_all();
        }
    }

    fn get_queued(self: &Arc<Self>) {
        loop {
            let these = {
                let state = &mut *lock(&self.state);
                let mut these = Vec::new();
                while these.is_empty() && state.may_have_more() {
                    these = state.queue.pop_front().unwrap_or_default();
                    // Somebody asks for it already.
                    these.retain(|piece| !state.asked.contains(piece));
                }
                if these.is_empty() {
                    state.is_queued = false;
                    break;
                }
                if these.len() > TOGETHER {
                    let rest = these.split_off(TOGETHER);
                    state.queue.push_front(rest);
                }
                these
            };
            let not_come = self.stream(these, &[]);
            self.settle(not_come);
            self.tell_came();
        }
        self.rest();
    }

    /// Asks for `waited`, which somebody waits for, and then for `more`, in one question, and puts in what comes.
    fn stream(self: &Arc<Self>, more: Vec<u64>, waited: &[u64]) -> NotCome {
        let these = [waited, &more].concat();
        let (number, beside) = {
            let state = &mut *lock(&self.state);
            state.last_stream += 1;
            let beside = state.streams.len();
            state.streams.push(Stream {
                number: state.last_stream,
                left: these.iter().copied().collect(),
                waited: waited.iter().copied().collect(),
                yields: false,
            });
            (state.last_stream, beside)
        };
        let began = Instant::now();
        let mut went = Went {
            first_waited: waited.first().copied(),
            waited: waited.len(),
            pieces: these.len(),
            came: 0,
            joined: 0,
            beside,
            first: Duration::ZERO,
            answered: Duration::ZERO,
            whole: Duration::ZERO,
            put: Duration::ZERO,
        };
        let mut not_come = NotCome::default();
        // It is the next that comes. Whether somebody waits for it.
        let is_waited = |piece: u64| {
            let mut state = lock(&self.state);
            let Some(stream) = state.stream(number) else {
                return false;
            };
            if let Some(at) = stream.left.iter().position(|one| *one == piece) {
                stream.left.drain(..=at);
            }
            stream.waited.contains(&piece)
        };
        let goes_on = || {
            let mut state = lock(&self.state);
            let stream = state.stream(number);
            stream.is_some_and(|stream| !stream.yields || !stream.waited.is_empty())
        };
        let before = self.pieces.put_took();
        let mut told = |piece: u64, came: Result<(), &io::Error>| match came {
            Ok(()) => {
                let now = began.elapsed();
                if went.came == 0 {
                    went.first = now;
                }
                if is_waited(piece) {
                    went.answered = now;
                    went.joined += usize::from(went.came >= went.waited);
                }
                went.came += 1;
                self.came(piece);
            }
            Err(why) => match why.kind() {
                ErrorKind::Interrupted => not_come.left.push(piece),
                ErrorKind::NetworkUnreachable => not_come.away.push(piece),
                _ if errno_of(why) == errno::ENOSPC => not_come.full.push(piece),
                _ => not_come
                    .failed
                    .push((piece, errno_of(why), why.to_string())),
            },
        };
        (self.pieces).bring_while(&these, &*self.from, &goes_on, &mut told);
        went.whole = began.elapsed();
        went.put = self.pieces.put_took().saturating_sub(before);
        {
            let state = &mut *lock(&self.state);
            let at = state.streams.iter().position(|one| one.number == number);
            not_come.waited = at.map_or_else(BTreeSet::new, |at| state.streams.remove(at).waited);
            // In one with that: whoever wants one from here on finds it there.
            let left = std::mem::take(&mut not_come.left).into_iter();
            let (again, left): (Vec<_>, Vec<_>) =
                left.partition(|piece| not_come.waited.contains(piece));
            not_come.left = again;
            // One that is not in `more` any more was let go of meanwhile.
            let is_free = |piece: &u64| state.more.contains(piece) && !state.asked.contains(piece);
            let left: Vec<u64> = left.into_iter().filter(is_free).collect();
            if !left.is_empty() {
                state.queue.push_front(left);
            }
        }
        if let Some(tell) = self.on_stream.get() {
            tell(&went);
        }
        not_come
    }

    /// Does with what did not come as who waits for it needs, and for the others as nobody does.
    fn settle(self: &Arc<Self>, not_come: NotCome) {
        let NotCome {
            waited,
            away,
            full,
            left,
            failed,
        } = not_come;
        let of_waited = |pieces: &[u64]| -> Vec<u64> {
            let some = pieces.iter().filter(|piece| waited.contains(piece));
            some.copied().collect()
        };
        let (waited_away, waited_full) = (of_waited(&away), of_waited(&full));
        let mut why_not = None;
        let mut waited_failed = Vec::new();
        let follows = {
            let state = &mut *lock(&self.state);
            if state.is_over {
                return;
            }
            for (piece, number, why) in failed {
                match waited.contains(&piece) {
                    true => waited_failed.push((piece, number, why)),
                    false => why_not = Some(why),
                }
                state.more.remove(&piece);
            }
            let mut again = Vec::new();
            for piece in full.iter().chain(&away) {
                let is_free = !state.asked.contains(piece) && state.more.contains(piece);
                state.more.remove(piece);
                if !is_free || self.reconnects.is_none() || !away.contains(piece) {
                    continue;
                }
                // The connection may have come back since this was asked for, of which the host says nothing more. So
                // each is asked for once more, as one that somebody waits for is.
                match state.connected == Some(true) && state.tried.insert(*piece) {
                    true => again.push(*piece),
                    false => drop(state.later.insert(*piece)),
                }
            }
            if !full.is_empty() {
                // The others would only come to find no room either.
                state.queue.clear();
                state.more.clear();
            }
            let goes_on = !again.is_empty();
            state.queue_up(again.into_iter());
            if !away.is_empty() && self.reconnects.is_some() && !goes_on {
                // The others would come no more than these did.
                for piece in std::mem::take(&mut state.queue).into_iter().flatten() {
                    state.more.remove(&piece);
                    state.later.insert(piece);
                }
            }
            state.later.is_empty() || state.follow.is_some()
        };
        if let Some(why) = why_not {
            eprintln!("some pieces that nobody waits for did not come: {why}");
        }
        for (piece, number, why) in waited_failed {
            eprintln!("piece {piece} did not come: {why}");
            self.failed(piece, number);
        }
        if !waited_full.is_empty() {
            self.get_with_room(&waited_full);
        }
        match &self.reconnects {
            Some(reconnects) if !waited_away.is_empty() => {
                self.wait_for_connection(&waited_away, reconnects);
            }
            Some(reconnects) if !follows => drop(self.follow_connection(reconnects)),
            Some(_) => {}
            None => (waited_away.iter()).for_each(|&piece| self.failed(piece, errno::EIO)),
        }
        self.start(left);
        self.moved.notify_all();
    }

    /// Gets `these`, for which the disk had no room, once more when some could be made.
    fn get_with_room(self: &Arc<Self>, these: &[u64]) {
        let room = these.len() as u64 * pieces::PIECE;
        if !self.on_full.get().is_some_and(|make| make(room)) {
            return (these.iter()).for_each(|&piece| self.failed(piece, errno::ENOSPC));
        }
        self.pieces
            .bring(these, &*self.from, &mut |piece, came| match came {
                Ok(()) => self.came(piece),
                Err(why) => self.failed(piece, errno_of(why)),
            });
    }

    /// Gets `these`, and then what waits meanwhile, all of it at once, until nothing does.
    fn get(self: &Arc<Self>, mut these: Vec<u64>) {
        while !these.is_empty() {
            let along = self.along(&these);
            let not_come = self.stream(along, &these);
            let is_away = !not_come.away.is_empty();
            // Whether it was cut off or not, somebody answered.
            let any_came = these.iter().any(|&piece| self.pieces.has(piece));
            self.settle(not_come);
            {
                let mut state = lock(&self.state);
                these = std::mem::take(&mut state.waiting);
                if any_came && !is_away {
                    // The connection is there: whatever waits for one is asked for too.
                    these.extend(std::mem::take(&mut state.away));
                    let later = std::mem::take(&mut state.later);
                    state.queue_up(later.into_iter());
                }
                if these.is_empty() {
                    state.getting -= 1;
                }
            }
        }
        // Nobody waits now, as far as it is known here.
        self.go_on();
        self.rest();
    }
}

/// What a reader is told of a piece that did not come: that the disk is full, or that it cannot be read.
fn errno_of(why: &io::Error) -> Errno {
    match why.kind() {
        ErrorKind::StorageFull | ErrorKind::QuotaExceeded => errno::ENOSPC,
        _ => errno::EIO,
    }
}

/// The files of the folders of one kernel's process whose content somebody brings.
#[derive(Default)]
pub(super) struct Brought(Vec<(String, String, Arc<Bringing>, Lent)>);

impl Brought {
    pub(super) fn add(&mut self, folder: &str, path: &str, by: Arc<Bringing>) {
        self.0
            .retain(|(known, file, ..)| known != folder || file != path);
        // The kernel's process may have it open until the folder is taken back.
        let lent = by.pieces.lend();
        self.0.push((folder.to_owned(), path.to_owned(), by, lent));
    }

    pub(super) fn remove_all(&mut self, folder: &str) {
        self.0.retain(|(known, _, by, _)| {
            let stays = known != folder;
            if !stays {
                by.end();
            }
            stays
        });
    }

    /// Who brings what the connection that began with `first` is about, and its reader. `true` when it wants
    /// to be told.
    pub(super) fn find(&self, first: &[u8]) -> Option<(Arc<Bringing>, u64, bool)> {
        let tells = read_about(NEWS, first);
        let is_told = tells.is_some();
        let (reader, folder, path) = tells.or_else(|| read_about(WANTS, first))?;
        let found = self.0.iter();
        let mut found = found.filter(|(known, file, ..)| known == folder && file == path);
        found
            .next()
            .map(|(_, _, by, _)| (Arc::clone(by), reader, is_told))
    }

    /// The kernel's process ended: nobody reads any of the files.
    pub(super) fn end(&mut self) {
        for (_, _, by, _) in self.0.drain(..) {
            by.end();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pieces::{Sums, PIECE};
    use std::path::PathBuf;
    use std::sync::mpsc::Receiver;

    const FOLLOWED: u64 = 7;
    const PATIENCE: Duration = Duration::from_secs(60);

    /// A file of three pieces that are all there, and a folder of its own.
    struct Whole {
        folder: PathBuf,
        bytes: Vec<u8>,
        pieces: Arc<Pieces>,
    }

    impl Whole {
        fn new(name: &str) -> Self {
            let name = format!("dsx-goes-{name}-{}", std::process::id());
            let folder = std::env::temp_dir().join(name);
            let _ = std::fs::remove_dir_all(&folder);
            std::fs::create_dir_all(&folder).unwrap();
            let bytes: Vec<u8> = (0..3 * PIECE).map(|at| (at / 9 % 251) as u8 + 1).collect();
            let sums = Sums::of(&mut &bytes[..]).unwrap();
            let pieces = Pieces::make(&folder.join("file"), sums).unwrap();
            for (piece, part) in (0..).zip(bytes.chunks(PIECE as usize)) {
                pieces.put(piece, part).unwrap();
            }
            Self {
                folder,
                bytes,
                pieces: Arc::new(pieces),
            }
        }

        /// The file as the kernel's process has it, which knows that all of it is there. Nobody is at the other end.
        fn coming(&self) -> (Arc<Coming>, File) {
            let count = self.pieces.count();
            let coming = Coming {
                connect: Connect::new(|| Err(ErrorKind::NotConnected.into())),
                folder: String::new(),
                path: String::new(),
                sums: File::open(self.folder.join(format!("file{}", pieces::SUMS))).unwrap(),
                known: self.pieces.sum(),
                length: self.pieces.length(),
                here: Marks::none(count),
                right: Marks::none(count),
                leaving: Marks::none(count),
                state: Mutex::default(),
                wants: Mutex::new(None),
                news: News::default(),
                rooms: Arc::default(),
                volume: None,
                note: None,
            };
            (0..count).for_each(|piece| coming.here.set(piece, true));
            let file = File::open(self.folder.join("file")).unwrap();
            (Arc::new(coming), file)
        }

        /// Who brings the file, and what it tells the one kernel's process that has it.
        fn bringing(&self) -> (Arc<Bringing>, Receiver<Vec<u8>>) {
            let from = Arc::new(self.bytes.clone());
            let by = Bringing::new(Arc::clone(&self.pieces), from);
            let (to, told) = channel();
            lock(&by.state).readers.insert(FOLLOWED, to);
            (by, told)
        }
    }

    impl Drop for Whole {
        fn drop(&mut self) {
            self.pieces.close();
            let _ = std::fs::remove_dir_all(&self.folder);
        }
    }

    /// The kernel is told that piece 1 is to go.
    fn goes(coming: &Coming) {
        coming.hear(&[&[GOES][..], &1u64.to_le_bytes()].concat());
        let mut numbers = [0; 4];
        assert_eq!((coming.goes(&mut numbers), numbers[0]), (1, 1));
    }

    fn ready(coming: &Arc<Coming>, file: &File) -> Result<Option<u64>, Errno> {
        coming.ready(file, PIECE, PIECE, &mut 0)
    }

    #[test]
    fn x_fr38_a_piece_that_is_compared_as_it_is_to_go_stays() {
        let whole = Whole::new("compared");
        let (coming, file) = whole.coming();
        // A program has just had it come, and it is being compared for that one.
        assert!(coming.compares(1));
        goes(&coming);
        // Nothing of the kernel's has it yet.
        coming.left(1, true);
        coming.compared(1, true);
        assert!(coming.here.has(1), "it was let go of under who compared it");
        assert_eq!(ready(&coming, &file), Ok(Some(0)));
        // The next time nobody looks at it.
        goes(&coming);
        coming.left(1, true);
        assert!(!coming.here.has(1) && !coming.right.has(1));
        assert!(!matches!(ready(&coming, &file), Ok(Some(_))));
    }

    #[test]
    fn x_fr38_a_piece_that_is_looked_for_as_it_is_to_go_stays() {
        let whole = Whole::new("looked-for");
        let (coming, file) = whole.coming();
        assert_eq!(ready(&coming, &file), Ok(Some(1)));
        goes(&coming);
        // The kernel saw nobody who uses it, and then somebody hears that it is there.
        assert_eq!(ready(&coming, &file), Ok(Some(0)));
        coming.left(1, true);
        assert!(coming.here.has(1) && coming.right.has(1));
        // One that is on its way to somebody stays as well.
        coming.here.set(1, false);
        coming.right.set(1, false);
        lock(&coming.state).asked.insert(1);
        goes(&coming);
        coming.left(1, true);
        coming.hear(&[&[CAME][..], &1u64.to_le_bytes()].concat());
        assert_eq!(ready(&coming, &file), Ok(Some(1)));
    }

    /// Has piece 1 let go of on a thread of its own, until the kernel's process was told.
    fn leaves(
        by: &Arc<Bringing>,
        told: &Receiver<Vec<u8>>,
    ) -> std::thread::JoinHandle<io::Result<Vec<u64>>> {
        let of = Arc::clone(by);
        let leaves = std::thread::spawn(move || of.leave(&[1], false));
        let said = told.recv_timeout(PATIENCE).unwrap();
        assert_eq!(said, [&[GOES][..], &1u64.to_le_bytes()].concat());
        leaves
    }

    #[test]
    fn x_fr38_a_piece_is_not_told_as_there_while_the_kernel_lets_go_of_it() {
        let whole = Whole::new("told");
        let (by, told) = whole.bringing();
        let came = [&[CAME][..], &1u64.to_le_bytes()].concat();
        // It was put in a moment before, or another waited for it, and that is told only now.
        let going = leaves(&by, &told);
        by.came(1);
        assert!(told.try_recv().is_err(), "the kernel may have let go of it");
        by.left(FOLLOWED, 1, true);
        assert_eq!(going.join().unwrap().unwrap(), [1]);
        assert!(told.try_recv().is_err(), "it is not there any more");
        assert!(!whole.pieces.has(1));
        // Who asks for it after that has it come anew.
        by.heard(FOLLOWED, &1u64.to_le_bytes());
        assert_eq!(told.recv_timeout(PATIENCE).unwrap(), came);
        assert!(whole.pieces.check(1).unwrap());
        // One that stays is told of then.
        let going = leaves(&by, &told);
        by.came(1);
        assert!(told.try_recv().is_err());
        by.left(FOLLOWED, 1, false);
        assert_eq!(told.recv_timeout(PATIENCE).unwrap(), came);
        assert_eq!(going.join().unwrap().unwrap(), []);
    }

    #[test]
    fn x_fr38_a_piece_that_went_before_it_was_told_as_there_comes_again_for_who_asked() {
        let whole = Whole::new("again");
        let (by, told) = whole.bringing();
        // It came for nobody and went before that was told, and somebody asked for it since.
        whole.pieces.let_go(1, true).unwrap();
        lock(&by.state).asked.insert(1);
        by.came(1);
        let came = [&[CAME][..], &1u64.to_le_bytes()].concat();
        assert_eq!(told.recv_timeout(PATIENCE).unwrap(), came);
        assert!(whole.pieces.check(1).unwrap());
    }

    #[test]
    fn x_nfr5_who_lets_go_waits_for_no_kernel_that_went() {
        let whole = Whole::new("went");
        let (by, told) = whole.bringing();
        let going = leaves(&by, &told);
        // Another one has the file by the time that the first went, and answers for itself alone.
        let (to, next) = channel();
        lock(&by.state).readers.insert(FOLLOWED + 1, to);
        by.left(FOLLOWED + 1, 1, true);
        assert!(whole.pieces.has(1));
        by.without(FOLLOWED);
        let said = next.recv_timeout(PATIENCE).unwrap();
        assert_eq!(said[0], GOES);
        by.left(FOLLOWED + 1, 1, true);
        assert_eq!(going.join().unwrap().unwrap(), [1]);
    }
}
