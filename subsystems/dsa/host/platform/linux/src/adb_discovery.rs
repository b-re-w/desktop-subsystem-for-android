//! How adb on this computer finds a user's developer mode port, the Linux part: the user's own
//! adb server, and the port's mDNS advertisement through Avahi on the system bus.
//!
//! The service runs as root for every user, so its own environment says nothing of a user's
//! adb. The user's adb server is the process of theirs that adb started with `fork-server`;
//! its command line says where it listens (`-L tcp:5037`), and its environment carries the
//! `ANDROID_ADB_SERVER_PORT` it was started with. Only the user's own server is attached, so
//! one user's Android never shows in another user's adb.

use std::os::unix::fs::MetadataExt;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use dsa_host_core::adb_discovery::{
    adb_server_port, mdns_instance_name, AdbAdvertise, AdbServerLink, AdbServerStarts,
    ADB_SERVER_PORT_VARIABLE, MDNS_SERVICE_TYPE,
};
use dsa_host_core::file_share::ShareHost;
use dsa_host_core::queue::Bell;
use zbus::blocking::{Connection, Proxy};
use zbus::zvariant::OwnedObjectPath;

use crate::devices::dbus::proxy;
use crate::devices::file_share::UserFolders;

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

/// The folder adb keeps its files in, inside the user's home.
const ADB_FOLDER: &str = ".android";

/// Hears each adb server of the user `uid` start, while auto-connect waits for one: a server
/// that has begun to listen writes where its program is to `.android/adb.<port>` in the user's
/// home (adb's `client/main.cpp`), however it was started. The home is followed with the user's
/// own rights: one on a network or encrypted for the user may be closed to root.
pub fn adb_server_starts_of(uid: u32) -> AdbServerStarts {
    Arc::new(move |bell: Bell| {
        let home = crate::users::Account::of_uid(uid)?.home;
        UserFolders::for_uid(uid)
            .and_then(|user| ServerFiles::follow(user, &home, bell))
            .map(|files| Box::new(files) as Box<dyn Send>)
            .map_err(|error| format!("the files adb keeps in {}: {error}", home.display()))
    })
}

/// Rings a bell each time a file adb's servers write is written in a home's `.android`, until
/// it is dropped. The thread sleeps in between.
struct ServerFiles {
    wake: std::os::unix::net::UnixStream,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl ServerFiles {
    /// Follows `home` as `user`, on this thread and on the one that waits.
    fn follow(
        user: UserFolders,
        home: &std::path::Path,
        bell: Bell,
    ) -> std::io::Result<ServerFiles> {
        use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
        // SAFETY: plain flags; the result is checked.
        let fd = unsafe { libc::inotify_init1(libc::IN_CLOEXEC | libc::IN_NONBLOCK) };
        if fd < 0 {
            return Err(std::io::Error::last_os_error());
        }
        // SAFETY: made just now, and this function's own.
        let inotify = unsafe { OwnedFd::from_raw_fd(fd) };
        let folder = home.join(ADB_FOLDER);
        let written = libc::IN_CLOSE_WRITE | libc::IN_MOVED_TO | libc::IN_ONLYDIR;
        // Before the folder, so that one made in between is heard of.
        let mut home_watch = Err(std::io::ErrorKind::PermissionDenied.into());
        let mut folder_watched = false;
        user.as_user(&mut || {
            let made = libc::IN_CREATE | libc::IN_MOVED_TO | libc::IN_ONLYDIR;
            home_watch = watch(&inotify, home, made);
            folder_watched = home_watch.is_ok() && watch(&inotify, &folder, written).is_ok();
        })
        .map_err(std::io::Error::other)?;
        let mut home_watch = Some(home_watch?);
        if folder_watched {
            unwatch(&inotify, home_watch.take());
        }
        let (woken, wake) = std::os::unix::net::UnixStream::pair()?;
        let thread = std::thread::Builder::new()
            .name("dsa-adb-starts".into())
            .spawn(move || loop {
                let entry = |fd| libc::pollfd {
                    fd,
                    events: libc::POLLIN,
                    revents: 0,
                };
                let mut waits = [entry(woken.as_raw_fd()), entry(inotify.as_raw_fd())];
                // SAFETY: two entries of this frame's own, for descriptors this thread keeps.
                if unsafe { libc::poll(waits.as_mut_ptr(), 2, -1) } < 0 {
                    if std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
                        continue;
                    }
                    return;
                }
                if waits[0].revents != 0 {
                    return;
                }
                let names = read_names(&inotify);
                if home_watch.is_some() {
                    let mut watched = false;
                    let acted = user.as_user(&mut || {
                        watched = watch(&inotify, &folder, written).is_ok();
                    });
                    if acted.is_err() || !watched {
                        continue;
                    }
                    // The folder is there now, and a server may have written in it already.
                    unwatch(&inotify, home_watch.take());
                    bell.ring();
                } else if names.iter().any(|name| is_server_file(name)) {
                    bell.ring();
                }
            })?;
        Ok(ServerFiles {
            wake,
            thread: Some(thread),
        })
    }
}

impl Drop for ServerFiles {
    fn drop(&mut self) {
        let _ = std::io::Write::write(&mut &self.wake, &[1]);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn watch(
    inotify: &std::os::fd::OwnedFd,
    folder: &std::path::Path,
    mask: u32,
) -> std::io::Result<i32> {
    use std::os::fd::AsRawFd;
    use std::os::unix::ffi::OsStrExt;
    let path = std::ffi::CString::new(folder.as_os_str().as_bytes())?;
    // SAFETY: an inotify descriptor and a path that ends in its zero byte.
    let watch = unsafe { libc::inotify_add_watch(inotify.as_raw_fd(), path.as_ptr(), mask) };
    if watch < 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(watch)
}

fn unwatch(inotify: &std::os::fd::OwnedFd, watch: Option<i32>) {
    use std::os::fd::AsRawFd;
    if let Some(watch) = watch {
        // SAFETY: an inotify descriptor and a watch it gave.
        unsafe { libc::inotify_rm_watch(inotify.as_raw_fd(), watch) };
    }
}

/// The names in every event that waits.
fn read_names(inotify: &std::os::fd::OwnedFd) -> Vec<String> {
    use std::os::fd::AsRawFd;
    const HEADER: usize = std::mem::size_of::<libc::inotify_event>();
    let mut names = Vec::new();
    let mut buffer = [0u8; 4096];
    loop {
        // SAFETY: the buffer is this frame's own and as long as the length given.
        let read = unsafe {
            libc::read(
                inotify.as_raw_fd(),
                buffer.as_mut_ptr().cast(),
                buffer.len(),
            )
        };
        if read <= 0 {
            return names;
        }
        let mut events = &buffer[..read as usize];
        while events.len() >= HEADER {
            // The name's length is the header's last four bytes.
            let length = u32::from_ne_bytes([events[12], events[13], events[14], events[15]]);
            let end = (HEADER + length as usize).min(events.len());
            names.extend(split_nul(&events[HEADER..end]).into_iter().next());
            events = &events[end..];
        }
    }
}

/// Whether `name` is the file a server on some port writes: `adb.` and the port.
fn is_server_file(name: &str) -> bool {
    name.strip_prefix("adb.")
        .is_some_and(|port| port.parse::<u16>().is_ok())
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

    #[test]
    fn nfr3_an_adb_server_start_is_heard_from_the_file_it_writes() {
        let home = std::env::temp_dir().join(format!("dsa-adb-starts-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        let bell = Bell::new();
        let (told, tell) = std::sync::mpsc::channel();
        let listening = bell.clone();
        std::thread::spawn(move || {
            let mut seen = 0;
            while listening.wait(&mut seen) {
                let _ = told.send(());
            }
        });
        // SAFETY: geteuid cannot fail.
        let user = UserFolders::for_uid(unsafe { libc::geteuid() }).unwrap();
        let files = ServerFiles::follow(user, &home, bell.clone()).unwrap();
        // The folder adb makes the first time it runs, and then each start's own file.
        let folder = home.join(ADB_FOLDER);
        std::fs::create_dir(&folder).unwrap();
        tell.recv_timeout(Duration::from_secs(10)).unwrap();
        std::fs::write(folder.join("adbkey"), "a key").unwrap();
        assert!(
            tell.recv_timeout(Duration::from_millis(200)).is_err(),
            "a key is no server"
        );
        for _ in 0..2 {
            std::fs::write(folder.join("adb.5037"), "/usr/bin/adb").unwrap();
            tell.recv_timeout(Duration::from_secs(10)).unwrap();
        }
        drop(files);
        bell.close();
        let _ = std::fs::remove_dir_all(&home);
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
