//! How adb on this computer finds a user's developer mode port, the Linux part: the user's own
//! adb server, hearing one start (the file it writes where it listens), and the port's mDNS
//! advertisement through Avahi on the system bus.
//!
//! The service runs as root for every user, so its own environment says nothing of a user's
//! adb. The user's adb server is the process of theirs that adb started with `fork-server`;
//! its command line says where it listens (`-L tcp:5037`), and its environment carries the
//! `ANDROID_ADB_SERVER_PORT` it was started with. Only the user's own server is attached, so
//! one user's Android never shows in another user's adb.
//!
//! An adb server on Linux writes the path of its program to `~/.android/adb.<port>` each time it
//! starts, once its port listens (adb's `client/main.cpp`, since Android 10's). So a start is
//! heard as that write (inotify), and no port is held for it: the emulators' ports, which the
//! server also connects to, are refused at once on Linux, before the server listens. The file
//! stays when its server ends. It says nothing by being there: only a program that wrote it and
//! closed it does, so the file of an earlier server is never taken for a new one.

use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use dsa_host_core::adb_discovery::{
    adb_server_port, mdns_instance_name, AdbAdvertise, AdbServerLink, AdbServerStarts, NotHeard,
    ADB_SERVER_PORT_VARIABLE, MDNS_SERVICE_TYPE,
};
use dsa_host_core::backup::FileAccess;
use dsa_host_core::queue::Bell;
use dsa_host_core::session::AdbKeySource;
use dsa_host_unix::kernel_process::with_rights;
use dsa_host_unix::paths::c_path;
use dsa_host_unix::wake::ListenWake;
use dsa_transport::stream::Readiness;
use dsa_transport::Closer;
use zbus::blocking::{Connection, Proxy};
use zbus::zvariant::OwnedObjectPath;

use crate::devices::dbus::proxy;

/// How long a found adb server port is used before `/proc` is read again.
const LOOK_AGAIN: Duration = Duration::from_secs(10);

const AVAHI: &str = "org.freedesktop.Avahi";
const AVAHI_SERVER: &str = "org.freedesktop.Avahi.Server";
const AVAHI_ENTRY_GROUP: &str = "org.freedesktop.Avahi.EntryGroup";
/// `AVAHI_IF_UNSPEC`: every interface Avahi publishes on.
const AVAHI_IF_UNSPEC: i32 = -1;
/// `AVAHI_PROTO_INET`: the record is an IPv4 one.
const AVAHI_PROTO_INET: i32 = 0;
/// `AVAHI_PUBLISH_NO_REVERSE`: no PTR record for 127.0.0.1, which is localhost's own.
const AVAHI_PUBLISH_NO_REVERSE: u32 = 16;

/// The port an adb server's command line says it listens on: `-L tcp:5037`,
/// `-L tcp:localhost:5037` or `-P 5037`. `None` when the command line is not an adb server's.
pub fn server_port_from_args(args: &[String]) -> Option<u16> {
    let program = args.first()?;
    let name = program.rsplit('/').next().unwrap_or(program);
    if !name.starts_with("adb") || !args.iter().any(|arg| arg == "fork-server") {
        return None;
    }
    let mut found = None;
    for pair in args.windows(2) {
        match pair[0].as_str() {
            "-L" => {
                found = pair[1]
                    .strip_prefix("tcp:")
                    .and_then(|spec| spec.rsplit(':').next())
                    .and_then(|port| port.parse::<u16>().ok())
                    .or(found)
            }
            "-P" => found = pair[1].parse::<u16>().ok().or(found),
            _ => {}
        }
    }
    found
}

fn split_nul(bytes: &[u8]) -> Vec<String> {
    bytes
        .split(|byte| *byte == 0)
        .filter(|part| !part.is_empty())
        .map(|part| String::from_utf8_lossy(part).into_owned())
        .collect()
}

/// The port of the adb server `uid` runs, or `None` when they run none.
pub fn user_server_port(uid: u32) -> Option<u16> {
    let processes = std::fs::read_dir("/proc").ok()?;
    for process in processes.flatten() {
        let path = process.path();
        let is_pid = path
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.bytes().all(|byte| byte.is_ascii_digit()));
        if !is_pid || std::fs::metadata(&path).map(|m| m.uid()).ok() != Some(uid) {
            continue;
        }
        let Ok(cmdline) = std::fs::read(path.join("cmdline")) else {
            continue;
        };
        let args = split_nul(&cmdline);
        if let Some(port) = server_port_from_args(&args) {
            return Some(port);
        }
        if args
            .first()
            .and_then(|program| program.rsplit('/').next())
            .is_some_and(|name| name.starts_with("adb"))
            && args.iter().any(|arg| arg == "fork-server")
        {
            // A server started without a port on its command line: it took the variable.
            let environment = std::fs::read(path.join("environ")).unwrap_or_default();
            let variable = split_nul(&environment).into_iter().find_map(|entry| {
                entry
                    .strip_prefix(ADB_SERVER_PORT_VARIABLE)
                    .and_then(|rest| rest.strip_prefix('='))
                    .map(str::to_string)
            });
            return Some(adb_server_port(variable.as_deref()));
        }
    }
    None
}

/// The public key the adb of the user whose home folder is `home` signs with, as it is each time it
/// is asked for. The file is theirs, so it is read with their rights.
pub fn adb_key_of(home: &Path, as_user: FileAccess) -> AdbKeySource {
    let files = dsa_host_core::adb_keys::key_files(home, None);
    Arc::new(move || {
        with_rights(Some(&as_user), || {
            Ok(dsa_host_core::adb_keys::current(&files))
        })
        .unwrap_or_else(|why| {
            eprintln!("adb key: the user's key cannot be read: {why}");
            None
        })
    })
}

/// When the user's adb server port was last looked up, and what was found.
type LastLookup = Option<(Instant, Option<u16>)>;

/// A link to the adb server of the user `uid`. While they run none it is refused, so
/// auto-connect waits for one.
pub fn adb_server_of(uid: u32) -> AdbServerLink {
    let found: Arc<Mutex<LastLookup>> = Arc::default();
    let inner = dsa_host_core::adb_discovery::loopback_link({
        let found = Arc::clone(&found);
        move || {
            let mut found = found.lock().unwrap_or_else(|e| e.into_inner());
            let current: LastLookup = *found;
            let port = match current {
                Some((at, Some(port))) if at.elapsed() < LOOK_AGAIN => Some(port),
                _ => {
                    let port = user_server_port(uid);
                    *found = Some((Instant::now(), port));
                    port
                }
            };
            // Port 0 is never listened on, so no server means a refused connection.
            port.unwrap_or(0)
        }
    });
    Arc::new(move || {
        let stream = inner();
        if stream.is_err() {
            // The server went away or moved: look again next time.
            *found.lock().unwrap_or_else(|e| e.into_inner()) = None;
        }
        stream
    })
}

/// Hears each adb server start of the user whose home folder is `home`. The folder is watched
/// with the user's own rights, which `as_user` gives.
pub fn adb_server_starts_of(home: PathBuf, as_user: FileAccess) -> AdbServerStarts {
    Arc::new(move |bell: Bell| {
        StartWatch::open(home.join(".android"), Arc::clone(&as_user), bell)
            .map(|watch| Box::new(watch) as Box<dyn Send>)
            .map_err(NotHeard::Refused)
    })
}

/// Whether adb gives this name to the file a server writes: `adb.<port>`.
fn names_a_server(name: &[u8]) -> bool {
    name.strip_prefix(b"adb.")
        .is_some_and(|port| !port.is_empty() && port.iter().all(u8::is_ascii_digit))
}

/// Rings a bell for each adb server that writes its file, until it is dropped. Its thread sleeps
/// in the kernel between the writes.
struct StartWatch {
    end: Closer,
    thread: Option<JoinHandle<()>>,
}

impl StartWatch {
    fn open(folder: PathBuf, as_user: FileAccess, bell: Bell) -> Result<StartWatch, String> {
        let wake = ListenWake::new().map_err(|why| why.to_string())?;
        let end = wake.closer();
        let mut watched = ServerFiles::open(folder, as_user)?;
        let thread = std::thread::Builder::new()
            .name("dsa-adb-starts".into())
            .spawn(move || loop {
                match wake.wait(watched.events.as_raw_fd(), None) {
                    Ok(Readiness::Ready) => {}
                    Err(why) if why.kind() == io::ErrorKind::Interrupted => continue,
                    _ => return,
                }
                if watched.server_started() {
                    bell.ring();
                }
            })
            .map_err(|why| format!("no thread: {why}"))?;
        Ok(StartWatch {
            end,
            thread: Some(thread),
        })
    }
}

impl Drop for StartWatch {
    fn drop(&mut self) {
        self.end.close();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// The folder adb servers write their files in, watched. While it is not there, the nearest
/// folder above it is, for the next one on the way being made.
struct ServerFiles {
    events: OwnedFd,
    folder: PathBuf,
    as_user: FileAccess,
    /// The watch, and the name that matters in it: any server's file where there is none.
    now: Option<(i32, Option<Vec<u8>>)>,
}

impl ServerFiles {
    fn open(folder: PathBuf, as_user: FileAccess) -> Result<ServerFiles, String> {
        // SAFETY: plain flags.
        let events = unsafe { libc::inotify_init1(libc::IN_NONBLOCK | libc::IN_CLOEXEC) };
        if events < 0 {
            return Err(format!("inotify: {}", io::Error::last_os_error()));
        }
        let mut watched = ServerFiles {
            // SAFETY: a descriptor just made and owned by nobody else.
            events: unsafe { OwnedFd::from_raw_fd(events) },
            folder,
            as_user,
            now: None,
        };
        watched.watch()?;
        Ok(watched)
    }

    fn add(&self, folder: &Path, mask: u32) -> io::Result<i32> {
        let path = c_path(folder)?;
        let mask = mask | libc::IN_ONLYDIR | libc::IN_DELETE_SELF | libc::IN_MOVE_SELF;
        // SAFETY: an open inotify descriptor and a NUL-terminated path.
        let watch =
            unsafe { libc::inotify_add_watch(self.events.as_raw_fd(), path.as_ptr(), mask) };
        if watch < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(watch)
    }

    fn remove(&self, watch: i32) {
        // SAFETY: an open inotify descriptor; a watch already gone is refused harmlessly.
        unsafe { libc::inotify_rm_watch(self.events.as_raw_fd(), watch) };
    }

    /// Watches the folder, or the nearest one above it that there is.
    fn watch(&mut self) -> Result<(), String> {
        let before = self.now.take();
        let now = with_rights(Some(&self.as_user), || self.nearest())?;
        if let Some((watch, _)) = before.filter(|(watch, _)| *watch != now.0) {
            self.remove(watch);
        }
        self.now = Some(now);
        Ok(())
    }

    fn nearest(&self) -> Result<(i32, Option<Vec<u8>>), String> {
        let why = |folder: &Path, why: io::Error| format!("{}: {why}", folder.display());
        'again: loop {
            match self.add(&self.folder, libc::IN_CLOSE_WRITE) {
                Ok(watch) => return Ok((watch, None)),
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(why(&self.folder, error)),
            }
            let mut missing = self.folder.as_path();
            while let (Some(above), Some(name)) = (missing.parent(), missing.file_name()) {
                match self.add(above, libc::IN_CREATE | libc::IN_MOVED_TO) {
                    Ok(watch) if missing.exists() => {
                        // It was made before the watch was there.
                        self.remove(watch);
                        continue 'again;
                    }
                    Ok(watch) => return Ok((watch, Some(name.as_bytes().to_vec()))),
                    Err(error) if error.kind() == io::ErrorKind::NotFound => missing = above,
                    Err(error) => return Err(why(above, error)),
                }
            }
            return Err(format!("no folder above {}", self.folder.display()));
        }
    }

    /// Takes the events that wait. Whether a server may have started: one wrote its file, or the
    /// folder it writes in came, in which it may have written already, or events were lost. Where
    /// the watched folder went, the watch is set again as at the start; only the kernel's refusal
    /// ends it.
    fn server_started(&mut self) -> bool {
        const EVENT: usize = std::mem::size_of::<libc::inotify_event>();
        let mut buffer = [0u8; 4096];
        let (mut started, mut moved) = (false, false);
        loop {
            // SAFETY: a buffer of the length given.
            let read = unsafe {
                libc::read(
                    self.events.as_raw_fd(),
                    buffer.as_mut_ptr().cast(),
                    buffer.len(),
                )
            };
            let Some(read) = usize::try_from(read).ok().filter(|read| *read > 0) else {
                break;
            };
            let mut at = 0;
            while at + EVENT <= read {
                // SAFETY: the kernel writes whole events; read unaligned from the byte buffer.
                let event: libc::inotify_event =
                    unsafe { std::ptr::read_unaligned(buffer[at..].as_ptr().cast()) };
                let end = at + EVENT + event.len as usize;
                let name = &buffer[at + EVENT..end.min(read)];
                let name = name.split(|byte| *byte == 0).next().unwrap_or_default();
                at = end;
                if event.mask & libc::IN_Q_OVERFLOW != 0 {
                    // Events were lost, one of them maybe a server's.
                    (started, moved) = (true, true);
                    continue;
                }
                let Some((_, wanted)) = (self.now.as_ref()).filter(|(now, _)| *now == event.wd)
                else {
                    continue;
                };
                const GONE: u32 =
                    libc::IN_DELETE_SELF | libc::IN_MOVE_SELF | libc::IN_UNMOUNT | libc::IN_IGNORED;
                match wanted {
                    _ if event.mask & GONE != 0 => moved = true,
                    None => started |= names_a_server(name),
                    Some(wanted) => moved |= name == wanted.as_slice(),
                }
            }
        }
        if moved {
            if let Err(why) = self.watch() {
                eprintln!(
                    "adb auto-connect: an adb server's start is no longer heard ({why}); attach \
                     DSA with `adb connect` once adb runs"
                );
            }
        }
        started || moved
    }
}

/// An entry group Avahi publishes until it is freed.
struct Published {
    group: Proxy<'static>,
}

impl Drop for Published {
    fn drop(&mut self) {
        let _ = self.group.call::<_, _, ()>("Free", &());
    }
}

fn publish(port: u16) -> Result<Published, String> {
    let connection = Connection::system().map_err(|e| format!("the system bus: {e}"))?;
    let server = proxy(&connection, AVAHI, "/".into(), AVAHI_SERVER)?;
    let path: OwnedObjectPath = server
        .call("EntryGroupNew", &())
        .map_err(|e| format!("Avahi gives no entry group: {e}"))?;
    let group: Proxy<'static> = proxy(
        &connection,
        AVAHI,
        path.as_str().to_string(),
        AVAHI_ENTRY_GROUP,
    )?;
    let host = format!("dsa-adb-{port}.local");
    group
        .call::<_, _, ()>(
            "AddAddress",
            &(
                AVAHI_IF_UNSPEC,
                AVAHI_PROTO_INET,
                AVAHI_PUBLISH_NO_REVERSE,
                host.as_str(),
                "127.0.0.1",
            ),
        )
        .map_err(|e| format!("Avahi refuses the loopback address: {e}"))?;
    let txt: Vec<Vec<u8>> = Vec::new();
    group
        .call::<_, _, ()>(
            "AddService",
            &(
                AVAHI_IF_UNSPEC,
                AVAHI_PROTO_INET,
                0u32,
                mdns_instance_name(port),
                MDNS_SERVICE_TYPE,
                "",
                host.as_str(),
                port,
                txt,
            ),
        )
        .map_err(|e| format!("Avahi refuses the service: {e}"))?;
    group
        .call::<_, _, ()>("Commit", &())
        .map_err(|e| format!("Avahi does not publish: {e}"))?;
    Ok(Published { group })
}

/// Advertises developer mode's port as an `_adb._tcp` service whose only address is
/// `127.0.0.1`, through Avahi when it runs. Without it, nothing is advertised and the log
/// says so; auto-connect and `adb connect` still work.
pub fn advertise(port: u16) -> Option<Box<dyn Send>> {
    match publish(port) {
        Ok(published) => Some(Box::new(published)),
        Err(why) => {
            eprintln!("developer mode: port {port} is not advertised over mDNS: {why}");
            None
        }
    }
}

/// The advertiser developer mode uses on Linux.
pub fn advertiser() -> AdbAdvertise {
    Arc::new(advertise)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(line: &str) -> Vec<String> {
        line.split(' ').map(str::to_string).collect()
    }

    /// A user's home folder that goes with the test, and what hears an adb server start in it.
    struct Home {
        folder: PathBuf,
        bell: Bell,
        seen: u64,
        starts: AdbServerStarts,
    }

    impl Home {
        fn new(name: &str) -> Home {
            let folder = std::env::temp_dir().join(format!("dsa-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&folder);
            std::fs::create_dir_all(&folder).unwrap();
            let own: FileAccess = Arc::new(|work: &mut dyn FnMut()| {
                work();
                Ok(())
            });
            Home {
                starts: adb_server_starts_of(folder.clone(), own),
                folder,
                bell: Bell::new(),
                seen: 0,
            }
        }

        fn hear(&self) -> Box<dyn Send> {
            (self.starts)(self.bell.clone()).unwrap()
        }

        /// Writes `name` in `.android` as adb does: the whole file anew.
        fn write(&self, name: &str) {
            std::fs::create_dir_all(self.folder.join(".android")).unwrap();
            std::fs::write(self.folder.join(".android").join(name), "/usr/bin/adb").unwrap();
        }

        fn rang(&mut self, within: Duration) -> bool {
            let before = self.seen;
            (self.bell).wait_until(&mut self.seen, Some(Instant::now() + within));
            self.seen != before
        }
    }

    impl Drop for Home {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.folder);
        }
    }

    #[test]
    fn fr36_the_users_adb_key_is_read_with_their_rights_each_time_adb_connects() {
        let home = Home::new("adb-key");
        let asked = Arc::new(Mutex::new(0));
        let counted = Arc::clone(&asked);
        let own: FileAccess = Arc::new(move |work: &mut dyn FnMut()| {
            *counted.lock().unwrap() += 1;
            work();
            Ok(())
        });
        let key = adb_key_of(&home.folder, own);
        assert_eq!(key(), None, "adb has made none yet");
        // adb makes one while Android runs.
        let public = "A".repeat(700);
        std::fs::create_dir_all(home.folder.join(".android")).unwrap();
        std::fs::write(
            home.folder.join(".android/adbkey.pub"),
            format!("{public} someone@computer\n"),
        )
        .unwrap();
        assert_eq!(key(), Some(public));
        assert_eq!(*asked.lock().unwrap(), 2);
        // Without the user's rights it is not read, whatever the service itself may read.
        let refused: FileAccess = Arc::new(|_: &mut dyn FnMut()| Err("signed out".into()));
        assert_eq!(adb_key_of(&home.folder, refused)(), None);
    }

    const SOON: Duration = Duration::from_secs(10);
    const A_WHILE: Duration = Duration::from_millis(200);

    #[test]
    fn nfr3_an_adb_server_is_heard_by_the_file_it_writes_when_it_starts() {
        let mut home = Home::new("adb-starts");
        // An earlier server's file, which stayed: it is no server.
        home.write("adb.5037");
        let heard = home.hear();
        assert!(!home.rang(A_WHILE), "a file that was there is no start");
        // The next server writes the same file again.
        home.write("adb.5037");
        assert!(home.rang(SOON));
        // One on another port is a server too; adb's keys are not.
        home.write("adb.6000");
        assert!(home.rang(SOON));
        home.write("adbkey");
        home.write("adb.log");
        assert!(!home.rang(A_WHILE), "only a server's file is a start");
        drop(heard);
        home.write("adb.5037");
        assert!(!home.rang(A_WHILE), "nothing listens any more");
    }

    #[test]
    fn nfr3_the_users_first_adb_server_is_heard_too() {
        let mut home = Home::new("adb-first-start");
        let _heard = home.hear();
        std::fs::write(home.folder.join("notes"), "").unwrap();
        assert!(!home.rang(A_WHILE));
        // adb makes its folder, and may have written there before the folder was watched.
        home.write("adb.5037");
        assert!(home.rang(SOON));
        while home.rang(A_WHILE) {}
        home.write("adb.5037");
        assert!(home.rang(SOON), "the folder itself is watched now");
    }

    #[test]
    fn nfr3_an_adb_folder_that_went_is_watched_again_once_it_is_made_again() {
        let mut home = Home::new("adb-folder-again");
        home.write("adb.5037");
        let _heard = home.hear();
        let folder = home.folder.join(".android");
        let aside = home.folder.join("aside");
        for moved in [false, true, false] {
            if moved {
                std::fs::rename(&folder, &aside).unwrap();
            } else {
                std::fs::remove_dir_all(&folder).unwrap();
            }
            assert!(home.rang(SOON), "the folder went (moved: {moved})");
            while home.rang(A_WHILE) {}
            // Made again, and only then written in: each is heard.
            std::fs::create_dir(&folder).unwrap();
            assert!(home.rang(SOON), "the folder came (moved: {moved})");
            while home.rang(A_WHILE) {}
            home.write("adb.5037");
            assert!(home.rang(SOON), "a server started (moved: {moved})");
            while home.rang(A_WHILE) {}
        }
        // What is written in the folder that was moved away is no server's.
        std::fs::write(aside.join("adb.5037"), "").unwrap();
        assert!(!home.rang(A_WHILE));
    }

    #[test]
    fn nfr3_events_the_kernel_dropped_make_one_look_at_the_server_and_keep_the_watch() {
        let home = Home::new("adb-overflow");
        home.write("adbkey");
        let own: FileAccess = Arc::new(|work: &mut dyn FnMut()| {
            work();
            Ok(())
        });
        let mut watched = ServerFiles::open(home.folder.join(".android"), own).unwrap();
        home.write("adbkey");
        assert!(!watched.server_started(), "a key is no server");
        // The bytes that wait. A key's event takes 32 with its name; the kernel's word that it
        // dropped events has no name and takes 16.
        let events = watched.events.as_raw_fd();
        let waiting = || {
            let mut bytes: libc::c_int = 0;
            // SAFETY: an open inotify descriptor and a number to fill in.
            let told = unsafe { libc::ioctl(events, libc::FIONREAD, &raw mut bytes) };
            assert_eq!(told, 0, "{}", io::Error::last_os_error());
            bytes
        };
        let most = std::fs::read_to_string("/proc/sys/fs/inotify/max_queued_events").unwrap();
        let most: usize = most.trim().parse().unwrap();
        let mut written = 0;
        while waiting() % 32 != 16 && written <= 4 * most {
            // Two files in turn: the kernel joins an event with an equal one just before it.
            for turn in 0..1024 {
                home.write(["adbkey", "adbkey.pub"][turn % 2]);
            }
            written += 1024;
        }
        let queued = waiting();
        assert_eq!(
            queued % 32,
            16,
            "the kernel dropped nothing: {written} files written, {queued} bytes wait, and it \
             says that it keeps {most} events"
        );
        assert!(
            watched.server_started(),
            "one of those lost may be a server's: {written} files written, {queued} bytes \
             waited, at most {most} events kept"
        );
        assert!(!watched.server_started(), "it is said once");
        home.write("adb.5037");
        assert!(watched.server_started(), "the folder is watched still");
    }

    #[test]
    fn nfr3_a_folder_that_cannot_be_watched_is_a_refusal_and_not_a_reason_to_look_on_the_clock() {
        let home = Home::new("adb-no-folder");
        std::fs::write(home.folder.join(".android"), "").unwrap();
        let refused = (home.starts)(home.bell.clone()).err();
        assert!(matches!(refused, Some(NotHeard::Refused(_))), "{refused:?}");
    }

    #[test]
    fn fr20_the_adb_server_port_is_read_from_its_command_line() {
        assert_eq!(
            server_port_from_args(&args("adb -L tcp:5037 fork-server server --reply-fd 4")),
            Some(5037)
        );
        assert_eq!(
            server_port_from_args(&args(
                "/opt/android/platform-tools/adb -L tcp:localhost:5038 fork-server server"
            )),
            Some(5038)
        );
        assert_eq!(
            server_port_from_args(&args("adb -P 6000 fork-server server")),
            Some(6000)
        );
        assert_eq!(server_port_from_args(&args("adb fork-server server")), None);
        assert_eq!(server_port_from_args(&args("adb devices")), None);
        assert_eq!(
            server_port_from_args(&args("bash -L tcp:5037 fork-server")),
            None
        );
    }
}
