//! Files of a folder whose content comes a piece at a time ([`crate::pieces`]), between the kernel's process,
//! which reads them, and the program beside its container that has the pieces brought ([`Bringing`]).
//!
//! The kernel's process never writes such a file. It asks for a piece that is not there and goes on; the
//! program gets it, puts it into the file and says so, or says why it did not come. Before the kernel has
//! anything of a piece the first time, this process compares it with the list of the file's pieces, once
//! for as long as the file is open. A piece that is not what the list says is told of and comes again.
//!
//! Two connections are for each file ([`Connect`]). Over the first, which begins with [`NEWS`], the program
//! says which pieces are there, and then each that comes or does not. Over the other ([`WANTS`]) it is told
//! which are wanted. When either ends nobody brings anything any more: whoever waits hears so at once, and
//! the next one who asks begins the connections anew. All numbers are little-endian.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs::File;
use std::io::{self, ErrorKind};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{channel, Sender};
use std::sync::{Arc, Mutex, OnceLock};

use sha2::{Digest, Sha256};

use dsx_transport::Closer;

use crate::bytes::Bytes;
use crate::pieces::{self, Here, Lent, Pieces, Sum, HEAD};

use super::host::{self, For};
use super::offered::lock;
use super::{errno, number_of, Connect, Errno, Opener, Passing};

pub(super) const NEWS: &[u8] = b"news of ";
pub(super) const WANTS: &[u8] = b"wants of ";

/// What is told: a piece is there, or did not come, with the [`Errno`] that says why.
const CAME: u8 = 1;
const FAILED: u8 = 2;
/// Added to the number of a piece that is wanted: it was said to be there, and is not what it should be.
const DOUBTED: u64 = 1 << 63;

/// How many batches are asked for at the same time: one that takes long holds up no other piece.
const MOST_AT_ONCE: usize = 6;

/// What is done when a piece came or did not.
pub(super) type News = Arc<OnceLock<Box<dyn Fn() + Send + Sync>>>;

fn numbers(bytes: &[u8]) -> impl Iterator<Item = u64> + '_ {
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
    state: Mutex<State>,
    /// The connection that says what is wanted, while the program is there.
    wants: Mutex<Option<Link>>,
    news: News,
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
}

impl State {
    fn fail(&mut self, piece: u64, why: Errno) {
        self.asked.remove(&piece);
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
        path: &str,
        length: u64,
        news: News,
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
            state: Mutex::default(),
            wants: Mutex::new(None),
            news,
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
                    state.failed.remove(&piece);
                }
            }
            Some((&FAILED, rest)) if rest.len() == 16 => {
                let mut both = numbers(rest);
                if let (Some(piece), Some(why)) = (both.next(), both.next()) {
                    lock(&self.state).fail(piece, why as Errno);
                }
            }
            _ => return,
        }
        self.tell();
    }

    fn tell(&self) {
        if let Some(news) = self.news.get() {
            news();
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
        self.tell();
    }

    /// Whether all of the `length` bytes from `at` of `file` are there and right: `Some` with how many pieces
    /// were compared for it, or `None` when some are asked for now, and [`News`] says when to ask again.
    /// `asked` is 0 the first time and is given back as it was left: a piece that did not come since then
    /// is an error, and one that did not come before is asked for again.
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
            if self.right.has(piece) {
                continue;
            }
            if self.here.has(piece) {
                compared += 1;
                if self.is_right(file, piece).map_err(number_of)? {
                    self.right.set(piece, true);
                    lock(&self.state).wrong.remove(&piece);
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
        {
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
            // One that came since it was looked for is there at the next look, for which it was told.
            missing.retain(|piece| {
                let number = piece & !DOUBTED;
                !self.here.has(number) && state.asked.insert(number)
            });
        }
        self.want(&missing)?;
        Ok(None)
    }

    /// Asks for pieces that are noted as asked for. When nobody is there to ask, they are not any more.
    fn want(self: &Arc<Self>, wanted: &[u64]) -> Result<(), Errno> {
        if wanted.is_empty() {
            return Ok(());
        }
        let bytes: Vec<u8> = wanted
            .iter()
            .flat_map(|piece| piece.to_le_bytes())
            .collect();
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
            self.tell();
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

/// Has the host call `tell` when the computer's connection to the rest of the world may have come back, on any
/// thread and as often as it likes, until what this gives is dropped, which waits for a call under way. The
/// host calls because something happened, and never on a timer.
pub type Reconnects =
    Box<dyn Fn(Box<dyn Fn() + Send + Sync>) -> io::Result<Box<dyn Send>> + Send + Sync>;

/// Has the pieces of a file brought when the kernel's process wants them, in the program that has the
/// file. It is the only one that writes it.
///
/// A piece that nobody can be asked for, as the computer has no connection
/// ([`ErrorKind::NetworkUnreachable`]), is no error: whoever wants it goes on waiting, and it is asked for
/// again when the host says that the connection is another ([`Bringing::with_connection`]), when another
/// piece comes, and when the user says so ([`Bringing::try_again`]).
pub struct Bringing {
    pieces: Arc<Pieces>,
    from: Arc<dyn Bytes>,
    reconnects: Option<Reconnects>,
    state: Mutex<Brings>,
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
    /// The host's word on the connection, while some wait for it.
    follows: Option<Box<dyn Send>>,
    /// The file is another's by now.
    is_over: bool,
}

impl Bringing {
    /// `pieces` come from `from` as they are wanted.
    pub fn new(pieces: Arc<Pieces>, from: Arc<dyn Bytes>) -> Arc<Self> {
        Arc::new(Self {
            pieces,
            from,
            reconnects: None,
            state: Mutex::default(),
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
        })
    }

    /// Nobody reads the file any more, and nothing has it open when this returns. What is still on its way is
    /// not put in.
    fn end(&self) {
        let follows = {
            let mut state = lock(&self.state);
            state.is_over = true;
            state.readers.clear();
            state.waiting.clear();
            state.away.clear();
            state.follows.take()
        };
        drop(follows);
        self.pieces.close();
    }

    /// How many pieces wait for a connection now.
    pub fn away(&self) -> usize {
        lock(&self.state).away.len()
    }

    /// Asks again for the pieces that wait for a connection.
    pub fn try_again(self: &Arc<Self>) {
        let these: Vec<u64> = {
            let away = &mut lock(&self.state).away;
            std::mem::take(away).into_iter().collect()
        };
        self.start(these);
    }

    /// `these` wait until the computer has a connection.
    fn wait_for_connection(self: &Arc<Self>, these: &[u64], reconnects: &Reconnects) {
        let follows = {
            let mut state = lock(&self.state);
            if state.is_over {
                return;
            }
            state.away.extend(these);
            state.follows.is_some()
        };
        if follows {
            return;
        }
        // The host may say at once how it is now: what came back since the piece was asked for counts too.
        let of = Arc::downgrade(self);
        let told = reconnects(Box::new(move || {
            if let Some(of) = of.upgrade() {
                of.try_again();
            }
        }));
        match told {
            // Another may have begun to as well.
            Ok(follows) => {
                let mut state = lock(&self.state);
                let over = match state.is_over {
                    true => Some(follows),
                    false => state.follows.replace(follows),
                };
                drop(state);
                drop(over);
            }
            Err(why) => {
                eprintln!("nobody says when the connection is back: {why}");
                let away = std::mem::take(&mut lock(&self.state).away);
                away.iter()
                    .for_each(|&piece| self.failed(piece, errno::EIO));
            }
        }
    }

    /// The host is no longer asked for its word on the connection when nothing waits for it.
    fn rest(&self) {
        let over = {
            let mut state = lock(&self.state);
            if state.getting == 0 {
                self.from.rest();
            }
            match state.away.is_empty() && state.getting == 0 {
                true => state.follows.take(),
                false => None,
            }
        };
        // Without the lock: it waits for a call of the host's, which may want it.
        drop(over);
    }

    /// Tells a reader what is there and what comes, on the caller's thread, until the reader's other
    /// connection ends.
    pub(super) fn tell(&self, reader: u64, connection: &mut Passing) -> io::Result<()> {
        let (to, told) = channel();
        {
            let mut state = lock(&self.state);
            if state.is_over {
                return Ok(());
            }
            // Before it is said what is there: what comes in between is told after it.
            state.readers.insert(reader, to);
        }
        let known = self.pieces.sum();
        let first = [&known[..], self.pieces.here().bytes()].concat();
        let said = connection.send(&first, None);
        let done = said.and_then(|()| {
            told.into_iter()
                .try_for_each(|one| connection.send(&one, None))
        });
        lock(&self.state).readers.remove(&reader);
        done
    }

    /// Hears what a reader wants, on the caller's thread, until the connection ends. The other end is not
    /// trusted: what is no piece of the file is passed over.
    pub(super) fn hear(self: &Arc<Self>, reader: u64, connection: &mut Passing) -> io::Result<()> {
        let heard = loop {
            match connection.receive() {
                Ok(Some((wanted, _))) => self.want(numbers(&wanted)),
                Ok(None) => break Ok(()),
                Err(why) => break Err(why),
            }
        };
        lock(&self.state).readers.remove(&reader);
        heard
    }

    fn say(&self, what: Vec<u8>) {
        let readers = &mut lock(&self.state).readers;
        readers.retain(|_, reader| reader.send(what.clone()).is_ok());
    }

    fn came(&self, piece: u64) {
        lock(&self.state).asked.remove(&piece);
        self.say([&[CAME][..], &piece.to_le_bytes()].concat());
    }

    fn failed(&self, piece: u64, why: Errno) {
        lock(&self.state).asked.remove(&piece);
        let numbers = [piece.to_le_bytes(), u64::from(why).to_le_bytes()].concat();
        self.say([&[FAILED][..], &numbers].concat());
    }

    fn want(self: &Arc<Self>, wanted: impl Iterator<Item = u64>) {
        let mut these = Vec::new();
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
            } else if lock(&self.state).asked.insert(number) {
                these.push(number);
            }
        }
        self.start(these);
    }

    /// Has `these`, which are noted as asked for, got.
    fn start(self: &Arc<Self>, mut these: Vec<u64>) {
        if these.is_empty() {
            return;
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

    /// The pieces that are best had with `these`, which are noted as asked for from now on.
    fn along(&self, these: &[u64]) -> Vec<u64> {
        let length = self.pieces.length();
        let mut more = Vec::new();
        for &piece in these {
            // Without the answer only the piece itself comes, and says why it does not.
            let Ok(along) = self.from.along(pieces::place(piece, length)) else {
                break;
            };
            let end = along.end.min(length).div_ceil(pieces::PIECE);
            for near in along.start / pieces::PIECE..end {
                if !self.pieces.has(near) && lock(&self.state).asked.insert(near) {
                    more.push(near);
                }
            }
        }
        more
    }

    /// Gets `these`, and then what waits meanwhile, all of it at once, until nothing does.
    fn get(self: &Arc<Self>, mut these: Vec<u64>) {
        // Pieces that nobody waits for yet, and whether `these` are such. With those no others come.
        let (mut along, mut are_along) = (Vec::new(), false);
        while !these.is_empty() {
            if !are_along {
                along.extend(self.along(&these));
            }
            let (mut away, mut any_came) = (Vec::new(), false);
            self.pieces
                .bring(&these, &*self.from, &mut |piece, came| match came {
                    Ok(()) => {
                        any_came = true;
                        self.came(piece);
                    }
                    Err(why)
                        if why.kind() == ErrorKind::NetworkUnreachable
                            && self.reconnects.is_some() =>
                    {
                        away.push(piece);
                    }
                    Err(_) if lock(&self.state).is_over => {}
                    Err(why) => {
                        eprintln!("piece {piece} did not come: {why}");
                        self.failed(piece, errno_of(why));
                    }
                });
            if let (false, Some(reconnects)) = (away.is_empty(), &self.reconnects) {
                self.wait_for_connection(&away, reconnects);
            }
            let mut state = lock(&self.state);
            these = std::mem::take(&mut state.waiting);
            are_along = these.is_empty() && !state.is_over;
            if are_along {
                these = std::mem::take(&mut along);
            }
            if any_came && away.is_empty() {
                // The connection is there: whatever waits for one is asked for too.
                these.extend(std::mem::take(&mut state.away));
            }
            if these.is_empty() {
                state.getting -= 1;
            }
        }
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
