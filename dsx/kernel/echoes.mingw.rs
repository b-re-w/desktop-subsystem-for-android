//! Echo requests through Windows' ICMP functions, which the program's own guest process sends.
//!
//! Windows' handle for echo requests is no object of the host's that another process can be
//! given: it lives in the memory of the process that opened it. So the guest process opens one
//! ([`serve`]), and the kernel's process hands it each request over a pipe between the two
//! ([`Relay`]), each message whole. Each end reads with the thread pool, which says when a
//! message came: no thread waits for one.
//!
//! Windows refuses its functions for this to a program in an app container. There a process beside
//! the container opens the handle and has the pipe's other end ([`Serving`]), for the guest
//! processes and the kernel's process alike are inside.
//!
//! Each request has an event that Windows sets when its answer came or it gave up, and the
//! thread pool waits for that event: nothing here waits or looks again.

use super::{wire, Answer, Asker, Came, Request, What, GONE, OPTIONS};
use crate::links::host::Busy;
use crate::links::sockets::error_number;
use std::collections::HashMap;
use std::ffi::c_void;
use std::hash::{BuildHasher, RandomState};
use std::io;
use std::mem::size_of;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, Weak};
use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_INVALID_PARAMETER, ERROR_IO_PENDING, ERROR_MORE_DATA,
    ERROR_NOT_ENOUGH_MEMORY, ERROR_NO_DATA, ERROR_PIPE_CONNECTED, GENERIC_READ, GENERIC_WRITE,
    HANDLE, INVALID_HANDLE_VALUE,
};
use windows_sys::Win32::NetworkManagement::IpHelper::{
    Icmp6CreateFile, Icmp6ParseReplies, Icmp6SendEcho2, IcmpCloseHandle, IcmpCreateFile,
    IcmpParseReplies, IcmpSendEcho2, ICMPV6_ECHO_REPLY_LH, ICMP_ECHO_REPLY, IP_BAD_DESTINATION,
    IP_DEST_ADDR_UNREACHABLE, IP_DEST_NET_UNREACHABLE, IP_DEST_PORT_UNREACHABLE,
    IP_DEST_PROHIBITED, IP_DEST_SCOPE_MISMATCH, IP_DEST_UNREACHABLE, IP_FLAG_DF, IP_NO_RESOURCES,
    IP_OPTION_INFORMATION, IP_PACKET_TOO_BIG, IP_PARAM_PROBLEM, IP_SOURCE_QUENCH, IP_SUCCESS,
    IP_TTL_EXPIRED_REASSEM, IP_TTL_EXPIRED_TRANSIT,
};
use windows_sys::Win32::Networking::WinSock::{AF_INET6, IN6_ADDR, IN6_ADDR_0, SOCKADDR_IN6};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, ReadFile, WriteFile, FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED,
    OPEN_EXISTING, PIPE_ACCESS_DUPLEX, SECURITY_ANONYMOUS, SECURITY_SQOS_PRESENT,
};
use windows_sys::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, SetNamedPipeHandleState, PIPE_READMODE_MESSAGE,
    PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_MESSAGE,
};
use windows_sys::Win32::System::Threading::{
    CloseThreadpoolWait, CreateEventW, CreateThreadpoolWait, SetThreadpoolWait,
    WaitForSingleObject, INFINITE, PTP_CALLBACK_INSTANCE, PTP_WAIT,
};
use windows_sys::Win32::System::IO::{GetOverlappedResult, OVERLAPPED};

/// How long Windows waits for an answer, in milliseconds. A ping socket of the kernel's takes an
/// answer whenever it comes, so a request waits until its socket is closed, which ends it: this
/// is only the most that Windows' 32-bit count of milliseconds holds as a time (about 24 days),
/// below `INFINITE`, which its ICMP functions do not take.
const LONGEST_WAIT: u32 = i32::MAX as u32;

/// The kernel's error numbers for a network or a computer that cannot be reached.
const NETWORK_UNREACHABLE: i32 = 101;
const HOST_UNREACHABLE: i32 = 113;
/// The kernel's error number for a message too long to send (`EMSGSIZE`).
const TOO_LONG: i32 = 90;
/// The kernel's error numbers for a request the host cannot send as it is (`EINVAL`), and for one
/// it has no room for (`ENOBUFS`).
const INVALID: i32 = 22;
const NO_ROOM: i32 = 105;

/// What the host keeps of the pipe's messages each way: a ping's request or answer is far
/// smaller, and a longer one waits until it is read.
const KEPT: u32 = 4096;
/// The room a message is read into first: enough for a ping's. A longer one is read whole into
/// room of its own length, which goes when it was read.
const FIRST: usize = 512;
/// The longest message: a request or an answer with the most bytes an echo request carries.
const LONGEST: usize = 1 << 17;
/// The most that the programs of one container may have the process beside it keep, in bytes: far
/// more than their sockets' own room comes to, and none of it is taken before it is needed.
const MOST: usize = 64 << 20;
/// What a request that waits takes besides its bytes and the room for its answer: its event, its
/// wait and what this keeps of it, rounded up.
const EACH: usize = 1024;

/// A handle of Windows' for echo requests, which this process opened.
struct Icmp {
    /// Gone once closed. Held while a request is being given to Windows.
    handle: Mutex<Option<usize>>,
    ipv6: bool,
}

/// A request that waits for its answer. Windows writes the answer into `reply`, so it stays
/// where it is until the event is set.
struct Waiting {
    answer: Answer,
    event: HANDLE,
    reply: Vec<u8>,
    request: Request,
    length: usize,
}

/// Room for one answer: the answer's own head, the bytes, and what Windows says it needs more
/// (an error's eight bytes, and the state of the call), and the options of IPv4 it came with.
fn answer_room(ipv6: bool, length: usize) -> usize {
    let head = if ipv6 {
        size_of::<ICMPV6_ECHO_REPLY_LH>()
    } else {
        size_of::<ICMP_ECHO_REPLY>()
    };
    head + length + 8 + 2 * size_of::<usize>() + OPTIONS
}

fn v6(to: SocketAddr) -> SOCKADDR_IN6 {
    // SAFETY: zeros are an address of nobody, which this fills.
    let mut address: SOCKADDR_IN6 = unsafe { std::mem::zeroed() };
    address.sin6_family = AF_INET6;
    if let SocketAddr::V6(to) = to {
        address.sin6_addr = IN6_ADDR {
            u: IN6_ADDR_0 {
                Byte: to.ip().octets(),
            },
        };
        address.Anonymous.sin6_scope_id = to.scope_id();
    }
    address
}

impl Icmp {
    fn open(ipv6: bool) -> io::Result<Self> {
        // SAFETY: the calls take nothing.
        let handle = unsafe {
            if ipv6 {
                Icmp6CreateFile()
            } else {
                IcmpCreateFile()
            }
        };
        if handle == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        Ok(Self {
            handle: Mutex::new(Some(handle as usize)),
            ipv6,
        })
    }

    /// Sends the request, which waits for its answer with `answer`.
    fn ask(&self, request: &Request, bytes: &[u8], answer: Answer) -> Result<(), i32> {
        let length = bytes.len();
        // SAFETY: the call takes values only. The event is reset by hand, so it stays set for
        // the wait that is set after the request went.
        let event = unsafe { CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()) };
        if event.is_null() {
            // SAFETY: the call only answers.
            return Err(error_number(unsafe { GetLastError() }));
        }
        let waiting = Box::into_raw(Box::new(Waiting {
            answer,
            event,
            reply: vec![0; answer_room(self.ipv6, length)],
            request: *request,
            length,
        }));
        // The wait is made first, so a request that Windows has always has one.
        // SAFETY: the callback takes the request back once, when the event is set.
        let wait =
            unsafe { CreateThreadpoolWait(Some(answered), waiting.cast(), std::ptr::null()) };
        let given = match wait {
            0 => Err(error_number(unsafe { GetLastError() })),
            wait => self.give(waiting, bytes).inspect_err(|_| {
                // SAFETY: the wait was never set, so its callback never runs.
                unsafe { CloseThreadpoolWait(wait) };
            }),
        };
        if let Err(error) = given {
            // SAFETY: Windows did not take the request, so nothing else has it. Its answer is
            // nothing, which gives its room back.
            let waiting = unsafe { Box::from_raw(waiting) };
            // SAFETY: the event is this request's own.
            unsafe { CloseHandle(waiting.event) };
            return Err(error);
        }
        // Windows has the request: the answer is the thread pool's to take from here on, also
        // one that came at once, as the event is set then too.
        // SAFETY: the wait and the event are this request's own.
        unsafe { SetThreadpoolWait(wait, event, std::ptr::null()) };
        Ok(())
    }

    /// Gives Windows the request.
    fn give(&self, waiting: *mut Waiting, bytes: &[u8]) -> Result<(), i32> {
        let handle = self.handle.lock().unwrap_or_else(|held| held.into_inner());
        let handle = handle.ok_or(GONE)? as HANDLE;
        // SAFETY: the request is this function's until Windows took it.
        let (event, answer, request) = unsafe {
            let it = &mut *waiting;
            (it.event, it.reply.as_mut_ptr(), it.request)
        };
        let room = answer_room(self.ipv6, bytes.len()) as u32;
        // Windows reads the options before the call returns. IPv6 has none for an echo request.
        let mut carried = request.options;
        let carried_length = match request.to {
            SocketAddr::V4(_) => request.options_length.min(OPTIONS) as u8,
            SocketAddr::V6(_) => 0,
        };
        let options = IP_OPTION_INFORMATION {
            Ttl: request.hops,
            Tos: request.tos,
            Flags: if request.whole { IP_FLAG_DF as u8 } else { 0 },
            OptionsSize: carried_length,
            OptionsData: match carried_length {
                0 => std::ptr::null_mut(),
                _ => carried.as_mut_ptr(),
            },
        };
        let length = u16::try_from(bytes.len()).map_err(|_| TOO_LONG)?;
        // SAFETY: the answer's room stays where it is until the event is set, which the thread
        // pool waits for; the rest is read before the call returns.
        let sent = unsafe {
            match request.to.ip() {
                IpAddr::V6(_) => {
                    let from = v6((Ipv6Addr::UNSPECIFIED, 0).into());
                    let to = v6(request.to);
                    Icmp6SendEcho2(
                        handle,
                        event,
                        None,
                        std::ptr::null(),
                        &from,
                        &to,
                        bytes.as_ptr().cast(),
                        length,
                        &options,
                        answer.cast(),
                        room,
                        LONGEST_WAIT,
                    )
                }
                IpAddr::V4(to) => IcmpSendEcho2(
                    handle,
                    event,
                    None,
                    std::ptr::null(),
                    u32::from_ne_bytes(to.octets()),
                    bytes.as_ptr().cast(),
                    length,
                    &options,
                    answer.cast(),
                    room,
                    LONGEST_WAIT,
                ),
            }
        };
        // SAFETY: the call only answers.
        let error = unsafe { GetLastError() };
        if sent == 0 && error != ERROR_IO_PENDING {
            return Err(refused(error));
        }
        Ok(())
    }

    fn shut(&self) {
        let handle = self
            .handle
            .lock()
            .unwrap_or_else(|held| held.into_inner())
            .take();
        if let Some(handle) = handle {
            // SAFETY: this value's own, open, and nobody gives Windows a request with it any
            // more. Requests that wait for an answer end with it, and their events are set.
            unsafe { IcmpCloseHandle(handle as HANDLE) };
        }
    }
}

impl Drop for Icmp {
    fn drop(&mut self) {
        self.shut();
    }
}

/// One end of the pipe between the kernel's process and a guest process, and what that side
/// does with what comes over it.
struct End {
    pipe: Busy,
    /// The message being read, and how many of its bytes came.
    reading: Mutex<(Vec<u8>, usize)>,
    side: Side,
}

enum Side {
    /// The kernel's process: the requests that wait for what comes back, by their numbers, until
    /// the pipe ends. Their requests went with handles for IPv6 or for IPv4 (`ipv6`).
    Kernel {
        ipv6: bool,
        next: AtomicU32,
        waiting: Mutex<Option<Requests>>,
        /// A request was taken or refused.
        told: Condvar,
    },
    /// The process that sends the requests, with its own handle.
    Program(Program),
}

/// The side that sends the requests: the guest process itself, or a process beside its container.
struct Program {
    /// Opened with the first request, for that one's kind, by a process beside a container.
    icmp: OnceLock<Icmp>,
    /// What all of the container's requests may keep, for a process beside it.
    room: Option<Arc<Room>>,
    /// What the pipe takes of that while it is open.
    held: OnceLock<Held>,
}

impl Program {
    fn icmp(&self, ipv6: bool) -> Result<&Icmp, i32> {
        if let Some(icmp) = self.icmp.get() {
            return Ok(icmp);
        }
        let icmp = Icmp::open(ipv6)
            .map_err(|error| error_number(error.raw_os_error().unwrap_or(0) as u32))?;
        Ok(self.icmp.get_or_init(|| icmp))
    }

    /// Gives Windows the request, and has what comes back for it said over the pipe of `end`,
    /// whose side this is.
    fn send(
        &self,
        end: &Arc<End>,
        number: u32,
        request: &Request,
        bytes: &[u8],
    ) -> Result<(), i32> {
        let ipv6 = request.to.is_ipv6();
        let icmp = self.icmp(ipv6)?;
        // Who ends the pipe shuts the handle after it, and may have found none yet.
        if end.pipe.closed() {
            icmp.shut();
            return Err(GONE);
        }
        if icmp.ipv6 != ipv6 {
            return Err(INVALID);
        }
        let held = match &self.room {
            Some(room) => {
                let kept = answer_room(ipv6, bytes.len()) + bytes.len() + EACH;
                Some(room.hold(kept).ok_or(NO_ROOM)?)
            }
            None => None,
        };
        let end = end.clone();
        let answer = Answer::to(move |came: Option<Came>| {
            // The kernel's side that is gone hears nothing.
            let _ = say(&end, wire::answer(number, came.as_ref()), held, false);
        });
        icmp.ask(request, bytes, answer)
    }
}

/// How many bytes may still be kept for the programs of a container.
struct Room(AtomicUsize);

impl Room {
    fn hold(self: &Arc<Self>, bytes: usize) -> Option<Held> {
        let mut left = self.0.load(Ordering::Relaxed);
        while let Err(now) = self.0.compare_exchange_weak(
            left,
            left.checked_sub(bytes)?,
            Ordering::Relaxed,
            Ordering::Relaxed,
        ) {
            left = now;
        }
        Some(Held {
            room: self.clone(),
            bytes,
        })
    }
}

/// Some of the room, which is given back when this is dropped.
struct Held {
    room: Arc<Room>,
    bytes: usize,
}

impl Drop for Held {
    fn drop(&mut self) {
        self.room.0.fetch_add(self.bytes, Ordering::Relaxed);
    }
}

/// The requests of the kernel's side that wait for what comes back, and what the guest process
/// said of those that wait to hear whether the host took them, by their numbers.
#[derive(Default)]
struct Requests {
    answers: HashMap<u32, Answer>,
    taken: HashMap<u32, i32>,
}

impl End {
    /// # Safety
    ///
    /// `pipe` is an end of a pipe of messages, open for reading and writing at once, and the
    /// caller's, who gives it away: it is closed also when this fails.
    unsafe fn new(pipe: HANDLE, side: Side) -> io::Result<Arc<Self>> {
        // SAFETY: the caller's contract.
        let end = unsafe { Self::unread(pipe, side) }?;
        read_next(&end);
        Ok(end)
    }

    /// As [`End::new`], for a pipe that nobody opened yet: nothing is read until [`read_next`].
    ///
    /// # Safety
    ///
    /// As for [`End::new`].
    unsafe fn unread(pipe: HANDLE, side: Side) -> io::Result<Arc<Self>> {
        // SAFETY: the caller's contract.
        let pipe = unsafe { Busy::new(pipe, close) }?;
        Ok(Arc::new(Self {
            pipe,
            reading: Mutex::new((Vec::new(), 0)),
            side,
        }))
    }

    fn reading(&self) -> MutexGuard<'_, (Vec<u8>, usize)> {
        self.reading.lock().unwrap_or_else(|held| held.into_inner())
    }

    /// The other side ended, or said what is no message: nothing more comes or goes.
    fn over(&self) {
        self.pipe.abandon();
        match &self.side {
            Side::Kernel { waiting, told, .. } => {
                let waiting = waiting
                    .lock()
                    .unwrap_or_else(|held| held.into_inner())
                    .take();
                // Who waits to hear whether a request was taken hears that the pipe ended.
                told.notify_all();
                // Dropped unanswered: nothing came, and their room is given back.
                drop(waiting);
            }
            // Requests that wait end with the handle, and their answers go nowhere.
            Side::Program(program) => {
                if let Some(icmp) = program.icmp.get() {
                    icmp.shut();
                }
            }
        }
    }

    /// Takes a whole message that came: what is to be said to it before the next is read, if
    /// anything is. `None` when it is no such message.
    fn take(self: &Arc<Self>, message: &[u8]) -> Option<Option<Vec<u8>>> {
        match &self.side {
            Side::Kernel { waiting, told, .. } => {
                let mut waiting = waiting.lock().unwrap_or_else(|held| held.into_inner());
                if let Some((number, taken)) = wire::taken_of(message) {
                    waiting.as_mut()?.taken.insert(number, taken);
                    drop(waiting);
                    told.notify_all();
                    return Some(None);
                }
                let (number, came) = wire::answer_of(message)?;
                let answer = (waiting.as_mut()).and_then(|waiting| waiting.answers.remove(&number));
                drop(waiting);
                // An answer to a request that ended meanwhile goes nowhere.
                if let Some(answer) = answer {
                    answer.give(came);
                }
            }
            Side::Program(program) => {
                let (number, request, bytes) = wire::request_of(message)?;
                // A request that Windows did not take has nothing come back, and the kernel's
                // side hears why at once.
                let taken = program.send(self, number, &request, bytes);
                return Some(Some(wire::taken(number, taken.err().unwrap_or(0))));
            }
        }
        Some(None)
    }
}

/// A message on its way to the other side.
struct Said {
    end: Arc<End>,
    message: Vec<u8>,
    _held: Option<Held>,
    /// The next message is read once this one went.
    then_read: bool,
}

/// Says `message` to the other side, and does not wait until it was read: whoever sends requests
/// and reads nothing holds up no thread here, and is heard no further than its first request.
/// `held` is given back once the message went.
fn say(end: &Arc<End>, message: Vec<u8>, held: Option<Held>, then_read: bool) -> io::Result<()> {
    let said = Arc::new(Said {
        end: end.clone(),
        message,
        _held: held,
        then_read,
    });
    let (from, length) = (said.message.as_ptr(), said.message.len() as u32);
    // SAFETY: the message is kept with what is under way.
    end.pipe.start(&said, went, |handle, under| unsafe {
        WriteFile(handle, from, length, std::ptr::null_mut(), under)
    })
}

fn went(said: &Arc<Said>, result: u32, _: usize) {
    if result != 0 {
        said.end.over();
    } else if said.then_read {
        read_next(&said.end);
    }
}

unsafe fn close(pipe: HANDLE) {
    // SAFETY: the caller's contract.
    unsafe { CloseHandle(pipe) };
}

/// Reads the next message, or the rest of a long one, with the thread pool.
fn read_next(end: &Arc<End>) {
    let (to, room) = {
        let mut reading = end.reading();
        let (bytes, have) = &mut *reading;
        if *have == 0 {
            *bytes = vec![0; FIRST];
        }
        (bytes[*have..].as_mut_ptr(), bytes.len() - *have)
    };
    // SAFETY: the room is the end's, which what is under way keeps, and nobody else reads.
    let started = end.pipe.start(end, came, |handle, under| unsafe {
        ReadFile(handle, to, room as u32, std::ptr::null_mut(), under)
    });
    if started.is_err() {
        end.over();
    }
}

fn came(end: &Arc<End>, result: u32, count: usize) {
    let message = {
        let mut reading = end.reading();
        let (bytes, have) = &mut *reading;
        *have += count;
        match result {
            0 => {
                let mut message = std::mem::take(bytes);
                message.truncate(*have);
                *have = 0;
                Some(message)
            }
            // The rest of a long message comes into room of its length.
            ERROR_MORE_DATA => match wire::length_of(&bytes[..*have]) {
                Some(length) if length > *have && length <= LONGEST => {
                    bytes.resize(length, 0);
                    None
                }
                _ => {
                    drop(reading);
                    end.over();
                    return;
                }
            },
            _ => {
                drop(reading);
                end.over();
                return;
            }
        }
    };
    match message.map(|message| end.take(&message)) {
        None | Some(Some(None)) => read_next(end),
        Some(Some(Some(says))) => {
            if say(end, says, None, true).is_err() {
                end.over();
            }
        }
        Some(None) => end.over(),
    }
}

/// Writes a whole message, and returns once the pipe has it. The thread pool is not told of
/// it: the event's lowest bit says so.
fn write(pipe: &Busy, message: &[u8]) -> Result<(), i32> {
    let length = u32::try_from(message.len()).map_err(|_| TOO_LONG)?;
    // SAFETY: the call takes values only.
    let event = unsafe { CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()) };
    if event.is_null() {
        // SAFETY: the call only answers.
        return Err(error_number(unsafe { GetLastError() }));
    }
    // SAFETY: zeros are a fresh one.
    let mut under: OVERLAPPED = unsafe { std::mem::zeroed() };
    under.hEvent = (event as usize | 1) as HANDLE;
    let mut written = 0;
    // SAFETY: the message and `under` stay where they are until the write is done, which this
    // waits for when it was not at once.
    let started = pipe.with(|handle| unsafe {
        match WriteFile(
            handle,
            message.as_ptr(),
            length,
            std::ptr::null_mut(),
            &mut under,
        ) {
            0 => GetLastError(),
            _ => 0,
        }
    });
    let error = match started {
        // It is waited for without the pipe, which may be closed meanwhile: the write ends then.
        // SAFETY: as above. How a write that is done went is read from `under` alone.
        Some(ERROR_IO_PENDING) => unsafe {
            WaitForSingleObject(event, INFINITE);
            match GetOverlappedResult(std::ptr::null_mut(), &under, &mut written, 0) {
                0 => GetLastError(),
                _ => 0,
            }
        },
        Some(error) => error,
        None => {
            // SAFETY: made above, and nothing was started with it.
            unsafe { CloseHandle(event) };
            return Err(GONE);
        }
    };
    // SAFETY: made above, and the write is done.
    unsafe { CloseHandle(event) };
    match error {
        0 => Ok(()),
        error => Err(error_number(error)),
    }
}

/// The kernel's process's side of the echo requests that the guest process with the other end of
/// `pipe` sends.
pub(super) fn asker(pipe: usize, ipv6: bool) -> Result<Box<dyn Asker>, i32> {
    Ok(Box::new(Relay::new(pipe, ipv6)?))
}

/// The kernel's process's end of the pipe to the guest process that sends its requests.
pub(super) struct Relay(Arc<End>);

impl Relay {
    pub(super) fn new(pipe: usize, ipv6: bool) -> Result<Self, i32> {
        let side = Side::Kernel {
            ipv6,
            next: AtomicU32::new(0),
            waiting: Mutex::new(Some(Requests::default())),
            told: Condvar::new(),
        };
        // SAFETY: the caller gives the pipe away, which `serve` made for this.
        let end = unsafe { End::new(pipe as HANDLE, side) };
        let end = end.map_err(|error| error_number(error.raw_os_error().unwrap_or(0) as u32))?;
        Ok(Self(end))
    }
}

impl Asker for Relay {
    fn room(&self, length: usize) -> usize {
        let ipv6 = matches!(self.0.side, Side::Kernel { ipv6: true, .. });
        // What the guest process keeps for the request while it waits.
        answer_room(ipv6, length)
    }

    fn ended(&self) -> bool {
        self.0.pipe.closed()
    }

    /// Sends the request, and returns once the guest process says whether the host took it, as
    /// a program's `sendto` returns once its kernel found a way for the packet or did not.
    fn send(&self, request: &Request, bytes: &[u8], answer: Answer) -> Result<(), i32> {
        let Side::Kernel {
            next,
            waiting,
            told,
            ..
        } = &self.0.side
        else {
            return Err(GONE);
        };
        let number = next.fetch_add(1, Ordering::Relaxed);
        {
            let mut waiting = waiting.lock().unwrap_or_else(|held| held.into_inner());
            waiting.as_mut().ok_or(GONE)?.answers.insert(number, answer);
        }
        let written = write(&self.0.pipe, &wire::request(number, request, bytes));
        let mut waiting = waiting.lock().unwrap_or_else(|held| held.into_inner());
        let taken = match written {
            Ok(()) => loop {
                // The pipe that ended said nothing more, and what waited ended with it.
                let Some(requests) = waiting.as_mut() else {
                    return Err(GONE);
                };
                if let Some(taken) = requests.taken.remove(&number) {
                    break taken;
                }
                waiting = told.wait(waiting).unwrap_or_else(|held| held.into_inner());
            },
            Err(error) => error,
        };
        if taken == 0 {
            return Ok(());
        }
        let answer = (waiting.as_mut()).and_then(|requests| requests.answers.remove(&number));
        drop(waiting);
        // Nothing comes back for it, and its room is given back.
        drop(answer);
        Err(taken)
    }

    fn close(&self) {
        self.0.over();
    }
}

impl Drop for Relay {
    fn drop(&mut self) {
        self.0.over();
    }
}

/// Both ends of a new pipe of messages that nobody else has: the one for the kernel's process,
/// then this process's own.
fn pair() -> io::Result<(HANDLE, HANDLE)> {
    static MADE: AtomicU64 = AtomicU64::new(0);
    // A program in a container may have pipes at such a place only.
    let name = format!(
        r"\\.\pipe\LOCAL\dsx-echoes-{}-{:016x}",
        std::process::id(),
        RandomState::new().hash_one(MADE.fetch_add(1, Ordering::Relaxed))
    );
    let name: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
    // SAFETY: the name ends with a zero. The pipe is this call's alone: it fails when there is
    // one of that name, and it takes one other end.
    let theirs = unsafe {
        CreateNamedPipeW(
            name.as_ptr(),
            PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED | FILE_FLAG_FIRST_PIPE_INSTANCE,
            PIPE_TYPE_MESSAGE | PIPE_READMODE_MESSAGE | PIPE_REJECT_REMOTE_CLIENTS,
            1,
            KEPT,
            KEPT,
            0,
            std::ptr::null(),
        )
    };
    if theirs == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: as above.
    let ours = unsafe {
        CreateFileW(
            name.as_ptr(),
            GENERIC_READ | GENERIC_WRITE,
            0,
            std::ptr::null(),
            OPEN_EXISTING,
            FILE_FLAG_OVERLAPPED | SECURITY_SQOS_PRESENT | SECURITY_ANONYMOUS,
            std::ptr::null_mut(),
        )
    };
    let mode = PIPE_READMODE_MESSAGE;
    // SAFETY: an end just opened, and the mode lives through the call.
    let opened = ours != INVALID_HANDLE_VALUE
        && unsafe { SetNamedPipeHandleState(ours, &mode, std::ptr::null(), std::ptr::null()) } != 0;
    if !opened {
        let error = io::Error::last_os_error();
        // SAFETY: made above, and nobody else has them.
        unsafe {
            if ours != INVALID_HANDLE_VALUE {
                CloseHandle(ours);
            }
            CloseHandle(theirs);
        }
        return Err(error);
    }
    Ok((theirs, ours))
}

pub(super) fn serve(ipv6: bool) -> io::Result<usize> {
    let icmp = Icmp::open(ipv6)?;
    let (theirs, ours) = pair()?;
    let program = Program {
        icmp: OnceLock::from(icmp),
        room: None,
        held: OnceLock::new(),
    };
    // SAFETY: an end of the pipe just made, which nobody else has.
    if let Err(error) = unsafe { End::new(ours, Side::Program(program)) } {
        // SAFETY: as above.
        unsafe { CloseHandle(theirs) };
        return Err(error);
    }
    Ok(theirs as usize)
}

/// Sends the echo requests of the programs of an app container, which Windows refuses to them,
/// from this process beside it, for as long as this is kept. Each program that opens the pipe has
/// its requests sent with a handle of its own. No thread waits for any of it: the thread pool says
/// when a program opened the pipe, as it says when a message came.
pub struct Serving(Arc<Door>);

struct Door {
    make: Box<dyn Fn() -> io::Result<usize> + Send + Sync>,
    room: Arc<Room>,
    state: Mutex<Waited>,
}

#[derive(Default)]
struct Waited {
    over: bool,
    /// The end that the next program opens.
    next: Option<Arc<Next>>,
}

struct Next {
    door: Weak<Door>,
    end: Arc<End>,
}

impl Serving {
    /// `make` makes a new end of the pipe, which carries messages and is open for reading and
    /// writing at once, and gives it away. It says who may open the pipe.
    pub fn start(make: impl Fn() -> io::Result<usize> + Send + Sync + 'static) -> io::Result<Self> {
        let serving = Self(Arc::new(Door {
            make: Box::new(make),
            room: Arc::new(Room(AtomicUsize::new(MOST))),
            state: Mutex::default(),
        }));
        serving.0.wait()?;
        Ok(serving)
    }
}

impl Drop for Serving {
    fn drop(&mut self) {
        let next = {
            let mut state = self.0.state();
            state.over = true;
            state.next.take()
        };
        if let Some(next) = next {
            next.end.over();
        }
    }
}

impl Door {
    fn state(&self) -> MutexGuard<'_, Waited> {
        self.state.lock().unwrap_or_else(|held| held.into_inner())
    }

    /// Has the thread pool say when the next program opens the pipe.
    fn wait(self: &Arc<Self>) -> io::Result<()> {
        loop {
            let pipe = (self.make)()? as HANDLE;
            let side = Side::Program(Program {
                icmp: OnceLock::new(),
                room: Some(self.room.clone()),
                held: OnceLock::new(),
            });
            let next = Arc::new(Next {
                door: Arc::downgrade(self),
                // SAFETY: just made as this needs it, and nobody else has it.
                end: unsafe { End::unread(pipe, side) }?,
            });
            {
                let mut state = self.state();
                if state.over {
                    return Ok(());
                }
                state.next = Some(next.clone());
            }
            // SAFETY: the pipe is open, and what is under way stays until it is over.
            let waits = (next.end.pipe).start(&next, opened, |handle, under| unsafe {
                ConnectNamedPipe(handle, under)
            });
            let Err(error) = waits else {
                return Ok(());
            };
            match error.raw_os_error().map(|error| error as u32) {
                // One opened it already, and the pool says nothing of that.
                Some(ERROR_PIPE_CONNECTED) => next.begin(&self.room),
                // One did, and has gone.
                Some(ERROR_NO_DATA) => {}
                _ if self.state().over => return Ok(()),
                _ => return Err(error),
            }
        }
    }
}

impl Next {
    /// Hears the program that opened the pipe, if there is room for one more.
    fn begin(&self, room: &Arc<Room>) {
        let Side::Program(program) = &self.end.side else {
            return;
        };
        // As long as a message may be, which is read whole.
        match room.hold(LONGEST) {
            Some(held) => {
                let _ = program.held.set(held);
                read_next(&self.end);
            }
            None => self.end.over(),
        }
    }
}

fn opened(next: &Arc<Next>, result: u32, _: usize) {
    let Some(door) = next.door.upgrade().filter(|door| !door.state().over) else {
        return;
    };
    // The next one's first, so that who comes meanwhile waits for less.
    if let Err(why) = door.wait() {
        eprintln!("the guest's programs that begin to ping from now on get no answer: {why}");
    }
    if result == 0 {
        next.begin(&door.room);
    }
}

/// Why Windows did not take a request, as the kernel numbers it.
fn refused(error: u32) -> i32 {
    match error {
        IP_DEST_NET_UNREACHABLE => NETWORK_UNREACHABLE,
        IP_DEST_ADDR_UNREACHABLE | IP_DEST_UNREACHABLE => HOST_UNREACHABLE,
        ERROR_INVALID_PARAMETER | IP_BAD_DESTINATION => INVALID,
        ERROR_NOT_ENOUGH_MEMORY | IP_NO_RESOURCES => NO_ROOM,
        error => error_number(error),
    }
}

unsafe extern "system" fn answered(
    _: PTP_CALLBACK_INSTANCE,
    waiting: *mut c_void,
    wait: PTP_WAIT,
    _: u32,
) {
    // SAFETY: the wait is this request's own, and is not set again.
    unsafe {
        CloseThreadpoolWait(wait);
        take(waiting.cast());
    }
}

/// Takes the answer of a request whose event was set.
///
/// # Safety
/// `waiting` is a request that Windows is done with, and nothing else has it.
unsafe fn take(waiting: *mut Waiting) {
    // SAFETY: as the caller says.
    let mut waiting = unsafe { Box::from_raw(waiting) };
    // SAFETY: the event is this request's own.
    unsafe { CloseHandle(waiting.event) };
    let came = read(&mut waiting);
    waiting.answer.give(came);
}

/// What came back, if anything did before Windows gave up.
fn read(waiting: &mut Waiting) -> Option<Came> {
    let request = waiting.request;
    let room = waiting.reply.len() as u32;
    let answer = waiting.reply.as_mut_ptr();
    match request.to {
        SocketAddr::V6(to) => {
            // SAFETY: Windows wrote the answer into the room, which is long enough for it.
            let (count, reply) = unsafe {
                let count = Icmp6ParseReplies(answer.cast(), room);
                (
                    count,
                    answer.cast::<ICMPV6_ECHO_REPLY_LH>().read_unaligned(),
                )
            };
            if count == 0 {
                return None;
            }
            let from = reply.Address;
            let words = from.sin6_addr;
            let mut octets = [0; 16];
            for (pair, word) in octets.chunks_exact_mut(2).zip(words) {
                pair.copy_from_slice(&word.to_ne_bytes());
            }
            let scope = from.sin6_scope_id;
            let from = SocketAddr::new(Ipv6Addr::from(octets).into(), 0);
            let from = match from {
                SocketAddr::V6(mut it) => {
                    it.set_scope_id(scope);
                    it.into()
                }
                it => it,
            };
            let what = what_v6(reply.Status)?;
            let at = size_of::<ICMPV6_ECHO_REPLY_LH>();
            // The bytes of an answer come after its head, as many as were sent.
            let bytes = match what {
                What::Reply => waiting.reply[at..at + waiting.length].to_vec(),
                What::Error { .. } => Vec::new(),
            };
            Some(Came {
                from,
                to: SocketAddr::V6(to),
                sequence: request.sequence,
                // Windows does not say how many hops an answer of IPv6 had left: its answer
                // (ICMPV6_ECHO_REPLY_LH) has the address, the status and the time alone, and
                // Icmp6ParseReplies says only how many answers there are. The other way to
                // see an answer's header is a raw socket for ICMPv6, which Windows gives to
                // administrators only; the guest's processes run with a token without
                // privileges in a container.
                hops: 0,
                options: Vec::new(),
                what,
                bytes,
            })
        }
        SocketAddr::V4(_) => {
            // SAFETY: as above.
            let (count, reply) = unsafe {
                let count = IcmpParseReplies(answer.cast(), room);
                (count, answer.cast::<ICMP_ECHO_REPLY>().read_unaligned())
            };
            if count == 0 {
                return None;
            }
            came_v4(&reply, &waiting.reply, &request)
        }
    }
}

/// What came back for `request`, from the answer of IPv4 that Windows wrote at the start of
/// `room`, whose pointers point into it.
fn came_v4(reply: &ICMP_ECHO_REPLY, room: &[u8], request: &Request) -> Option<Came> {
    let SocketAddr::V4(to) = request.to else {
        return None;
    };
    let what = what_v4(reply.Status)?;
    // Windows puts what came after the answer's head in the room, and says where.
    let within = |at: *const u8, length: usize| {
        let at = (at as usize).wrapping_sub(room.as_ptr() as usize);
        (room.get(at..at.wrapping_add(length)))
            .map(<[u8]>::to_vec)
            .unwrap_or_default()
    };
    let options = match reply.Options.OptionsData.is_null() {
        true => Vec::new(),
        false => within(
            reply.Options.OptionsData,
            usize::from(reply.Options.OptionsSize).min(OPTIONS),
        ),
    };
    let bytes = match what {
        What::Reply => within(reply.Data.cast(), usize::from(reply.DataSize)),
        What::Error { .. } => Vec::new(),
    };
    Some(Came {
        from: (Ipv4Addr::from(reply.Address.to_ne_bytes()), 0).into(),
        to: SocketAddr::V4(to),
        sequence: request.sequence,
        hops: reply.Options.Ttl,
        options,
        what,
        bytes,
    })
}

/// What an answer of IPv4 says, as ICMP numbers it. `None`: nothing came.
fn what_v4(status: u32) -> Option<What> {
    let error = |kind, code| {
        Some(What::Error {
            kind,
            code,
            info: 0,
        })
    };
    match status {
        IP_SUCCESS => Some(What::Reply),
        IP_DEST_NET_UNREACHABLE => error(3, 0),
        IP_DEST_ADDR_UNREACHABLE | IP_DEST_UNREACHABLE => error(3, 1),
        IP_DEST_PROHIBITED => error(3, 2),
        IP_DEST_PORT_UNREACHABLE => error(3, 3),
        IP_PACKET_TOO_BIG => error(3, 4),
        IP_SOURCE_QUENCH => error(4, 0),
        IP_TTL_EXPIRED_TRANSIT => error(11, 0),
        IP_TTL_EXPIRED_REASSEM => error(11, 1),
        IP_PARAM_PROBLEM => error(12, 0),
        _ => None,
    }
}

/// What an answer of IPv6 says, as ICMPv6 numbers it. `None`: nothing came.
fn what_v6(status: u32) -> Option<What> {
    let error = |kind, code| {
        Some(What::Error {
            kind,
            code,
            info: 0,
        })
    };
    match status {
        IP_SUCCESS => Some(What::Reply),
        IP_DEST_NET_UNREACHABLE => error(1, 0),
        IP_DEST_PROHIBITED => error(1, 1),
        IP_DEST_SCOPE_MISMATCH => error(1, 2),
        IP_DEST_ADDR_UNREACHABLE | IP_DEST_UNREACHABLE => error(1, 3),
        IP_DEST_PORT_UNREACHABLE => error(1, 4),
        IP_PACKET_TOO_BIG => error(2, 0),
        IP_TTL_EXPIRED_TRANSIT => error(3, 0),
        IP_TTL_EXPIRED_REASSEM => error(3, 1),
        IP_PARAM_PROBLEM => error(4, 0),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fr28_what_a_container_has_kept_for_its_requests_is_bounded_and_given_back() {
        let room = Arc::new(Room(AtomicUsize::new(100)));
        let first = room.hold(60).unwrap();
        assert!(room.hold(41).is_none(), "more was kept than there is room");
        let second = room.hold(40).unwrap();
        assert!(room.hold(1).is_none());
        drop(first);
        drop(room.hold(60).unwrap());
        drop(second);
        assert_eq!(room.0.load(Ordering::Relaxed), 100);
    }
    use crate::echoes::OPTIONS;

    #[test]
    fn fr28_the_options_an_answer_of_ipv4_came_with_are_read_from_where_windows_says() {
        // An answer as Windows writes it: its head, then the bytes, then the options, with
        // the head pointing at both.
        let head = size_of::<ICMP_ECHO_REPLY>();
        let mut room = vec![0u8; head + 5 + OPTIONS];
        room[head..head + 5].copy_from_slice(b"where");
        let route = [7, 11, 12, 10, 0, 0, 1, 10, 0, 0, 2];
        room[head + 5..head + 5 + route.len()].copy_from_slice(&route);
        // SAFETY: zeros are an answer of nobody, which this fills.
        let mut reply: ICMP_ECHO_REPLY = unsafe { std::mem::zeroed() };
        reply.Address = u32::from_ne_bytes([10, 0, 0, 2]);
        reply.Status = IP_SUCCESS;
        reply.DataSize = 5;
        reply.Data = room[head..].as_ptr().cast_mut().cast();
        reply.Options.Ttl = 63;
        reply.Options.OptionsSize = route.len() as u8;
        reply.Options.OptionsData = room[head + 5..].as_ptr().cast_mut();
        let request = Request {
            to: (Ipv4Addr::new(10, 0, 0, 2), 0).into(),
            sequence: 9,
            hops: 64,
            tos: 0,
            whole: false,
            options: [0; OPTIONS],
            options_length: 0,
            room: 4096,
        };
        let came = came_v4(&reply, &room, &request).unwrap();
        assert_eq!(came.what, What::Reply);
        assert_eq!(came.bytes, b"where");
        assert_eq!(came.options, route);
        assert_eq!((came.hops, came.sequence), (63, 9));
        assert_eq!(came.from, SocketAddr::from((Ipv4Addr::new(10, 0, 0, 2), 0)));

        // An answer without options has none.
        reply.Options.OptionsData = std::ptr::null_mut();
        reply.Options.OptionsSize = 0;
        assert!(came_v4(&reply, &room, &request).unwrap().options.is_empty());
    }
}
