//! How adb on this computer finds the user's developer mode port, the macOS part: the user's
//! adb server, and the port's mDNS advertisement through `dns_sd` (mDNSResponder).
//!
//! The service is the user's own launchd agent, so `ANDROID_ADB_SERVER_PORT` in its
//! environment is the user's. The advertisement is local to this computer
//! (`kDNSServiceInterfaceIndexLocalOnly`) and its host record holds `127.0.0.1` alone, so no
//! other device sees it or is given an address it could reach.

use std::ffi::{c_char, c_void, CString};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use dsa_host_core::adb_discovery::{
    adb_server_port, mdns_instance_name, AdbAdvertise, AdbServerLink, AdbServerStarts, NotHeard,
    ADB_SERVER_PORT_VARIABLE, MDNS_SERVICE_TYPE,
};
use dsa_host_core::queue::Bell;

type DnsServiceRef = *mut c_void;
type DnsRecordRef = *mut c_void;
type RegisterRecordReply = unsafe extern "C" fn(
    sd_ref: DnsServiceRef,
    record_ref: DnsRecordRef,
    flags: u32,
    error: i32,
    context: *mut c_void,
);

/// `kDNSServiceFlagsUnique`: the host record is this computer's alone.
const FLAGS_UNIQUE: u32 = 0x20;
/// `kDNSServiceFlagsShareConnection`: the service rides on the connection of the record.
const FLAGS_SHARE_CONNECTION: u32 = 0x4000;
/// `kDNSServiceInterfaceIndexLocalOnly`: seen by programs on this computer only.
const INTERFACE_LOCAL_ONLY: u32 = u32::MAX;
const TYPE_A: u16 = 1;
const CLASS_IN: u16 = 1;
const TTL: u32 = 120;

// dns_sd is part of libSystem, which every program links.
extern "C" {
    fn DNSServiceCreateConnection(sd_ref: *mut DnsServiceRef) -> i32;
    fn DNSServiceRegisterRecord(
        sd_ref: DnsServiceRef,
        record_ref: *mut DnsRecordRef,
        flags: u32,
        interface_index: u32,
        fullname: *const c_char,
        rrtype: u16,
        rrclass: u16,
        rdlen: u16,
        rdata: *const c_void,
        ttl: u32,
        callback: Option<RegisterRecordReply>,
        context: *mut c_void,
    ) -> i32;
    fn DNSServiceRegister(
        sd_ref: *mut DnsServiceRef,
        flags: u32,
        interface_index: u32,
        name: *const c_char,
        regtype: *const c_char,
        domain: *const c_char,
        host: *const c_char,
        port: u16,
        txt_len: u16,
        txt_record: *const c_void,
        callback: *const c_void,
        context: *mut c_void,
    ) -> i32;
    fn DNSServiceRefDeallocate(sd_ref: DnsServiceRef);
}

unsafe extern "C" fn record_registered(
    _sd_ref: DnsServiceRef,
    _record_ref: DnsRecordRef,
    _flags: u32,
    _error: i32,
    _context: *mut c_void,
) {
}

/// The port of the user's adb server, from this agent's environment.
pub fn adb_server_port_now() -> u16 {
    adb_server_port(std::env::var(ADB_SERVER_PORT_VARIABLE).ok().as_deref())
}

/// A link to the user's adb server.
pub fn adb_server() -> AdbServerLink {
    dsa_host_core::adb_discovery::loopback_link(adb_server_port_now)
}

/// Hears each adb server start while auto-connect waits for one, at a moment when it can be
/// connected to: the kernel tells of every port that begins to listen ([`listeners`]).
///
/// A kernel that does not (before macOS 14, or one told to keep it from users) leaves what a
/// server started by an adb client lets others see: its log, and the end of that client
/// ([`ServerLog`]).
pub fn adb_server_starts() -> AdbServerStarts {
    Arc::new(|bell: Bell| match listeners(bell.clone()) {
        Ok(hearing) => Ok(Box::new(hearing) as Box<dyn Send>),
        Err(why) => {
            let log = server_log();
            eprintln!(
                "adb auto-connect: {why}; an adb server is heard from its log {} instead",
                log.display()
            );
            ServerLog::follow(&log, bell)
                .map(|hearing| Box::new(hearing) as Box<dyn Send>)
                .map_err(|error| {
                    NotHeard::Meanwhile(format!("adb's log {}: {error}", log.display()))
                })
        }
    })
}

/// The kernel's network statistics, which `nettop` reads too (`bsd/net/ntstat.h` in xnu).
const STATISTICS: &str = "com.apple.network.statistics";
/// Asks to be told of every socket of one kind.
const ADD_ALL_SOURCES: u32 = 1002;
/// The kind: the kernel's own TCP.
const TCP_KERNEL: u32 = 2;
/// What the kernel answers with when it refuses.
const REFUSED: u32 = 1;
/// What it tells of a socket, with the events it tells of.
const SOURCE_UPDATE: u32 = 10006;
/// Only sockets on no interface yet or on the loopback one, and nothing for each socket made.
const FILTER: u64 = 0x1 | 0x2 | 0x10_0000;
/// The socket has begun to listen (since macOS 14).
const BEGAN_TO_LISTEN: u64 = 0x1000;
/// Events before this one were lost, which may have been that one.
const EVENTS_LOST: u64 = 0x8000_0000;
/// Room for what is told while the thread is on its way to read it: the kernel drops the rest.
const TOLD_ROOM: libc::c_int = 64 * 1024;

/// `nstat_msg_hdr`, in front of every message.
#[repr(C)]
struct StatisticsHeader {
    context: u64,
    kind: u32,
    length: u16,
    flags: u16,
}

/// `nstat_msg_add_all_srcs`.
#[repr(C)]
struct AddAllSources {
    header: StatisticsHeader,
    filter: u64,
    events: u64,
    provider: u32,
    target_pid: i32,
    target_uuid: [u8; 16],
}

/// What a record of the kernel's messages says: that a port began to listen, that it refuses
/// to tell (with the error), or neither.
fn told_of_listener(mut record: &[u8]) -> Result<bool, i32> {
    let u32_at = |bytes: &[u8], at: usize| {
        bytes
            .get(at..at + 4)
            .map(|four| u32::from_ne_bytes([four[0], four[1], four[2], four[3]]))
    };
    let mut listener = false;
    while let Some(kind) = u32_at(record, 8) {
        let length = record
            .get(12..14)
            .map_or(0, |two| usize::from(u16::from_ne_bytes([two[0], two[1]])));
        if length < std::mem::size_of::<StatisticsHeader>() || length > record.len() {
            break;
        }
        let (message, rest) = record.split_at(length);
        match kind {
            REFUSED => return Err(u32_at(message, 16).unwrap_or(0) as i32),
            SOURCE_UPDATE => {
                // The header, the socket's number, then the events.
                let events = message.get(24..32).map_or(0, |eight| {
                    let mut events = [0; 8];
                    events.copy_from_slice(eight);
                    u64::from_ne_bytes(events)
                });
                listener |= events & (BEGAN_TO_LISTEN | EVENTS_LOST) != 0;
            }
            _ => {}
        }
        record = rest;
    }
    Ok(listener)
}

/// Reads all that the kernel has told so far, without waiting: whether a port began to listen.
fn read_told(socket: &OwnedFd) -> std::io::Result<bool> {
    let mut listener = false;
    let mut record = [0u8; 4096];
    loop {
        // SAFETY: the buffer is this frame's own and as long as the length given.
        let read = unsafe {
            libc::recv(
                socket.as_raw_fd(),
                record.as_mut_ptr().cast(),
                record.len(),
                libc::MSG_DONTWAIT,
            )
        };
        if read < 0 {
            let error = std::io::Error::last_os_error();
            match error.kind() {
                std::io::ErrorKind::Interrupted => continue,
                std::io::ErrorKind::WouldBlock => return Ok(listener),
                // The kernel dropped some of what it had to tell.
                _ if error.raw_os_error() == Some(libc::ENOBUFS) => return Ok(true),
                _ => return Err(error),
            }
        }
        if read == 0 {
            return Err(std::io::ErrorKind::UnexpectedEof.into());
        }
        listener |= told_of_listener(&record[..read as usize])
            .map_err(std::io::Error::from_raw_os_error)?;
    }
}

fn checked(answer: libc::c_int) -> std::io::Result<libc::c_int> {
    if answer < 0 {
        Err(std::io::Error::last_os_error())
    } else {
        Ok(answer)
    }
}

/// A connection to the kernel's network statistics that has not asked for anything.
fn connect_statistics() -> std::io::Result<OwnedFd> {
    // SAFETY: plain arguments; the result is checked.
    let socket = checked(unsafe {
        libc::socket(libc::PF_SYSTEM, libc::SOCK_DGRAM, libc::SYSPROTO_CONTROL)
    })?;
    // SAFETY: made just now, and this function's own.
    let socket = unsafe { OwnedFd::from_raw_fd(socket) };
    // SAFETY: plain flags on a descriptor of this function's.
    checked(unsafe { libc::fcntl(socket.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) })?;
    // SAFETY: zeroed is a valid ctl_info.
    let mut control: libc::ctl_info = unsafe { std::mem::zeroed() };
    for (to, from) in control.ctl_name.iter_mut().zip(STATISTICS.bytes()) {
        *to = from as c_char;
    }
    // SAFETY: the request takes a ctl_info, which it fills the number into.
    checked(unsafe { libc::ioctl(socket.as_raw_fd(), libc::CTLIOCGINFO, &mut control) })?;
    // SAFETY: zeroed is a valid sockaddr_ctl.
    let mut address: libc::sockaddr_ctl = unsafe { std::mem::zeroed() };
    address.sc_len = std::mem::size_of::<libc::sockaddr_ctl>() as u8;
    address.sc_family = libc::AF_SYSTEM as u8;
    address.ss_sysaddr = libc::AF_SYS_CONTROL as u16;
    address.sc_id = control.ctl_id;
    // SAFETY: a whole sockaddr_ctl and its size.
    checked(unsafe {
        libc::connect(
            socket.as_raw_fd(),
            std::ptr::addr_of!(address).cast(),
            std::mem::size_of::<libc::sockaddr_ctl>() as libc::socklen_t,
        )
    })?;
    Ok(socket)
}

/// A connection to the kernel's network statistics that is told of each port that begins to
/// listen on this computer.
fn statistics() -> std::io::Result<OwnedFd> {
    let socket = connect_statistics()?;
    // SAFETY: the option takes an int. The kernel's own room does when it is refused.
    unsafe {
        libc::setsockopt(
            socket.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_RCVBUF,
            std::ptr::from_ref(&TOLD_ROOM).cast(),
            std::mem::size_of::<libc::c_int>() as libc::socklen_t,
        )
    };
    let request = AddAllSources {
        header: StatisticsHeader {
            context: 1,
            kind: ADD_ALL_SOURCES,
            length: std::mem::size_of::<AddAllSources>() as u16,
            flags: 0,
        },
        filter: FILTER,
        events: BEGAN_TO_LISTEN,
        provider: TCP_KERNEL,
        target_pid: 0,
        target_uuid: [0; 16],
    };
    // SAFETY: a whole request of this frame's, without padding, and its size.
    let sent = unsafe {
        libc::send(
            socket.as_raw_fd(),
            std::ptr::addr_of!(request).cast(),
            std::mem::size_of::<AddAllSources>(),
            0,
        )
    };
    if sent < 0 {
        return Err(std::io::Error::last_os_error());
    }
    // The kernel tells only of events that some connection asks for, and it puts together what
    // all of them ask for when one is made or ended, not when one asks (xnu's
    // `merge_current_event_filters`). Without another connection after the request, nothing is
    // told until some other program happens to make or end one.
    drop(connect_statistics()?);
    Ok(socket)
}

/// Rings `bell` each time a port of this computer begins to listen, until the value returned is
/// dropped. The kernel tells of it from inside `listen()`, with the port already listening and
/// locked, so a connection made on hearing of it is taken. adb listens before it accepts, and a
/// connection waits for that.
///
/// `Err` when this kernel does not tell, which it shows by saying nothing of a port that is
/// opened here for that.
fn listeners(bell: Bell) -> Result<Hearing, String> {
    let follow = || -> std::io::Result<Option<(OwnedFd, OwnedFd)>> {
        let socket = statistics()?;
        let own = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))?;
        let told = read_told(&socket)?;
        drop(own);
        if !told {
            return Ok(None);
        }
        let queue = new_queue()?;
        queue_change(
            &queue,
            kevent(
                socket.as_raw_fd() as usize,
                libc::EVFILT_READ,
                libc::EV_ADD,
                0,
            ),
        )?;
        Ok(Some((queue, socket)))
    };
    let refused = |error: std::io::Error| format!("the kernel's network statistics: {error}");
    let (queue, socket) = follow()
        .map_err(refused)?
        .ok_or("this macOS does not tell of a port that begins to listen")?;
    Hearing::start(queue, move |_, _| match read_told(&socket) {
        Ok(listener) => {
            if listener {
                bell.ring();
            }
            true
        }
        Err(error) => {
            eprintln!("adb auto-connect: the kernel's network statistics: {error}");
            false
        }
    })
    .map_err(refused)
}

/// A thread that sleeps until its queue has an event, until this is dropped.
struct Hearing {
    queue: Arc<OwnedFd>,
    thread: Option<std::thread::JoinHandle<()>>,
}

/// The user event that ends the wait.
const STOP: usize = 0;

fn kevent(ident: usize, filter: i16, flags: u16, fflags: u32) -> libc::kevent {
    // SAFETY: zeroed is a valid kevent.
    let mut event: libc::kevent = unsafe { std::mem::zeroed() };
    event.ident = ident;
    event.filter = filter;
    event.flags = flags;
    event.fflags = fflags;
    event
}

fn new_queue() -> std::io::Result<OwnedFd> {
    // SAFETY: no arguments; the result is checked.
    let queue = unsafe { libc::kqueue() };
    if queue < 0 {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: made just now, and this function's own.
    Ok(unsafe { OwnedFd::from_raw_fd(queue) })
}

/// Gives `change` to the queue.
fn queue_change(queue: &OwnedFd, change: libc::kevent) -> std::io::Result<()> {
    // SAFETY: one change in, and room for no event.
    let done = unsafe {
        libc::kevent(
            queue.as_raw_fd(),
            &change,
            1,
            std::ptr::null_mut(),
            0,
            std::ptr::null(),
        )
    };
    if done < 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

impl Hearing {
    /// Calls `heard` with each event of `queue`, for as long as it answers true.
    fn start(
        queue: OwnedFd,
        mut heard: impl FnMut(&OwnedFd, libc::kevent) -> bool + Send + 'static,
    ) -> std::io::Result<Hearing> {
        queue_change(&queue, kevent(STOP, libc::EVFILT_USER, libc::EV_ADD, 0))?;
        let queue = Arc::new(queue);
        let waits = Arc::clone(&queue);
        let thread = std::thread::Builder::new()
            .name("dsa-adb-starts".into())
            .spawn(move || loop {
                let mut event = kevent(0, 0, 0, 0);
                // SAFETY: no change, room for the one event of this frame's, and no time limit.
                let got = unsafe {
                    libc::kevent(
                        waits.as_raw_fd(),
                        std::ptr::null(),
                        0,
                        &mut event,
                        1,
                        std::ptr::null(),
                    )
                };
                if got < 0 {
                    let error = std::io::Error::last_os_error();
                    if error.kind() == std::io::ErrorKind::Interrupted {
                        continue;
                    }
                    return;
                }
                if event.filter == libc::EVFILT_USER || !heard(&waits, event) {
                    return;
                }
            })?;
        Ok(Hearing {
            queue,
            thread: Some(thread),
        })
    }
}

impl Drop for Hearing {
    fn drop(&mut self) {
        let _ = queue_change(
            &self.queue,
            kevent(STOP, libc::EVFILT_USER, 0, libc::NOTE_TRIGGER),
        );
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// The file each adb server that an adb client starts writes to (adb's `GetLogFilePath`).
fn server_log() -> PathBuf {
    if let Some(path) = std::env::var_os("ANDROID_ADB_LOG_PATH") {
        return path.into();
    }
    let folder = std::env::var_os("TMPDIR").unwrap_or_else(|| "/tmp".into());
    // SAFETY: no preconditions.
    PathBuf::from(folder).join(format!("adb.{}.log", unsafe { libc::getuid() }))
}

/// Follows adb's log. A server writes its number there before it listens, and adb up to 35
/// writes again right after it has begun to. Newer ones write nothing then, but the adb client
/// that started the server waits until it listens (adb's `launch_server`), so that client's end
/// is a moment when it does. The bell rings once at each of these.
struct ServerLog {
    path: PathBuf,
    file: std::fs::File,
    /// The start of a line whose end is not written yet.
    line: String,
}

impl ServerLog {
    fn follow(path: &Path, bell: Bell) -> std::io::Result<Hearing> {
        use std::io::Seek;
        let queue = new_queue()?;
        let mut log = ServerLog {
            path: path.to_path_buf(),
            file: Self::open(&queue, path)?,
            line: String::new(),
        };
        // Servers of before are not started now.
        log.file.seek(std::io::SeekFrom::End(0))?;
        Hearing::start(queue, move |queue, event| {
            if event.filter == libc::EVFILT_VNODE
                && event.fflags & (libc::NOTE_DELETE | libc::NOTE_RENAME) != 0
            {
                // The next server writes to a new file.
                match Self::open(queue, &log.path) {
                    Ok(new) => log.file = new,
                    Err(error) => {
                        eprintln!("adb auto-connect: {}: {error}", log.path.display());
                        return false;
                    }
                }
                log.line.clear();
            }
            if event.filter == libc::EVFILT_VNODE {
                for server in log.started() {
                    hear_client_end(queue, server);
                }
            }
            bell.ring();
            true
        })
    }

    /// Opens the log and follows what is written to it. The file is made when there is none, as
    /// a server makes it, and a server adds to one that is there.
    fn open(queue: &OwnedFd, path: &Path) -> std::io::Result<std::fs::File> {
        use std::os::unix::fs::OpenOptionsExt;
        let file = std::fs::OpenOptions::new()
            .read(true)
            .append(true)
            .create(true)
            .mode(0o640)
            .open(path)?;
        queue_change(
            queue,
            kevent(
                file.as_raw_fd() as usize,
                libc::EVFILT_VNODE,
                libc::EV_ADD | libc::EV_CLEAR,
                libc::NOTE_WRITE | libc::NOTE_EXTEND | libc::NOTE_DELETE | libc::NOTE_RENAME,
            ),
        )?;
        Ok(file)
    }

    /// The numbers of the servers that wrote their first line since the last call.
    fn started(&mut self) -> Vec<libc::pid_t> {
        use std::io::Read;
        let mut written = Vec::new();
        let _ = self.file.read_to_end(&mut written);
        self.line.push_str(&String::from_utf8_lossy(&written));
        let whole = self.line.rfind('\n').map_or(0, |end| end + 1);
        let rest = self.line.split_off(whole);
        let lines = std::mem::replace(&mut self.line, rest);
        lines.lines().filter_map(started_server).collect()
    }
}

/// The number in a server's first line, `--- adb starting (pid 123) ---`.
fn started_server(line: &str) -> Option<libc::pid_t> {
    line.strip_prefix("--- adb starting (pid ")?
        .strip_suffix(") ---")?
        .parse()
        .ok()
}

/// Has the end of the process that started `server` put on the queue. One that has ended has
/// nothing more to tell: the server listened before this look at it.
fn hear_client_end(queue: &OwnedFd, server: libc::pid_t) {
    // SAFETY: zeroed is a valid proc_bsdinfo.
    let mut about: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
    let size = std::mem::size_of::<libc::proc_bsdinfo>() as libc::c_int;
    // SAFETY: a whole proc_bsdinfo of this frame's, and its size.
    let got = unsafe {
        libc::proc_pidinfo(
            server,
            libc::PROC_PIDTBSDINFO,
            0,
            std::ptr::addr_of_mut!(about).cast(),
            size,
        )
    };
    if got == size && about.pbi_ppid > 1 {
        let _ = queue_change(
            queue,
            kevent(
                about.pbi_ppid as usize,
                libc::EVFILT_PROC,
                libc::EV_ADD | libc::EV_ONESHOT,
                libc::NOTE_EXIT,
            ),
        );
    }
}

/// An advertisement, ended when dropped.
struct Advertised {
    connection: DnsServiceRef,
    service: DnsServiceRef,
}

// SAFETY: the references are used once more, to end them, from whichever thread drops this.
unsafe impl Send for Advertised {}

impl Drop for Advertised {
    fn drop(&mut self) {
        // SAFETY: both were made by dns_sd and are ended once, the service first.
        unsafe {
            DNSServiceRefDeallocate(self.service);
            DNSServiceRefDeallocate(self.connection);
        }
    }
}

/// Advertises developer mode's port as an `_adb._tcp` service on `127.0.0.1`, to programs on
/// this computer only.
pub fn advertise(port: u16) -> Option<Box<dyn Send>> {
    let host = format!("dsa-adb-{port}.local.");
    let (Ok(host_c), Ok(name), Ok(regtype)) = (
        CString::new(host),
        CString::new(mdns_instance_name(port)),
        CString::new(MDNS_SERVICE_TYPE),
    ) else {
        return None;
    };
    let mut connection: DnsServiceRef = std::ptr::null_mut();
    // SAFETY: an out pointer for the new connection.
    let code = unsafe { DNSServiceCreateConnection(&mut connection) };
    if code != 0 {
        eprintln!("developer mode: mDNSResponder cannot be reached ({code}); port {port} is not advertised");
        return None;
    }
    let address = [127u8, 0, 0, 1];
    let mut record: DnsRecordRef = std::ptr::null_mut();
    // SAFETY: a live connection, a NUL-terminated name and four bytes of address, which the
    // call copies.
    let code = unsafe {
        DNSServiceRegisterRecord(
            connection,
            &mut record,
            FLAGS_UNIQUE,
            INTERFACE_LOCAL_ONLY,
            host_c.as_ptr(),
            TYPE_A,
            CLASS_IN,
            address.len() as u16,
            address.as_ptr().cast(),
            TTL,
            Some(record_registered),
            std::ptr::null_mut(),
        )
    };
    if code != 0 {
        // SAFETY: made above, ended once.
        unsafe { DNSServiceRefDeallocate(connection) };
        eprintln!("developer mode: mDNSResponder refuses the loopback host record ({code})");
        return None;
    }
    let mut service: DnsServiceRef = connection;
    // SAFETY: `service` starts as the shared connection, as ShareConnection requires; the
    // strings live through the call, which copies them. No callback: nothing is read back.
    let code = unsafe {
        DNSServiceRegister(
            &mut service,
            FLAGS_SHARE_CONNECTION,
            INTERFACE_LOCAL_ONLY,
            name.as_ptr(),
            regtype.as_ptr(),
            std::ptr::null(),
            host_c.as_ptr(),
            port.to_be(),
            0,
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null_mut(),
        )
    };
    if code != 0 {
        // SAFETY: made above, ended once.
        unsafe { DNSServiceRefDeallocate(connection) };
        eprintln!("developer mode: mDNSResponder refuses the service of port {port} ({code})");
        return None;
    }
    Some(Box::new(Advertised {
        connection,
        service,
    }))
}

/// The advertiser developer mode uses on macOS.
pub fn advertiser() -> AdbAdvertise {
    Arc::new(advertise)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, Write};
    use std::sync::mpsc::{Receiver, RecvTimeoutError};
    use std::time::Duration;

    const SOON: Duration = Duration::from_secs(10);

    /// A bell, and what gets a message each time it rings.
    fn heard_bell() -> (Bell, Receiver<()>) {
        let bell = Bell::new();
        let (told, tell) = std::sync::mpsc::channel();
        let listening = bell.clone();
        std::thread::spawn(move || {
            let mut seen = 0;
            while listening.wait(&mut seen) {
                let _ = told.send(());
            }
        });
        (bell, tell)
    }

    fn message(kind: u32, body: &[u8]) -> Vec<u8> {
        let mut message = 0u64.to_ne_bytes().to_vec();
        message.extend(kind.to_ne_bytes());
        message.extend((16 + body.len() as u16).to_ne_bytes());
        message.extend(0u16.to_ne_bytes());
        message.extend(body);
        message
    }

    #[test]
    fn nfr3_what_the_kernel_tells_of_a_listener_is_read() {
        let update = |events: u64| {
            let mut body = 7u64.to_ne_bytes().to_vec();
            body.extend(events.to_ne_bytes());
            body.extend([0; 200]);
            message(SOURCE_UPDATE, &body)
        };
        assert_eq!(std::mem::size_of::<AddAllSources>(), 56);
        assert_eq!(told_of_listener(&message(0, &[])), Ok(false));
        assert_eq!(told_of_listener(&update(0)), Ok(false));
        assert_eq!(told_of_listener(&update(BEGAN_TO_LISTEN)), Ok(true));
        assert_eq!(told_of_listener(&update(EVENTS_LOST)), Ok(true));
        // A socket that is gone, then one that listens, in one record.
        let mut both = message(10002, &7u64.to_ne_bytes());
        both.extend(update(BEGAN_TO_LISTEN));
        assert_eq!(told_of_listener(&both), Ok(true));
        assert_eq!(
            told_of_listener(&message(REFUSED, &(libc::EPERM as u32).to_ne_bytes())),
            Err(libc::EPERM)
        );
        // Less than a message is nothing.
        assert_eq!(told_of_listener(&both[..10]), Ok(false));
        assert_eq!(told_of_listener(&[0; 64]), Ok(false));
    }

    #[test]
    fn nfr3_an_adb_server_is_heard_when_its_port_begins_to_listen() {
        let (bell, tell) = heard_bell();
        let hearing = match listeners(bell.clone()) {
            Ok(hearing) => hearing,
            Err(why) => {
                // Before macOS 14 the kernel has no such event, and the log is followed.
                let release = std::process::Command::new("sw_vers")
                    .arg("-productVersion")
                    .output()
                    .unwrap();
                let release = String::from_utf8(release.stdout).unwrap();
                let major: u32 = release.split('.').next().unwrap().trim().parse().unwrap();
                assert!(major < 14, "macOS {release}: {why}");
                return;
            }
        };
        let server = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
        tell.recv_timeout(SOON).unwrap();
        // One connection is enough, though nobody accepts yet.
        std::net::TcpStream::connect(server.local_addr().unwrap()).unwrap();
        drop(hearing);
        bell.close();
    }

    #[test]
    fn nfr3_an_adb_server_start_is_heard_from_its_log_and_its_clients_end() {
        let log = std::env::temp_dir().join(format!("dsa-adb-log-{}", std::process::id()));
        std::fs::write(&log, "--- adb starting (pid 1) ---\n").unwrap();
        let (bell, tell) = heard_bell();
        let followed = ServerLog::follow(&log, bell.clone()).unwrap();
        let quiet = |why: &str| {
            assert_eq!(
                tell.recv_timeout(Duration::from_millis(300)),
                Err(RecvTimeoutError::Timeout),
                "{why}"
            );
        };
        quiet("nothing rings while no server starts");
        // A client that has started a server, and ends when it is told to.
        let mut client = std::process::Command::new("/bin/sh")
            .args(["-c", "sleep 60 >/dev/null & echo $!; read -r end; exit 0"])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let mut server = String::new();
        std::io::BufReader::new(client.stdout.take().unwrap())
            .read_line(&mut server)
            .unwrap();
        let server: libc::pid_t = server.trim().parse().unwrap();
        let mut file = std::fs::OpenOptions::new().append(true).open(&log).unwrap();
        file.write_all(format!("--- adb starting (pid {server}) ---\n").as_bytes())
            .unwrap();
        tell.recv_timeout(SOON).unwrap();
        while tell.recv_timeout(Duration::from_millis(300)).is_ok() {}
        quiet("a start is told once, not again and again");
        drop(client.stdin.take());
        client.wait().unwrap();
        tell.recv_timeout(SOON).unwrap();
        // SAFETY: the process this test started.
        unsafe { libc::kill(server, libc::SIGKILL) };
        drop(followed);
        bell.close();
        let _ = std::fs::remove_file(&log);
    }
}
