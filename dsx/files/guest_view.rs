//! A guest's whole file tree, shown to the programs of the host by path (`\\dsx\Android` on
//! Windows), as WSL shows a distribution's at `\\wsl$`.
//!
//! A program inside the guest serves the tree, and the host asks it for each file. The
//! program runs as a user of the guest with few rights, so the guest's kernel decides what the
//! host may do: what that user may not read or change, the host may not either. Nothing here
//! decides it. The conversation is 9P2000.L, the protocol Linux's own 9p file system speaks,
//! over one connected stream.
//!
//! - [`Client`]: the host's side, on any host.
//! - `Server` (Linux and Android): the guest's side, over the real file tree. [`Places`] says
//!   where it starts and which names at the top stand for another folder.
//! - [`Guests`]: the guests' servers the host is connected to, one for each user, and the start
//!   of a user's guest when a program asks for its files while it is not running.
//! - `host` (Windows): the file system at `\\dsx\Android`, through WinFsp.
//!
//! The owner, the group and the mode of every file are the guest's own, both ways: a file the
//! host makes is made by the guest's user, with the guest's rules.

use std::collections::{HashMap, HashSet};
use std::io::{self, Read, Write};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

#[cfg(windows)]
#[path = "guest_view.mingw.rs"]
pub mod host;

/// The largest message either side sends: 256 KiB.
pub const MAX_MESSAGE: u32 = 256 * 1024;

/// The space a reply takes besides the data of a read or a directory listing: size, type, tag
/// and count.
const READ_HEADER: u32 = 11;

/// A Linux error number, which 9P2000.L carries.
pub type Errno = u32;

/// Linux error numbers.
pub mod errno {
    pub const EPERM: u32 = 1;
    pub const ENOENT: u32 = 2;
    pub const EIO: u32 = 5;
    pub const EBADF: u32 = 9;
    pub const EACCES: u32 = 13;
    pub const EEXIST: u32 = 17;
    pub const ENOTDIR: u32 = 20;
    pub const EISDIR: u32 = 21;
    pub const EINVAL: u32 = 22;
    pub const ENOSPC: u32 = 28;
    pub const EROFS: u32 = 30;
    pub const ENAMETOOLONG: u32 = 36;
    pub const ENOTEMPTY: u32 = 39;
    pub const EPROTO: u32 = 71;
    pub const EOPNOTSUPP: u32 = 95;
    /// The guest is not there to ask: the connection ended.
    pub const ENOTCONN: u32 = 107;
}

/// Message types.
mod kind {
    pub const RLERROR: u8 = 7;
    pub const TSTATFS: u8 = 8;
    pub const TLOPEN: u8 = 12;
    pub const TLCREATE: u8 = 14;
    pub const TGETATTR: u8 = 24;
    pub const TSETATTR: u8 = 26;
    pub const TREADDIR: u8 = 40;
    pub const TFSYNC: u8 = 50;
    pub const TMKDIR: u8 = 72;
    pub const TRENAMEAT: u8 = 74;
    pub const TUNLINKAT: u8 = 76;
    pub const TVERSION: u8 = 100;
    pub const TATTACH: u8 = 104;
    pub const TWALK: u8 = 110;
    pub const TREAD: u8 = 116;
    pub const TWRITE: u8 = 118;
    pub const TCLUNK: u8 = 120;
}

/// Linux open flags, as Tlopen and Tlcreate carry them.
pub mod open {
    pub const READ: u32 = 0o0;
    pub const WRITE: u32 = 0o1;
    pub const READ_WRITE: u32 = 0o2;
    pub const ACCESS: u32 = 0o3;
    pub const CREATE: u32 = 0o100;
    pub const EXCLUSIVE: u32 = 0o200;
    pub const TRUNCATE: u32 = 0o1000;
    pub const APPEND: u32 = 0o2000;
    pub const DIRECTORY: u32 = 0o200000;
}

/// Tunlinkat's flag for a folder.
pub const REMOVE_FOLDER: u32 = 0x200;

/// What a mode says a file is.
pub const S_IFMT: u32 = 0o170000;
pub const S_IFDIR: u32 = 0o040000;
pub const S_IFREG: u32 = 0o100000;
pub const S_IFLNK: u32 = 0o120000;

/// Tsetattr's valid bits.
mod set {
    pub const MODE: u32 = 0x1;
    pub const SIZE: u32 = 0x8;
    pub const ATIME: u32 = 0x10;
    pub const MTIME: u32 = 0x20;
    pub const ATIME_SET: u32 = 0x80;
    pub const MTIME_SET: u32 = 0x100;
}

/// Rgetattr's valid bits: the basic set.
const GETATTR_BASIC: u64 = 0x7ff;

/// The longest name a Linux file system takes, in bytes.
pub const MAX_NAME: usize = 255;

/// A point in time: seconds and nanoseconds since 1970.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Time {
    pub seconds: u64,
    pub nanos: u64,
}

/// What a file is and who it belongs to, as the guest's kernel says.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Attr {
    /// The type and the permission bits.
    pub mode: u32,
    pub uid: u32,
    pub gid: u32,
    pub links: u64,
    pub size: u64,
    /// A number no other file of the guest has at the same time.
    pub id: u64,
    pub accessed: Time,
    pub modified: Time,
    pub changed: Time,
}

impl Attr {
    pub fn is_folder(&self) -> bool {
        self.mode & S_IFMT == S_IFDIR
    }
}

/// What a file's attributes are changed to; `None` keeps one as it is.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Change {
    /// The permission bits.
    pub mode: Option<u32>,
    pub size: Option<u64>,
    pub accessed: Option<Time>,
    pub modified: Option<Time>,
}

/// One name in a folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    pub id: u64,
    pub folder: bool,
    /// Where the listing goes on after this name.
    pub next: u64,
}

/// The size of the guest's file system that holds a file.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Space {
    pub block: u32,
    pub blocks: u64,
    pub free: u64,
    pub available: u64,
}

/// Checks one name of a path: none may be empty, `.` or `..`, hold a folder separator or a
/// zero, or be longer than Linux takes.
pub fn check_name(name: &str) -> Result<(), Errno> {
    if name.is_empty() || name == "." || name == ".." || name.contains(['/', '\0']) {
        return Err(errno::EINVAL);
    }
    if name.len() > MAX_NAME {
        return Err(errno::ENAMETOOLONG);
    }
    Ok(())
}

/// Reads one field after another out of a message.
struct Input<'a> {
    bytes: &'a [u8],
}

impl<'a> Input<'a> {
    fn take(&mut self, count: usize) -> Result<&'a [u8], Errno> {
        if self.bytes.len() < count {
            return Err(errno::EPROTO);
        }
        let (taken, rest) = self.bytes.split_at(count);
        self.bytes = rest;
        Ok(taken)
    }
    fn u8(&mut self) -> Result<u8, Errno> {
        Ok(self.take(1)?[0])
    }
    fn u16(&mut self) -> Result<u16, Errno> {
        Ok(u16::from_le_bytes(
            self.take(2)?.try_into().unwrap_or_default(),
        ))
    }
    fn u32(&mut self) -> Result<u32, Errno> {
        Ok(u32::from_le_bytes(
            self.take(4)?.try_into().unwrap_or_default(),
        ))
    }
    fn u64(&mut self) -> Result<u64, Errno> {
        Ok(u64::from_le_bytes(
            self.take(8)?.try_into().unwrap_or_default(),
        ))
    }
    fn string(&mut self) -> Result<String, Errno> {
        let length = self.u16()? as usize;
        String::from_utf8(self.take(length)?.to_vec()).map_err(|_| errno::EINVAL)
    }
    fn qid(&mut self) -> Result<(u8, u64), Errno> {
        let kind = self.u8()?;
        let _version = self.u32()?;
        Ok((kind, self.u64()?))
    }
    fn time(&mut self) -> Result<Time, Errno> {
        Ok(Time {
            seconds: self.u64()?,
            nanos: self.u64()?,
        })
    }
}

/// Writes one field after another into a message.
#[derive(Default)]
struct Output(Vec<u8>);

impl Output {
    #[cfg(any(target_os = "linux", target_os = "android"))]
    fn u8(&mut self, value: u8) {
        self.0.push(value);
    }
    fn u16(&mut self, value: u16) {
        self.0.extend_from_slice(&value.to_le_bytes());
    }
    fn u32(&mut self, value: u32) {
        self.0.extend_from_slice(&value.to_le_bytes());
    }
    fn u64(&mut self, value: u64) {
        self.0.extend_from_slice(&value.to_le_bytes());
    }
    fn string(&mut self, value: &str) {
        self.u16(value.len() as u16);
        self.0.extend_from_slice(value.as_bytes());
    }
    fn bytes(&mut self, value: &[u8]) {
        self.0.extend_from_slice(value);
    }
    #[cfg(any(target_os = "linux", target_os = "android"))]
    fn qid(&mut self, folder: bool, id: u64) {
        self.u8(if folder { 0x80 } else { 0 });
        self.u32(0);
        self.u64(id);
    }
    fn time(&mut self, time: Time) {
        self.u64(time.seconds);
        self.u64(time.nanos);
    }
    /// The whole message: its size, its type and its tag before what was written.
    fn message(self, kind: u8, tag: u16) -> Vec<u8> {
        let mut message = Vec::with_capacity(self.0.len() + 7);
        message.extend_from_slice(&(self.0.len() as u32 + 7).to_le_bytes());
        message.push(kind);
        message.extend_from_slice(&tag.to_le_bytes());
        message.extend_from_slice(&self.0);
        message
    }
}

/// Reads one whole message from `stream`: `None` when the stream ended between messages.
fn read_message(stream: &mut impl Read) -> io::Result<Option<Vec<u8>>> {
    let mut size = [0u8; 4];
    match stream.read_exact(&mut size) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(error) => return Err(error),
    }
    let size = u32::from_le_bytes(size);
    if !(7..=MAX_MESSAGE + 64).contains(&size) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("a message of {size} bytes is not one of the file protocol's"),
        ));
    }
    let mut message = vec![0u8; size as usize];
    message[..4].copy_from_slice(&size.to_le_bytes());
    stream.read_exact(&mut message[4..])?;
    Ok(Some(message))
}

/// The host's side: asks the guest's server for its files, one request at a time.
pub struct Client<S> {
    stream: S,
    msize: u32,
    next_fid: u32,
    free_fids: Vec<u32>,
}

/// A file of the guest, as the client refers to it.
pub type Fid = u32;

/// The guest's top folder, which every [`Client`] has from the start.
pub const ROOT: Fid = 0;

impl<S: Read + Write> Client<S> {
    /// Begins the conversation on `stream`, as `user` (a name the server only logs).
    pub fn connect(stream: S, user: &str) -> Result<Client<S>, Errno> {
        let mut client = Client {
            stream,
            msize: MAX_MESSAGE,
            next_fid: ROOT + 1,
            free_fids: Vec::new(),
        };
        let mut out = Output::default();
        out.u32(MAX_MESSAGE);
        out.string("9P2000.L");
        let reply = client.ask(kind::TVERSION, out)?;
        let mut input = Input { bytes: &reply };
        client.msize = input.u32()?.clamp(4096, MAX_MESSAGE);
        if input.string()? != "9P2000.L" {
            return Err(errno::EPROTO);
        }
        let mut out = Output::default();
        out.u32(ROOT);
        out.u32(u32::MAX);
        out.string(user);
        out.string("");
        out.u32(u32::MAX);
        client.ask(kind::TATTACH, out)?;
        Ok(client)
    }

    /// The most data one read or write carries.
    pub fn most(&self) -> u32 {
        self.msize - READ_HEADER - 13
    }

    fn ask(&mut self, kind: u8, out: Output) -> Result<Vec<u8>, Errno> {
        let message = out.message(kind, 1);
        self.stream
            .write_all(&message)
            .and_then(|()| self.stream.flush())
            .map_err(|_| errno::ENOTCONN)?;
        let reply = read_message(&mut self.stream)
            .ok()
            .flatten()
            .ok_or(errno::ENOTCONN)?;
        let mut input = Input { bytes: &reply[4..] };
        let answered = input.u8()?;
        let _tag = input.u16()?;
        if answered == kind::RLERROR {
            return Err(input.u32()?);
        }
        if answered != kind + 1 {
            return Err(errno::EPROTO);
        }
        Ok(reply[7..].to_vec())
    }

    fn fid(&mut self) -> Fid {
        self.free_fids.pop().unwrap_or_else(|| {
            self.next_fid += 1;
            self.next_fid - 1
        })
    }

    /// The file at `names` below the top folder, as a new fid, and its attributes.
    pub fn walk(&mut self, names: &[&str]) -> Result<Fid, Errno> {
        for name in names {
            check_name(name)?;
        }
        self.walk_from(ROOT, names)
    }

    /// The file at `names` below the folder `start`, as a new fid.
    pub fn walk_from(&mut self, start: Fid, names: &[&str]) -> Result<Fid, Errno> {
        let fid = self.fid();
        let mut out = Output::default();
        out.u32(start);
        out.u32(fid);
        out.u16(names.len() as u16);
        for name in names {
            out.string(name);
        }
        let walked = self
            .ask(kind::TWALK, out)
            .and_then(|reply| Ok(Input { bytes: &reply }.u16()? as usize));
        match walked {
            Ok(count) if count == names.len() => Ok(fid),
            Ok(count) => {
                // A short walk makes no fid and says nothing of why the next name failed; that
                // name walked alone, from where the walk stopped, says it.
                self.free_fids.push(fid);
                let stopped = self.walk_from(start, &names[..count])?;
                let why = match self.walk_from(stopped, &names[count..=count]) {
                    Ok(fid) => {
                        let _ = self.clunk(fid);
                        errno::ENOENT
                    }
                    Err(code) => code,
                };
                let _ = self.clunk(stopped);
                Err(why)
            }
            Err(code) => {
                self.free_fids.push(fid);
                Err(code)
            }
        }
    }

    pub fn getattr(&mut self, fid: Fid) -> Result<Attr, Errno> {
        let mut out = Output::default();
        out.u32(fid);
        out.u64(GETATTR_BASIC);
        let reply = self.ask(kind::TGETATTR, out)?;
        let mut input = Input { bytes: &reply };
        let _valid = input.u64()?;
        let (_, id) = input.qid()?;
        let mode = input.u32()?;
        let uid = input.u32()?;
        let gid = input.u32()?;
        let links = input.u64()?;
        let _rdev = input.u64()?;
        let size = input.u64()?;
        let _block = input.u64()?;
        let _blocks = input.u64()?;
        let accessed = input.time()?;
        let modified = input.time()?;
        let changed = input.time()?;
        Ok(Attr {
            mode,
            uid,
            gid,
            links,
            size,
            id,
            accessed,
            modified,
            changed,
        })
    }

    pub fn setattr(&mut self, fid: Fid, change: Change) -> Result<(), Errno> {
        let mut valid = 0;
        let mut out = Output::default();
        out.u32(fid);
        if change.mode.is_some() {
            valid |= set::MODE;
        }
        if change.size.is_some() {
            valid |= set::SIZE;
        }
        if change.accessed.is_some() {
            valid |= set::ATIME | set::ATIME_SET;
        }
        if change.modified.is_some() {
            valid |= set::MTIME | set::MTIME_SET;
        }
        out.u32(valid);
        out.u32(change.mode.unwrap_or(0));
        out.u32(0);
        out.u32(0);
        out.u64(change.size.unwrap_or(0));
        out.time(change.accessed.unwrap_or_default());
        out.time(change.modified.unwrap_or_default());
        self.ask(kind::TSETATTR, out).map(drop)
    }

    /// Opens `fid` with Linux's open flags ([`open`]).
    pub fn open(&mut self, fid: Fid, flags: u32) -> Result<(), Errno> {
        let mut out = Output::default();
        out.u32(fid);
        out.u32(flags);
        self.ask(kind::TLOPEN, out).map(drop)
    }

    /// Makes the file `name` in the folder `folder` with the permission bits `mode`, and opens
    /// it with `flags`. `folder` stands for the new file from then on.
    pub fn create(&mut self, folder: Fid, name: &str, flags: u32, mode: u32) -> Result<(), Errno> {
        check_name(name)?;
        let mut out = Output::default();
        out.u32(folder);
        out.string(name);
        out.u32(flags);
        out.u32(mode);
        out.u32(u32::MAX);
        self.ask(kind::TLCREATE, out).map(drop)
    }

    /// A copy of `fid` that is not open.
    pub fn clone_fid(&mut self, fid: Fid) -> Result<Fid, Errno> {
        let copy = self.fid();
        let mut out = Output::default();
        out.u32(fid);
        out.u32(copy);
        out.u16(0);
        match self.ask(kind::TWALK, out) {
            Ok(_) => Ok(copy),
            Err(code) => {
                self.free_fids.push(copy);
                Err(code)
            }
        }
    }

    pub fn read(&mut self, fid: Fid, offset: u64, count: u32) -> Result<Vec<u8>, Errno> {
        let mut out = Output::default();
        out.u32(fid);
        out.u64(offset);
        out.u32(count.min(self.most()));
        let reply = self.ask(kind::TREAD, out)?;
        let mut input = Input { bytes: &reply };
        let length = input.u32()? as usize;
        Ok(input.take(length)?.to_vec())
    }

    /// Writes as much of `data` as one message carries, and says how much that was.
    pub fn write(&mut self, fid: Fid, offset: u64, data: &[u8]) -> Result<u32, Errno> {
        let data = &data[..data.len().min(self.most() as usize)];
        let mut out = Output::default();
        out.u32(fid);
        out.u64(offset);
        out.u32(data.len() as u32);
        out.bytes(data);
        let reply = self.ask(kind::TWRITE, out)?;
        Input { bytes: &reply }.u32()
    }

    /// The names of the open folder `fid` from `offset` on, as many as one message carries:
    /// none at the end.
    pub fn readdir(&mut self, fid: Fid, offset: u64) -> Result<Vec<Entry>, Errno> {
        let mut out = Output::default();
        out.u32(fid);
        out.u64(offset);
        out.u32(self.most());
        let reply = self.ask(kind::TREADDIR, out)?;
        let mut input = Input { bytes: &reply };
        let length = input.u32()? as usize;
        let mut input = Input {
            bytes: input.take(length)?,
        };
        let mut entries = Vec::new();
        while !input.bytes.is_empty() {
            let (qid_kind, id) = input.qid()?;
            let next = input.u64()?;
            let _type = input.u8()?;
            let name = input.string()?;
            entries.push(Entry {
                name,
                id,
                folder: qid_kind & 0x80 != 0,
                next,
            });
        }
        Ok(entries)
    }

    pub fn mkdir(&mut self, folder: Fid, name: &str, mode: u32) -> Result<(), Errno> {
        check_name(name)?;
        let mut out = Output::default();
        out.u32(folder);
        out.string(name);
        out.u32(mode);
        out.u32(u32::MAX);
        self.ask(kind::TMKDIR, out).map(drop)
    }

    /// Removes `name` from `folder`: a folder with [`REMOVE_FOLDER`] in `flags`.
    pub fn unlink(&mut self, folder: Fid, name: &str, flags: u32) -> Result<(), Errno> {
        check_name(name)?;
        let mut out = Output::default();
        out.u32(folder);
        out.string(name);
        out.u32(flags);
        self.ask(kind::TUNLINKAT, out).map(drop)
    }

    pub fn rename(&mut self, from: Fid, old: &str, to: Fid, new: &str) -> Result<(), Errno> {
        check_name(old)?;
        check_name(new)?;
        let mut out = Output::default();
        out.u32(from);
        out.string(old);
        out.u32(to);
        out.string(new);
        self.ask(kind::TRENAMEAT, out).map(drop)
    }

    pub fn statfs(&mut self, fid: Fid) -> Result<Space, Errno> {
        let mut out = Output::default();
        out.u32(fid);
        let reply = self.ask(kind::TSTATFS, out)?;
        let mut input = Input { bytes: &reply };
        let _type = input.u32()?;
        let block = input.u32()?;
        let blocks = input.u64()?;
        let free = input.u64()?;
        let available = input.u64()?;
        Ok(Space {
            block,
            blocks,
            free,
            available,
        })
    }

    pub fn fsync(&mut self, fid: Fid) -> Result<(), Errno> {
        let mut out = Output::default();
        out.u32(fid);
        out.u32(0);
        self.ask(kind::TFSYNC, out).map(drop)
    }

    /// Lets go of `fid`, open or not.
    pub fn clunk(&mut self, fid: Fid) -> Result<(), Errno> {
        let mut out = Output::default();
        out.u32(fid);
        let result = self.ask(kind::TCLUNK, out).map(drop);
        if result != Err(errno::ENOTCONN) {
            self.free_fids.push(fid);
        }
        result
    }
}

/// A connected stream to a guest's server.
pub trait Stream: Read + Write + Send {}

impl<T: Read + Write + Send> Stream for T {}

/// A guest's server, as the host's requests reach it: one at a time.
pub type Linked = Mutex<Client<Box<dyn Stream>>>;

/// How long a request waits for the server of a guest that is starting: as long as a guest
/// takes to boot on a slow computer.
pub const START_WAIT: Duration = Duration::from_secs(120);

/// The number by which the host says, as for a device port it listens on, that it waits for the
/// guest's server ([`Guests::until_rest`]). Nothing listens on it: the server reaches the host
/// by its device.
pub const SERVER_PORT: u32 = 5606;

/// Whether a user's guest runs (or is starting).
pub type Running = Box<dyn Fn(&str) -> bool + Send + Sync>;

/// Has a user's guest start its server.
pub type Ask = Box<dyn Fn(&str) + Send + Sync>;

/// The guests' servers the host is connected to, one for each user.
///
/// A guest's server connects to the host once it has booted, and stays connected while the
/// guest runs. A request for the files of a user whose guest is starting waits for its server,
/// at most `wait`. A stopped guest is not started: whatever reaches the files (a file manager,
/// a search indexer) is not the user asking for their guest, and a stop the user asked for
/// holds. What the user opens the files from (the file manager's entry, the command line)
/// starts the guest first.
pub struct Guests {
    linked: Mutex<Connected>,
    came: Condvar,
    running: Running,
    wait: Duration,
    /// A server is let go of once nothing of its guest's is open ([`Guests::on_demand`]).
    on_demand: bool,
    /// Has a user's guest start its server again ([`Guests::until_rest`]).
    ask: Option<Ask>,
    /// What takes each user's guest's connections.
    taking: Mutex<HashMap<String, Taking>>,
}

#[derive(Default)]
struct Connected {
    by_user: HashMap<String, Arc<Linked>>,
    /// The user whose guest connected last.
    latest: Option<String>,
    /// The users whose server ended because nothing used it as their guest came to rest.
    rested: HashSet<String>,
}

fn lock<T: ?Sized>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

impl Guests {
    pub fn new(running: Running, wait: Duration) -> Arc<Guests> {
        Guests::made(running, wait, false, None)
    }

    /// Guests that start their server with them, and whose server ends as the guest comes to
    /// rest ([`Guests::at_rest`]) with nothing of it open. The next request has `ask` start it
    /// again, and waits for it.
    pub fn until_rest(running: Running, ask: Ask, wait: Duration) -> Arc<Guests> {
        Guests::made(running, wait, false, Some(ask))
    }

    /// Guests whose servers run only while something of theirs is open: `ask` has the user's
    /// guest start its server, and says whether that guest runs at all. When the last file is
    /// closed the connection ends, and the guest's server with it.
    pub fn on_demand(ask: Running, wait: Duration) -> Arc<Guests> {
        Guests::made(ask, wait, true, None)
    }

    fn made(running: Running, wait: Duration, on_demand: bool, ask: Option<Ask>) -> Arc<Guests> {
        Arc::new(Guests {
            linked: Mutex::default(),
            came: Condvar::new(),
            running,
            wait,
            on_demand,
            ask,
            taking: Mutex::default(),
        })
    }

    /// Takes the connections `user`'s guest opens for its server on `listener`, for as long as
    /// these guests are kept, in place of any listener of the user's before.
    pub fn take_from(
        self: &Arc<Self>,
        user: &str,
        listener: Box<dyn dsx_transport::Listener>,
    ) -> io::Result<()> {
        let taking = Taking::start(Arc::downgrade(self), user, listener)?;
        let older = lock(&self.taking).insert(user.to_string(), taking);
        drop(older);
        Ok(())
    }

    /// A connection that `user`'s guest opened: the conversation begins on it, and from then
    /// on it serves the user's requests, in place of any connection before it.
    pub fn offer(&self, user: &str, stream: Box<dyn Stream>) -> Result<(), Errno> {
        let client = Client::connect(stream, user)?;
        let mut linked = lock(&self.linked);
        linked
            .by_user
            .insert(user.to_string(), Arc::new(Mutex::new(client)));
        linked.latest = Some(user.to_string());
        linked.rested.remove(user);
        drop(linked);
        self.came.notify_all();
        Ok(())
    }

    /// `user`'s guest's server, waited for while the guest starts; [`errno::ENOTCONN`] when the
    /// guest is stopped or its server does not come.
    pub fn of(&self, user: &str) -> Result<Arc<Linked>, Errno> {
        if let Some(linked) = lock(&self.linked).by_user.get(user) {
            return Ok(Arc::clone(linked));
        }
        if !(self.running)(user) {
            return Err(errno::ENOTCONN);
        }
        let deadline = Instant::now() + self.wait;
        // The first request after a rest has the server start, and the others wait with it.
        let asked = lock(&self.linked).rested.remove(user);
        if let (true, Some(ask)) = (asked, &self.ask) {
            ask(user);
        }
        let mut linked = lock(&self.linked);
        loop {
            if let Some(found) = linked.by_user.get(user) {
                return Ok(Arc::clone(found));
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                if asked {
                    // The next request asks again.
                    linked.rested.insert(user.to_string());
                }
                return Err(errno::ENOTCONN);
            }
            linked = self
                .came
                .wait_timeout(linked, left)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
    }

    /// Forgets `server`, which said its guest is gone, unless a newer connection of `user`'s
    /// guest took its place already.
    pub fn gone(&self, user: &str, server: &Arc<Linked>) {
        let mut linked = lock(&self.linked);
        if linked
            .by_user
            .get(user)
            .is_some_and(|kept| Arc::ptr_eq(kept, server))
        {
            linked.by_user.remove(user);
        }
    }

    /// Something of `user`'s guest was closed, and its hold on the server dropped. Where servers
    /// run on demand and nothing else holds this one, its connection ends.
    pub fn unused(&self, user: &str) {
        if self.on_demand {
            self.end_unused(user);
        }
    }

    /// `user`'s guest came to rest: its server ends, unless something of the guest's is open.
    pub fn at_rest(&self, user: &str) {
        if self.ask.is_some() {
            self.end_unused(user);
        }
    }

    /// Ends the connection to `user`'s guest's server if nothing holds it, and the server with it.
    fn end_unused(&self, user: &str) {
        let mut linked = lock(&self.linked);
        let free = |server: &Arc<Linked>| Arc::strong_count(server) == 1;
        let ended = if linked.by_user.get(user).is_some_and(free) {
            linked.rested.insert(user.to_string());
            linked.by_user.remove(user)
        } else {
            None
        };
        // The connection is closed without the lock: another user's file may be asked for.
        drop(linked);
        drop(ended);
    }

    /// The server of the guest that connected last, if it is still connected: a question that
    /// names no user (the size of the file system as a whole) is answered by it. Every guest's
    /// storage is the host's own disk, so each would give the same answer.
    pub fn latest(&self) -> Option<Arc<Linked>> {
        let linked = lock(&self.linked);
        let user = linked.latest.as_ref()?;
        linked.by_user.get(user).cloned()
    }
}

/// A connection of the host's transport, carrying bytes as they are, as the stream a
/// [`Client`] speaks on.
pub struct ConnectionStream {
    connection: Box<dyn dsx_transport::Connection>,
    /// What came and was not read yet, from a transport that hands out what came as a whole.
    rest: Vec<u8>,
    _hold: Option<dsx_transport::accept_wait::Hold>,
}

impl ConnectionStream {
    pub fn new(connection: Box<dyn dsx_transport::Connection>) -> ConnectionStream {
        ConnectionStream {
            connection,
            rest: Vec::new(),
            _hold: None,
        }
    }
}

impl Read for ConnectionStream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        use dsx_transport::TransportError;
        if self.rest.is_empty() {
            match self.connection.recv_into(buf) {
                Some(Ok(read)) => return Ok(read),
                Some(Err(TransportError::Closed)) => return Ok(0),
                Some(Err(error)) => return Err(io::Error::other(error)),
                None => match self.connection.recv(None) {
                    Ok(came) => self.rest = came,
                    Err(TransportError::Closed) => return Ok(0),
                    Err(error) => return Err(io::Error::other(error)),
                },
            }
        }
        let count = buf.len().min(self.rest.len());
        buf[..count].copy_from_slice(&self.rest[..count]);
        self.rest.drain(..count);
        Ok(count)
    }
}

impl Write for ConnectionStream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self.connection.send(buf) {
            Ok(()) => Ok(buf.len()),
            Err(dsx_transport::TransportError::Closed) => Err(io::ErrorKind::BrokenPipe.into()),
            Err(error) => Err(io::Error::other(error)),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Takes the connections a user's guest opens for its server and offers each to the guests it
/// was started for, until dropped.
struct Taking {
    stop: dsx_transport::Stop,
    accepting: Option<std::thread::JoinHandle<()>>,
}

impl Taking {
    fn start(
        guests: std::sync::Weak<Guests>,
        user: &str,
        mut listener: Box<dyn dsx_transport::Listener>,
    ) -> io::Result<Taking> {
        let stop = dsx_transport::Stop::new();
        let (stopped, user) = (stop.clone(), user.to_string());
        let accepting = std::thread::Builder::new()
            .name("dsx-guest-view".into())
            .spawn(move || {
                let ended = dsx_transport::accept_wait::accept_until_stopped(
                    &mut *listener,
                    &stopped,
                    |error| {
                        if *error != dsx_transport::TransportError::Closed {
                            eprintln!("{user}: the guest's files cannot be taken: {error}");
                        }
                    },
                    |connection, hold| {
                        let mut stream = ConnectionStream::new(connection);
                        stream._hold = Some(hold);
                        let Some(guests) = guests.upgrade() else {
                            return;
                        };
                        if let Err(why) = guests.offer(&user, Box::new(stream)) {
                            eprintln!(
                                "{user}: the guest's file server did not answer as 9P2000.L \
                                 (error {why})"
                            );
                        }
                    },
                );
                if let Err(error) = ended {
                    eprintln!("{user}: the guest's files are taken no more: {error}");
                }
            })?;
        Ok(Taking {
            stop,
            accepting: Some(accepting),
        })
    }
}

impl Drop for Taking {
    fn drop(&mut self) {
        self.stop.stop();
        if let Some(accepting) = self.accepting.take() {
            // The guests may end on the accepting thread itself, which then ends by itself.
            if accepting.thread().id() != std::thread::current().id() {
                let _ = accepting.join();
            }
        }
    }
}

/// Where the guest's server starts, and the names at the top that stand for another folder.
#[derive(Debug, Clone)]
pub struct Places {
    pub root: std::path::PathBuf,
    /// A name at the top, and the folder it stands for. The name is listed as a folder
    /// whether or not the top has it.
    pub instead: Vec<(String, std::path::PathBuf)>,
}

#[cfg(any(target_os = "linux", target_os = "android"))]
pub use server::{serve, Server};

#[cfg(any(target_os = "linux", target_os = "android"))]
mod server {
    use std::collections::HashMap;
    use std::fs::{File, Metadata, OpenOptions};
    use std::io::{self, Read, Write};
    use std::os::unix::fs::{
        DirBuilderExt, DirEntryExt, FileExt, MetadataExt, OpenOptionsExt, PermissionsExt,
    };
    use std::path::PathBuf;
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    use super::*;

    /// A file the host refers to by a number of its choosing.
    struct Held {
        path: PathBuf,
        open: Option<Opened>,
    }

    enum Opened {
        File(File),
        /// A folder's names, read when it was opened.
        Folder(Vec<Entry>),
    }

    /// The guest's side of the conversation, over the real file tree as this process's user.
    pub struct Server {
        places: Places,
        fids: HashMap<u32, Held>,
        msize: u32,
    }

    /// Answers the host on `stream` until it ends. Every request is made with this process's
    /// own rights, so the kernel refuses what its user may not do.
    pub fn serve(mut stream: impl Read + Write, places: Places) -> io::Result<()> {
        let mut server = Server::new(places);
        while let Some(request) = read_message(&mut stream)? {
            let reply = server.handle(&request);
            stream.write_all(&reply)?;
            stream.flush()?;
        }
        Ok(())
    }

    impl Server {
        pub fn new(places: Places) -> Server {
            Server {
                places,
                fids: HashMap::new(),
                msize: MAX_MESSAGE,
            }
        }

        /// The reply to one whole message.
        pub fn handle(&mut self, request: &[u8]) -> Vec<u8> {
            let mut input = Input { bytes: request };
            let (Ok(_size), Ok(kind), Ok(tag)) = (input.u32(), input.u8(), input.u16()) else {
                return error(0xffff, errno::EPROTO);
            };
            match self.answer(kind, &mut input) {
                Ok(out) => out.message(kind + 1, tag),
                Err(code) => error(tag, code),
            }
        }

        fn answer(&mut self, kind: u8, input: &mut Input<'_>) -> Result<Output, Errno> {
            match kind {
                kind::TVERSION => self.version(input),
                kind::TATTACH => self.attach(input),
                kind::TWALK => self.walk(input),
                kind::TGETATTR => self.getattr(input),
                kind::TSETATTR => self.setattr(input),
                kind::TLOPEN => self.lopen(input),
                kind::TLCREATE => self.lcreate(input),
                kind::TREAD => self.read(input),
                kind::TWRITE => self.write(input),
                kind::TREADDIR => self.readdir(input),
                kind::TMKDIR => self.mkdir(input),
                kind::TUNLINKAT => self.unlinkat(input),
                kind::TRENAMEAT => self.renameat(input),
                kind::TSTATFS => self.statfs(input),
                kind::TFSYNC => {
                    let fid = input.u32()?;
                    if let Some(Opened::File(file)) = self.held(fid)?.open.as_ref() {
                        file.sync_all().map_err(code)?;
                    }
                    Ok(Output::default())
                }
                kind::TCLUNK => {
                    let fid = input.u32()?;
                    self.fids.remove(&fid).ok_or(errno::EBADF)?;
                    Ok(Output::default())
                }
                _ => Err(errno::EOPNOTSUPP),
            }
        }

        fn held(&self, fid: u32) -> Result<&Held, Errno> {
            self.fids.get(&fid).ok_or(errno::EBADF)
        }

        fn version(&mut self, input: &mut Input<'_>) -> Result<Output, Errno> {
            let msize = input.u32()?;
            let version = input.string()?;
            self.fids.clear();
            self.msize = msize.clamp(4096, MAX_MESSAGE);
            let mut out = Output::default();
            out.u32(self.msize);
            out.string(if version.starts_with("9P2000.L") {
                "9P2000.L"
            } else {
                "unknown"
            });
            Ok(out)
        }

        fn attach(&mut self, input: &mut Input<'_>) -> Result<Output, Errno> {
            let fid = input.u32()?;
            let path = self.places.root.clone();
            let metadata = std::fs::metadata(&path).map_err(code)?;
            self.fids.insert(fid, Held { path, open: None });
            let mut out = Output::default();
            out.qid(true, metadata.ino());
            Ok(out)
        }

        /// The folder `name` stands for in `folder`: another one at the top, or its own.
        fn below(&self, folder: &std::path::Path, name: &str) -> PathBuf {
            if folder == self.places.root {
                if let Some((_, instead)) = self.places.instead.iter().find(|(n, _)| n == name) {
                    return instead.clone();
                }
            }
            folder.join(name)
        }

        fn walk(&mut self, input: &mut Input<'_>) -> Result<Output, Errno> {
            let fid = input.u32()?;
            let newfid = input.u32()?;
            let count = input.u16()?;
            let mut names = Vec::with_capacity(count as usize);
            for _ in 0..count {
                names.push(input.string()?);
            }
            let mut path = self.held(fid)?.path.clone();
            let mut qids = Vec::new();
            for name in &names {
                let next = check_name(name).map(|()| self.below(&path, name));
                match next.and_then(|next| Ok((attributes(&next)?, next))) {
                    Ok((metadata, next)) => {
                        qids.push((metadata.is_dir(), metadata.ino()));
                        path = next;
                    }
                    // The first name failing fails the walk; a later one ends it short.
                    Err(failed) if qids.is_empty() && !names.is_empty() => return Err(failed),
                    Err(_) => break,
                }
            }
            if qids.len() == names.len() {
                self.fids.insert(newfid, Held { path, open: None });
            }
            let mut out = Output::default();
            out.u16(qids.len() as u16);
            for (folder, id) in qids {
                out.qid(folder, id);
            }
            Ok(out)
        }

        fn getattr(&mut self, input: &mut Input<'_>) -> Result<Output, Errno> {
            let fid = input.u32()?;
            let _mask = input.u64()?;
            let metadata = attributes(&self.held(fid)?.path)?;
            let mut out = Output::default();
            out.u64(GETATTR_BASIC);
            out.qid(metadata.is_dir(), metadata.ino());
            out.u32(metadata.mode());
            out.u32(metadata.uid());
            out.u32(metadata.gid());
            out.u64(metadata.nlink());
            out.u64(metadata.rdev());
            out.u64(metadata.size());
            out.u64(metadata.blksize());
            out.u64(metadata.blocks());
            for (seconds, nanos) in [
                (metadata.atime(), metadata.atime_nsec()),
                (metadata.mtime(), metadata.mtime_nsec()),
                (metadata.ctime(), metadata.ctime_nsec()),
            ] {
                out.u64(seconds.max(0) as u64);
                out.u64(nanos.max(0) as u64);
            }
            // Birth time, generation and data version: not asked for.
            out.time(Time::default());
            out.u64(0);
            out.u64(0);
            Ok(out)
        }

        fn setattr(&mut self, input: &mut Input<'_>) -> Result<Output, Errno> {
            let fid = input.u32()?;
            let valid = input.u32()?;
            let mode = input.u32()?;
            let _uid = input.u32()?;
            let _gid = input.u32()?;
            let size = input.u64()?;
            let accessed = input.time()?;
            let modified = input.time()?;
            let path = self.held(fid)?.path.clone();
            if valid & set::MODE != 0 {
                std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode & 0o7777))
                    .map_err(code)?;
            }
            if valid & set::SIZE != 0 {
                let file = OpenOptions::new().write(true).open(&path).map_err(code)?;
                file.set_len(size).map_err(code)?;
            }
            if valid & (set::ATIME | set::MTIME) != 0 {
                let when = |time: Time, given: bool| {
                    if given {
                        UNIX_EPOCH + Duration::new(time.seconds, time.nanos.min(999_999_999) as u32)
                    } else {
                        SystemTime::now()
                    }
                };
                let mut times = std::fs::FileTimes::new();
                if valid & set::ATIME != 0 {
                    times = times.set_accessed(when(accessed, valid & set::ATIME_SET != 0));
                }
                if valid & set::MTIME != 0 {
                    times = times.set_modified(when(modified, valid & set::MTIME_SET != 0));
                }
                File::open(&path)
                    .and_then(|file| file.set_times(times))
                    .map_err(code)?;
            }
            Ok(Output::default())
        }

        fn lopen(&mut self, input: &mut Input<'_>) -> Result<Output, Errno> {
            let fid = input.u32()?;
            let flags = input.u32()?;
            let path = self.held(fid)?.path.clone();
            let metadata = attributes(&path)?;
            let opened = if metadata.is_dir() {
                if flags & open::ACCESS != open::READ {
                    return Err(errno::EISDIR);
                }
                Opened::Folder(self.entries(&path)?)
            } else {
                Opened::File(options(flags).open(&path).map_err(code)?)
            };
            self.fids.get_mut(&fid).ok_or(errno::EBADF)?.open = Some(opened);
            let mut out = Output::default();
            out.qid(metadata.is_dir(), metadata.ino());
            out.u32(self.msize - READ_HEADER - 13);
            Ok(out)
        }

        fn lcreate(&mut self, input: &mut Input<'_>) -> Result<Output, Errno> {
            let fid = input.u32()?;
            let name = input.string()?;
            let flags = input.u32()?;
            let mode = input.u32()?;
            let _gid = input.u32()?;
            check_name(&name)?;
            let path = self.below(&self.held(fid)?.path, &name);
            let file = options(flags | open::CREATE)
                .mode(mode & 0o7777)
                .open(&path)
                .map_err(code)?;
            let metadata = file.metadata().map_err(code)?;
            let held = self.fids.get_mut(&fid).ok_or(errno::EBADF)?;
            held.path = path;
            held.open = Some(Opened::File(file));
            let mut out = Output::default();
            out.qid(false, metadata.ino());
            out.u32(self.msize - READ_HEADER - 13);
            Ok(out)
        }

        fn read(&mut self, input: &mut Input<'_>) -> Result<Output, Errno> {
            let fid = input.u32()?;
            let offset = input.u64()?;
            let count = input.u32()?.min(self.msize - READ_HEADER);
            let Some(Opened::File(file)) = self.held(fid)?.open.as_ref() else {
                return Err(errno::EBADF);
            };
            let mut data = vec![0u8; count as usize];
            let mut filled = 0;
            while filled < data.len() {
                match file.read_at(&mut data[filled..], offset + filled as u64) {
                    Ok(0) => break,
                    Ok(read) => filled += read,
                    Err(failed) if failed.kind() == io::ErrorKind::Interrupted => continue,
                    Err(failed) => return Err(code(failed)),
                }
            }
            let mut out = Output::default();
            out.u32(filled as u32);
            out.bytes(&data[..filled]);
            Ok(out)
        }

        fn write(&mut self, input: &mut Input<'_>) -> Result<Output, Errno> {
            let fid = input.u32()?;
            let offset = input.u64()?;
            let count = input.u32()?;
            let data = input.take(count as usize)?;
            let Some(Opened::File(file)) = self.held(fid)?.open.as_ref() else {
                return Err(errno::EBADF);
            };
            file.write_all_at(data, offset).map_err(code)?;
            let mut out = Output::default();
            out.u32(count);
            Ok(out)
        }

        /// The names in `folder`, those that stand for another folder at the top included.
        fn entries(&self, folder: &std::path::Path) -> Result<Vec<Entry>, Errno> {
            let mut entries = Vec::new();
            let mut taken = Vec::new();
            if folder == self.places.root {
                for (name, instead) in &self.places.instead {
                    let id = std::fs::metadata(instead).map(|m| m.ino()).unwrap_or(0);
                    entries.push((name.clone(), id, true));
                    taken.push(name.clone());
                }
            }
            for entry in std::fs::read_dir(folder).map_err(code)? {
                let entry = entry.map_err(code)?;
                let Ok(name) = entry.file_name().into_string() else {
                    continue;
                };
                if taken.contains(&name) {
                    continue;
                }
                let path = entry.path();
                // Through a link to what it points at; a link that leads nowhere is a file.
                let (id, folder) = match attributes(&path) {
                    Ok(metadata) => (metadata.ino(), metadata.is_dir()),
                    Err(_) => (entry.ino(), false),
                };
                entries.push((name, id, folder));
            }
            Ok(entries
                .into_iter()
                .enumerate()
                .map(|(index, (name, id, folder))| Entry {
                    name,
                    id,
                    folder,
                    next: index as u64 + 1,
                })
                .collect())
        }

        fn readdir(&mut self, input: &mut Input<'_>) -> Result<Output, Errno> {
            let fid = input.u32()?;
            let offset = input.u64()?;
            let count = input.u32()?.min(self.msize - READ_HEADER) as usize;
            let Some(Opened::Folder(list)) = self.held(fid)?.open.as_ref() else {
                return Err(errno::ENOTDIR);
            };
            let mut data = Output::default();
            for item in list.iter().skip(offset as usize) {
                if data.0.len() + 13 + 8 + 1 + 2 + item.name.len() > count {
                    break;
                }
                data.qid(item.folder, item.id);
                data.u64(item.next);
                data.u8(if item.folder { 4 } else { 8 });
                data.string(&item.name);
            }
            let mut out = Output::default();
            out.u32(data.0.len() as u32);
            out.bytes(&data.0);
            Ok(out)
        }

        fn mkdir(&mut self, input: &mut Input<'_>) -> Result<Output, Errno> {
            let fid = input.u32()?;
            let name = input.string()?;
            let mode = input.u32()?;
            let _gid = input.u32()?;
            check_name(&name)?;
            let path = self.below(&self.held(fid)?.path, &name);
            std::fs::DirBuilder::new()
                .mode(mode & 0o7777)
                .create(&path)
                .map_err(code)?;
            let metadata = attributes(&path)?;
            let mut out = Output::default();
            out.qid(true, metadata.ino());
            Ok(out)
        }

        fn unlinkat(&mut self, input: &mut Input<'_>) -> Result<Output, Errno> {
            let fid = input.u32()?;
            let name = input.string()?;
            let flags = input.u32()?;
            check_name(&name)?;
            let path = self.held(fid)?.path.join(&name);
            if flags & REMOVE_FOLDER != 0 {
                std::fs::remove_dir(&path)
            } else {
                std::fs::remove_file(&path)
            }
            .map_err(code)?;
            Ok(Output::default())
        }

        fn renameat(&mut self, input: &mut Input<'_>) -> Result<Output, Errno> {
            let from = input.u32()?;
            let old = input.string()?;
            let to = input.u32()?;
            let new = input.string()?;
            check_name(&old)?;
            check_name(&new)?;
            let old = self.held(from)?.path.join(&old);
            let new = self.held(to)?.path.join(&new);
            std::fs::rename(&old, &new).map_err(code)?;
            Ok(Output::default())
        }

        fn statfs(&mut self, input: &mut Input<'_>) -> Result<Output, Errno> {
            use std::os::unix::ffi::OsStrExt;
            let fid = input.u32()?;
            let path = self.held(fid)?.path.clone();
            let name =
                std::ffi::CString::new(path.as_os_str().as_bytes()).map_err(|_| errno::EINVAL)?;
            // SAFETY: a path that ends with a zero, and a structure for the call to fill.
            let mut space: libc::statvfs = unsafe { std::mem::zeroed() };
            if unsafe { libc::statvfs(name.as_ptr(), &mut space) } != 0 {
                return Err(code(io::Error::last_os_error()));
            }
            let mut out = Output::default();
            out.u32(0x0102_1997);
            out.u32(space.f_bsize as u32);
            out.u64(space.f_blocks as u64);
            out.u64(space.f_bfree as u64);
            out.u64(space.f_bavail as u64);
            out.u64(space.f_files as u64);
            out.u64(space.f_ffree as u64);
            out.u64(space.f_fsid as u64);
            out.u32(space.f_namemax as u32);
            Ok(out)
        }
    }

    /// What `path` is: what a link points at, or the link itself when it leads nowhere.
    fn attributes(path: &std::path::Path) -> Result<Metadata, Errno> {
        std::fs::metadata(path)
            .or_else(|failed| std::fs::symlink_metadata(path).map_err(|_| failed))
            .map_err(code)
    }

    fn options(flags: u32) -> OpenOptions {
        let mut options = OpenOptions::new();
        match flags & open::ACCESS {
            open::WRITE => options.write(true),
            open::READ_WRITE => options.read(true).write(true),
            _ => options.read(true),
        };
        if flags & open::CREATE != 0 {
            options.create(true);
            if flags & open::EXCLUSIVE != 0 {
                options.create_new(true);
            }
        }
        if flags & open::TRUNCATE != 0 {
            options.truncate(true);
        }
        if flags & open::APPEND != 0 {
            options.append(true);
        }
        options
    }

    /// The kernel's own error number, which is what the host is told.
    fn code(failed: io::Error) -> Errno {
        failed
            .raw_os_error()
            .map_or(errno::EIO, |number| number as Errno)
    }

    fn error(tag: u16, code: Errno) -> Vec<u8> {
        let mut out = Output::default();
        out.u32(code);
        out.message(kind::RLERROR, tag)
    }
}
