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
use std::time::Duration;

use dsa_host_core::adb_discovery::{
    adb_server_port, mdns_instance_name, AdbAdvertise, AdbServerLink, AdbServerStarts,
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

/// The file each adb server of this user writes to as it starts (adb's `GetLogFilePath`).
fn server_log() -> PathBuf {
    if let Some(path) = std::env::var_os("ANDROID_ADB_LOG_PATH") {
        return path.into();
    }
    let folder = std::env::var_os("TMPDIR").unwrap_or_else(|| "/tmp".into());
    // SAFETY: no preconditions.
    PathBuf::from(folder).join(format!("adb.{}.log", unsafe { libc::getuid() }))
}

/// Hears each adb server of this user start, while auto-connect waits for one: a starting
/// server opens its log and writes its first line there.
pub fn adb_server_starts() -> AdbServerStarts {
    Arc::new(|bell: Bell| {
        let log = server_log();
        ServerLog::follow(&log, bell)
            .map(|followed| Box::new(followed) as Box<dyn Send>)
            .map_err(|error| format!("adb's log {}: {error}", log.display()))
    })
}

/// A server writes its first line just before it listens, and macOS tells nobody of a port
/// that begins to listen, so a start is told again this often while the server gets there ...
const STARTING: Duration = Duration::from_millis(100);
/// ... and for this many times. Whoever hears it ends [`ServerLog`] once the server answers.
const STARTING_TIMES: u32 = 30;

/// Rings a bell each time the log is written to, until it is dropped. The thread sleeps in
/// between.
struct ServerLog {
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

/// Opens the log and follows what is written to it. The file is made when there is none, as
/// a server makes it, and a server adds to one that is there.
fn follow_log(queue: &OwnedFd, log: &Path) -> std::io::Result<std::fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    let file = std::fs::OpenOptions::new()
        .append(true)
        .create(true)
        .mode(0o640)
        .open(log)?;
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

impl ServerLog {
    fn follow(log: &Path, bell: Bell) -> std::io::Result<ServerLog> {
        // SAFETY: no arguments; the result is checked.
        let queue = unsafe { libc::kqueue() };
        if queue < 0 {
            return Err(std::io::Error::last_os_error());
        }
        // SAFETY: made just now, and this function's own.
        let queue = Arc::new(unsafe { OwnedFd::from_raw_fd(queue) });
        queue_change(&queue, kevent(STOP, libc::EVFILT_USER, libc::EV_ADD, 0))?;
        let mut file = follow_log(&queue, log)?;
        let log = log.to_path_buf();
        let waits = Arc::clone(&queue);
        let thread = std::thread::Builder::new()
            .name("dsa-adb-starts".into())
            .spawn(move || {
                let mut starting = 0;
                loop {
                    let pause = libc::timespec {
                        tv_sec: 0,
                        tv_nsec: STARTING.as_nanos() as _,
                    };
                    let mut heard = kevent(0, 0, 0, 0);
                    // SAFETY: no change, room for the one event of this frame's, and a time of
                    // this frame's while a server starts.
                    let got = unsafe {
                        libc::kevent(
                            waits.as_raw_fd(),
                            std::ptr::null(),
                            0,
                            &mut heard,
                            1,
                            if starting > 0 {
                                &pause
                            } else {
                                std::ptr::null()
                            },
                        )
                    };
                    if got < 0 {
                        let error = std::io::Error::last_os_error();
                        if error.kind() == std::io::ErrorKind::Interrupted {
                            continue;
                        }
                        return;
                    }
                    if got == 0 {
                        starting -= 1;
                        bell.ring();
                        continue;
                    }
                    if heard.filter == libc::EVFILT_USER {
                        return;
                    }
                    if heard.fflags & (libc::NOTE_DELETE | libc::NOTE_RENAME) != 0 {
                        // The next server writes to a new file.
                        match follow_log(&waits, &log) {
                            Ok(new) => drop(std::mem::replace(&mut file, new)),
                            Err(error) => {
                                eprintln!("adb auto-connect: {}: {error}", log.display());
                                return;
                            }
                        }
                        continue;
                    }
                    starting = STARTING_TIMES;
                    bell.ring();
                }
            })?;
        Ok(ServerLog {
            queue,
            thread: Some(thread),
        })
    }
}

impl Drop for ServerLog {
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

    #[test]
    fn nfr3_an_adb_server_start_is_heard_from_its_log() {
        let log = std::env::temp_dir().join(format!("dsa-adb-log-{}", std::process::id()));
        let bell = Bell::new();
        let (told, tell) = std::sync::mpsc::channel();
        let listening = bell.clone();
        std::thread::spawn(move || {
            let mut seen = 0;
            while listening.wait(&mut seen) {
                let _ = told.send(());
            }
        });
        let followed = ServerLog::follow(&log, bell.clone()).unwrap();
        assert!(
            tell.recv_timeout(Duration::from_millis(300)).is_err(),
            "nothing rings while no server starts"
        );
        use std::io::Write;
        let mut file = std::fs::OpenOptions::new().append(true).open(&log).unwrap();
        writeln!(file, "--- adb starting (pid 1) ---").unwrap();
        tell.recv_timeout(Duration::from_secs(10)).unwrap();
        drop(followed);
        bell.close();
        let _ = std::fs::remove_file(&log);
    }
}
