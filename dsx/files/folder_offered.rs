//! Folders whose files a program beside the container opens for the kernel's process.
//!
//! A container keeps its programs from every folder it is not let into. On some hosts what it is
//! let into cannot change while it runs, and nowhere can a whole drive be let in on Windows, where
//! the host would write a new rule on each file of it. So the container is let into none of
//! these folders: a program with the user's rights ([`Offered`]) opens each file, sees that it is
//! below a folder that is offered now, and gives the kernel's process the open file. What is read
//! and written goes from there straight to the host. A folder that is taken away is closed on
//! both sides at once, whatever the guest does.
//!
//! The kernel's process begins each connection. One of them [`FOLLOW`]s: over it the program says
//! which folder came and which went, and each is answered once it is so. Over the others the
//! kernel's process asks, a request and its answer at a time. All numbers are little-endian.

use std::fs::File;
use std::io::{Error, ErrorKind, Result};
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError, RwLock};

use super::host::{self, For};
use super::{errno, About, Change, Errno, Opened, Opener, Own, Passing, Shared, Shelf};

/// The longest message: two of the guest's longest paths, or the names of the host's drives.
pub(super) const LONGEST: usize = 256 << 10;

/// Opens a connection to the program that has the user's rights.
#[derive(Clone)]
pub struct Connect(Arc<dyn Fn() -> Result<Passing> + Send + Sync>);

impl Connect {
    pub fn new(connect: impl Fn() -> Result<Passing> + Send + Sync + 'static) -> Connect {
        Connect(Arc::new(connect))
    }
}

impl std::fmt::Debug for Connect {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Connect")
    }
}

/// The first message of the connection the folders are told over.
const FOLLOW: &[u8] = b"follow";

/// What is told: a folder came, one went, and every one there was at the start was told.
const CAME: u8 = 1;
const GONE: u8 = 2;
const WHOLE: u8 = 3;

const OPEN: u8 = 1;
const LOOK: u8 = 2;
const SPELLED: u8 = 3;
const MAKE: u8 = 4;
const REMOVE: u8 = 5;
const RENAME: u8 = 6;
const SPACE: u8 = 7;
const DRIVES: u8 = 8;
const CHANGE: u8 = 9;
const CHANGE_OPEN: u8 = 10;

/// What a [`Change`] changes.
const LENGTH: u8 = 0;
const ROOM: u8 = 1;
const TIMES: u8 = 2;
const READ_ONLY: u8 = 3;
/// Added to [`TIMES`] for each of the two that is given.
const READ: u8 = 0x10;
const CHANGED: u8 = 0x20;

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What is asked of a folder.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Request<'a> {
    what: u8,
    how: u8,
    folder: u32,
    id: u64,
    numbers: [i64; 2],
    path: &'a str,
    other: &'a str,
}

impl<'a> Request<'a> {
    fn bytes(&self) -> Vec<u8> {
        let mut bytes = vec![self.what, self.how];
        bytes.extend(self.folder.to_le_bytes());
        bytes.extend(self.id.to_le_bytes());
        for number in self.numbers {
            bytes.extend(number.to_le_bytes());
        }
        bytes.extend((self.path.len() as u32).to_le_bytes());
        bytes.extend(self.path.as_bytes());
        bytes.extend(self.other.as_bytes());
        bytes
    }

    fn parse(bytes: &'a [u8]) -> Option<Request<'a>> {
        let mut rest = Rest(bytes);
        let [what, how] = rest.take()?;
        let (folder, id) = (u32::from_le_bytes(rest.take()?), rest.number()?);
        let numbers = [rest.number()? as i64, rest.number()? as i64];
        let length = u32::from_le_bytes(rest.take()?) as usize;
        let (path, other) = rest.0.split_at_checked(length)?;
        Some(Request {
            what,
            how,
            folder,
            id,
            numbers,
            path: std::str::from_utf8(path).ok()?,
            other: std::str::from_utf8(other).ok()?,
        })
    }

    fn with(self, change: Change) -> Self {
        let stays = |time: Option<i64>, mark| (time.unwrap_or(0), time.map_or(0, |_| mark));
        let (how, numbers) = match change {
            Change::Length(size) => (LENGTH, [size as i64, 0]),
            Change::Room(at, length) => (ROOM, [at as i64, length as i64]),
            Change::Times(read, changed) => {
                let ((read, a), (changed, b)) = (stays(read, READ), stays(changed, CHANGED));
                (TIMES | a | b, [read, changed])
            }
            Change::ReadOnly(on) => (READ_ONLY, [on.into(), 0]),
        };
        Request {
            how,
            numbers,
            ..self
        }
    }

    fn change(&self) -> Option<Change> {
        let [first, second] = self.numbers;
        let given = |mark, time| (self.how & mark != 0).then_some(time);
        Some(match self.how & 0xf {
            LENGTH => Change::Length(first as u64),
            ROOM => Change::Room(first as u64, second as u64),
            TIMES => Change::Times(given(READ, first), given(CHANGED, second)),
            READ_ONLY => Change::ReadOnly(first != 0),
            _ => return None,
        })
    }
}

/// What is left of a message.
struct Rest<'a>(&'a [u8]);

impl Rest<'_> {
    fn take<const COUNT: usize>(&mut self) -> Option<[u8; COUNT]> {
        let (taken, rest) = self.0.split_first_chunk()?;
        self.0 = rest;
        Some(*taken)
    }

    fn number(&mut self) -> Option<u64> {
        self.take().map(u64::from_le_bytes)
    }

    fn about(&mut self) -> Option<About> {
        let mut half = || self.take().map(u32::from_le_bytes);
        let [kind, links, read_only, folds] = [half()?, half()?, half()?, half()?];
        Some(About {
            kind,
            links,
            read_only,
            folds,
            id: self.number()?,
            born: self.number()? as i64,
            read: self.number()? as i64,
            changed: self.number()? as i64,
            size: self.number()?,
        })
    }
}

fn write_about(about: &About, into: &mut Vec<u8>) {
    for half in [about.kind, about.links, about.read_only, about.folds] {
        into.extend(half.to_le_bytes());
    }
    into.extend(about.id.to_le_bytes());
    for time in [about.born, about.read, about.changed] {
        into.extend(time.to_le_bytes());
    }
    into.extend(about.size.to_le_bytes());
}

/// One folder that is offered.
struct Share {
    number: u32,
    name: String,
    /// `None` once it was taken away. Whoever answers a request about it holds this.
    own: RwLock<Option<Own>>,
}

/// The folders a program offers the kernel's process, which it opens the files of.
#[derive(Default)]
pub struct Offered {
    shares: Mutex<Vec<Arc<Share>>>,
    /// The number of the last one, which no other has afterwards.
    last: Mutex<u32>,
    /// The kernel's processes that are told of them: one, as a rule.
    followers: Mutex<Vec<Passing>>,
}

impl Offered {
    pub fn new() -> Offered {
        Offered::default()
    }

    /// Offers the folder at `path`, or every drive ([`super::EVERY_DRIVE`]), under the name the
    /// guest mounts it by. A kernel that runs has it when this returns.
    pub fn add(&self, name: &str, path: &Path) -> Result<()> {
        let own = Own::new(path)?;
        let share = {
            let mut shares = lock(&self.shares);
            if shares.iter().any(|share| share.name == name) {
                return Err(ErrorKind::AlreadyExists.into());
            }
            let mut last = lock(&self.last);
            *last += 1;
            let share = Arc::new(Share {
                number: *last,
                name: name.to_owned(),
                own: RwLock::new(Some(own)),
            });
            shares.push(Arc::clone(&share));
            share
        };
        self.tell(CAME, &share);
        Ok(())
    }

    /// Takes the folder `name` away. When this returns, no file of it is opened any more, and a
    /// kernel that runs has closed those it had open. Whether it was there.
    pub fn remove(&self, name: &str) -> bool {
        let share = {
            let mut shares = lock(&self.shares);
            let at = shares.iter().position(|share| share.name == name);
            at.map(|at| shares.remove(at))
        };
        let Some(share) = share else {
            return false;
        };
        // What is being answered ends first, so nothing is given after this.
        *share.own.write().unwrap_or_else(PoisonError::into_inner) = None;
        self.tell(GONE, &share);
        true
    }

    /// Tells whoever follows. One that does not answer has ended.
    fn tell(&self, what: u8, share: &Share) {
        lock(&self.followers).retain_mut(|follower| told(follower, what, Some(share)).is_ok());
    }

    /// Answers one connection of the kernel's process, with the rights of whoever calls this,
    /// until it ends. The other end is not trusted: it may ask only for files below a folder
    /// that is offered, by names that lead nowhere else.
    pub fn serve(&self, mut connection: Passing) -> Result<()> {
        while let Some((request, file)) = connection.receive()? {
            if request == FOLLOW {
                // Nothing comes or goes between the list and what is told after it.
                let mut followers = lock(&self.followers);
                let shares = lock(&self.shares).clone();
                for share in &shares {
                    told(&mut connection, CAME, Some(share))?;
                }
                told(&mut connection, WHOLE, None)?;
                followers.push(connection);
                return Ok(());
            }
            let (answer, file) = match self.answer(&request, file) {
                Ok((bytes, file)) => ([&0u32.to_le_bytes()[..], &bytes].concat(), file),
                Err(why) => (why.to_le_bytes().to_vec(), None),
            };
            connection.send(&answer, file.as_ref())?;
        }
        Ok(())
    }

    fn answer(
        &self,
        request: &[u8],
        file: Option<File>,
    ) -> std::result::Result<(Vec<u8>, Option<File>), Errno> {
        let request = Request::parse(request).ok_or(errno::EINVAL)?;
        let share = lock(&self.shares)
            .iter()
            .find(|share| share.number == request.folder)
            .cloned()
            .ok_or(errno::EIO)?;
        let own = share.own.read().unwrap_or_else(PoisonError::into_inner);
        let own = own.as_ref().ok_or(errno::EIO)?;
        let (path, kind) = (request.path, u32::from(request.how));
        let mut bytes = Vec::new();
        match request.what {
            OPEN => {
                let purpose = [
                    For::Looking,
                    For::Reading,
                    For::Writing,
                    For::Both,
                    For::Direct,
                    For::Changing,
                ]
                .into_iter()
                .find(|purpose| *purpose as u8 == request.how)
                .ok_or(errno::EINVAL)?;
                let opened = own.open(path, purpose)?;
                bytes.extend(opened.drive.to_le_bytes());
                return Ok((bytes, opened.file));
            }
            LOOK => write_about(&own.look(path)?, &mut bytes),
            SPELLED => bytes.push(own.is_spelled(path)?.into()),
            MAKE => write_about(&own.make(path, kind)?, &mut bytes),
            REMOVE => own.remove(path, kind)?,
            RENAME => own.rename(path, request.other, request.how != 0)?,
            SPACE => {
                let (total, free) = own.space(path)?;
                bytes.extend(total.to_le_bytes());
                bytes.extend(free.to_le_bytes());
            }
            DRIVES => {
                for (name, about) in own.drives()? {
                    write_about(&about, &mut bytes);
                    bytes.extend((name.len() as u64).to_le_bytes());
                    bytes.extend(name.as_bytes());
                }
            }
            CHANGE => own.change(path, request.id, request.change().ok_or(errno::EINVAL)?)?,
            CHANGE_OPEN => {
                let file = file.ok_or(errno::EBADF)?;
                own.has(&file, path)?;
                own.change_open(&file, path, request.change().ok_or(errno::EINVAL)?)?;
            }
            _ => return Err(errno::EINVAL),
        }
        Ok((bytes, None))
    }
}

impl Own {
    /// Fails when `file`, which was opened by `path`, is not in this folder.
    fn has(&self, file: &File, path: &str) -> std::result::Result<(), Errno> {
        let place = match self {
            Own::Folder(place) => place.clone(),
            Own::Drives => self.below(path)?.ok_or(errno::EACCES)?.place,
        };
        place.check(file)
    }
}

/// Tells one follower, and waits until it is so there.
fn told(follower: &mut Passing, what: u8, share: Option<&Share>) -> Result<()> {
    let mut bytes = vec![what];
    if let Some(share) = share {
        bytes.extend(share.number.to_le_bytes());
        bytes.extend(share.name.as_bytes());
    }
    follower.send(&bytes, None)?;
    match follower.receive()? {
        Some(_) => Ok(()),
        None => Err(ErrorKind::UnexpectedEof.into()),
    }
}

/// Puts what the other end tells into `shelf`: what there is now before this returns, and what
/// comes and goes after it on a thread that sleeps until it is told.
pub(super) fn follow(connect: Connect, shelf: Arc<Shelf>) -> Result<()> {
    let mut connection = (connect.0)()?;
    connection.send(FOLLOW, None)?;
    let asking = Arc::new(Asking {
        connect,
        idle: Mutex::new(Vec::new()),
    });
    while hear(&mut connection, &asking, &shelf)? != WHOLE {}
    std::thread::Builder::new()
        .name("shared folders".into())
        .spawn(move || {
            while hear(&mut connection, &asking, &shelf).is_ok() {}
            // Whoever could take them away is gone, and so are they.
            shelf.remove(|_| true);
        })
        .map(drop)
}

fn hear(connection: &mut Passing, asking: &Arc<Asking>, shelf: &Shelf) -> Result<u8> {
    let (told, _) = connection.receive()?.ok_or(ErrorKind::UnexpectedEof)?;
    let (&what, rest) = told.split_first().ok_or(ErrorKind::InvalidData)?;
    if what != WHOLE {
        let (number, name) = rest.split_first_chunk().ok_or(ErrorKind::InvalidData)?;
        let number = u32::from_le_bytes(*number);
        match what {
            CAME => shelf.add(Shared {
                name: String::from_utf8(name.to_vec()).map_err(|_| ErrorKind::InvalidData)?,
                opener: Arc::new(Remote {
                    asking: Arc::clone(asking),
                    folder: number,
                }),
                offered: Some(number),
            }),
            GONE => shelf.remove(|known| known == number),
            _ => return Err(ErrorKind::InvalidData.into()),
        }
    }
    connection.send(&[what], None)?;
    Ok(what)
}

/// The connections the files are asked for over.
struct Asking {
    connect: Connect,
    /// Those nobody asks over now: as many as were ever asked over at once.
    idle: Mutex<Vec<Passing>>,
}

impl Asking {
    fn ask(
        &self,
        request: &Request<'_>,
        file: Option<&File>,
    ) -> std::result::Result<(Vec<u8>, Option<File>), Errno> {
        let asked = || -> Result<(Vec<u8>, Option<File>)> {
            let idle = lock(&self.idle).pop();
            let mut connection = match idle {
                Some(connection) => connection,
                None => (self.connect.0)()?,
            };
            connection.send(&request.bytes(), file)?;
            let answer = connection.receive()?;
            lock(&self.idle).push(connection);
            answer.ok_or_else(|| Error::from(ErrorKind::UnexpectedEof))
        };
        // The other end is gone: so are its folders.
        let (answer, file) = asked().map_err(|_| errno::EIO)?;
        let (why, bytes) = answer.split_first_chunk().ok_or(errno::EIO)?;
        match u32::from_le_bytes(*why) {
            0 => Ok((bytes.to_vec(), file)),
            why => Err(why),
        }
    }
}

/// A folder of the program beside the container.
struct Remote {
    asking: Arc<Asking>,
    folder: u32,
}

impl Remote {
    fn request<'a>(&self, what: u8, how: u8, path: &'a str) -> Request<'a> {
        Request {
            what,
            how,
            folder: self.folder,
            path,
            ..Request::default()
        }
    }

    fn ask(&self, what: u8, how: u8, path: &str) -> std::result::Result<Vec<u8>, Errno> {
        let request = self.request(what, how, path);
        self.asking.ask(&request, None).map(|(bytes, _)| bytes)
    }

    fn about(&self, what: u8, how: u8, path: &str) -> std::result::Result<About, Errno> {
        let bytes = self.ask(what, how, path)?;
        Rest(&bytes).about().ok_or(errno::EIO)
    }
}

impl Opener for Remote {
    fn open(&self, path: &str, purpose: For) -> std::result::Result<Opened, Errno> {
        let request = self.request(OPEN, purpose as u8, path);
        let (bytes, file) = self.asking.ask(&request, None)?;
        let drive = Rest(&bytes).number().ok_or(errno::EIO)?;
        Ok(Opened { file, drive })
    }

    fn look(&self, path: &str) -> std::result::Result<About, Errno> {
        self.about(LOOK, 0, path)
    }

    fn is_spelled(&self, path: &str) -> std::result::Result<bool, Errno> {
        Ok(self.ask(SPELLED, 0, path)?.first() == Some(&1))
    }

    fn make(&self, path: &str, kind: u32) -> std::result::Result<About, Errno> {
        self.about(MAKE, kind as u8, path)
    }

    fn remove(&self, path: &str, kind: u32) -> std::result::Result<(), Errno> {
        self.ask(REMOVE, kind as u8, path).map(drop)
    }

    fn rename(&self, from: &str, to: &str, replace: bool) -> std::result::Result<(), Errno> {
        let request = Request {
            other: to,
            ..self.request(RENAME, replace.into(), from)
        };
        self.asking.ask(&request, None).map(drop)
    }

    fn space(&self, path: &str) -> std::result::Result<(u64, u64), Errno> {
        let bytes = self.ask(SPACE, 0, path)?;
        let mut rest = Rest(&bytes);
        (rest.number().zip(rest.number())).ok_or(errno::EIO)
    }

    fn drives(&self) -> std::result::Result<Vec<(String, About)>, Errno> {
        let bytes = self.ask(DRIVES, 0, "/")?;
        let mut rest = Rest(&bytes);
        let mut drives = Vec::new();
        while !rest.0.is_empty() {
            let mut one = || {
                let about = rest.about()?;
                let length = usize::try_from(rest.number()?).ok()?;
                let (name, after) = rest.0.split_at_checked(length)?;
                rest.0 = after;
                Some((String::from_utf8(name.to_vec()).ok()?, about))
            };
            drives.push(one().ok_or(errno::EIO)?);
        }
        Ok(drives)
    }

    fn change(&self, path: &str, id: u64, change: Change) -> std::result::Result<(), Errno> {
        let request = Request {
            id,
            ..self.request(CHANGE, 0, path).with(change)
        };
        self.asking.ask(&request, None).map(drop)
    }

    fn change_open(
        &self,
        file: &File,
        path: &str,
        change: Change,
    ) -> std::result::Result<(), Errno> {
        if host::GIVEN_WHOLE {
            return change.make(file);
        }
        let request = self.request(CHANGE_OPEN, 0, path).with(change);
        self.asking.ask(&request, Some(file)).map(drop)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn x_fr21_a_request_is_read_as_it_was_written() {
        let request = Request {
            what: CHANGE,
            how: 0,
            folder: 7,
            id: u64::MAX,
            numbers: [0, 0],
            path: "/내 폴더/a",
            other: "/b",
        };
        let changes = [
            Change::Length(5),
            Change::Room(1, 2),
            Change::Times(None, Some(-3)),
            Change::Times(Some(4), None),
            Change::ReadOnly(true),
        ];
        for change in changes {
            let bytes = request.with(change).bytes();
            let read = Request::parse(&bytes).unwrap();
            assert_eq!(
                (read.path, read.other, read.id),
                ("/내 폴더/a", "/b", u64::MAX)
            );
            assert_eq!(read.change(), Some(change));
            for length in 0..bytes.len() - "/b".len() {
                assert_eq!(Request::parse(&bytes[..length]), None, "{length}");
            }
        }
    }

    #[test]
    fn x_fr21_what_the_host_says_of_a_file_goes_whole() {
        let about = About {
            id: 1,
            born: -2,
            read: 3,
            changed: 4,
            size: 5,
            kind: 1,
            links: 6,
            read_only: 1,
            folds: 0,
        };
        let mut bytes = Vec::new();
        write_about(&about, &mut bytes);
        assert_eq!(Rest(&bytes).about(), Some(about));
        assert_eq!(Rest(&bytes[1..]).about(), None);
    }

    #[test]
    fn x_fr21_only_a_folder_that_is_offered_now_is_answered_for() {
        let folder = std::env::temp_dir().join(format!("dsx-offered-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("a"), b"a").unwrap();
        let offered = Offered::new();
        offered.add("one", &folder).unwrap();
        assert!(offered.add("one", &folder).is_err());
        let ask = |folder, path| {
            let request = Request {
                what: OPEN,
                how: For::Reading as u8,
                folder,
                path,
                ..Request::default()
            };
            offered
                .answer(&request.bytes(), None)
                .map(|(_, file)| file.is_some())
        };
        assert_eq!(ask(1, "/a"), Ok(true));
        assert_eq!(ask(1, "/../a"), Err(errno::ENOENT));
        assert_eq!(ask(2, "/a"), Err(errno::EIO));
        assert!(offered.remove("one"));
        assert!(!offered.remove("one"));
        assert_eq!(ask(1, "/a"), Err(errno::EIO));
        // The same folder again is another one: whoever kept the old number has nothing.
        offered.add("one", &folder).unwrap();
        assert_eq!(ask(1, "/a"), Err(errno::EIO));
        assert_eq!(ask(2, "/a"), Ok(true));
        std::fs::remove_dir_all(folder).unwrap();
    }
}
