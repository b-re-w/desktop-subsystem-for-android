//! What a Linux desktop says of the way to a destination.
//!
//! Linux has no one service that answers for each destination, as Windows has WinHTTP. The
//! desktop keeps the user's settings, and its programs read them: GNOME and the desktops built
//! on it in `org.gnome.system.proxy` (dconf), KDE in `kioslaverc`, and a program started from a
//! shell may have them in the environment. They are read here, by the desktop
//! `XDG_CURRENT_DESKTOP` names, into [`Settings`], which answer for each destination as that
//! desktop's programs do, and read again each time the desktop says they changed: dconf's writer
//! tells the session bus of every change it makes, and the folders of `kioslaverc` tell of every
//! file written or replaced in them (inotify). Nothing is read on a timer. The environment is
//! read where the desktop says nothing.
//!
//! A script is run by the desktop's own engine, as its programs have it run: GLib's
//! (`org.gtk.GLib.PACRunner`, libproxy's engine in a process of its own, which fetches the
//! script and keeps it), or KDE's `proxyscout` where KDE 5 has one, and the desktop portal's
//! resolver where neither answers. Nothing here runs a script.
//!
//! A guest process runs in the host's container, which holds neither the user's home nor
//! dconf's database. So the program that starts the container follows the settings
//! ([`Published`]) and keeps them in a file of a folder of its own that the container is shown,
//! read only. A guest process reads that file for each request ([`PUBLISHED`] names it), as a
//! program of Windows asks WinHTTP for each. A process outside a container follows the settings
//! itself, from its first request.

use super::settings::{way_of, Answer, Settings};
use super::Way;
use std::ffi::CString;
use std::io::{Error, Result};
use std::net::{IpAddr, ToSocketAddrs};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::thread::JoinHandle;
use std::time::Duration;
use zbus::blocking::{Connection, MessageIterator};

/// The environment's name for the file a container's programs read the settings from.
pub const PUBLISHED: &str = "DSX_PROXY_SETTINGS";

/// The file's name in its folder.
const FILE: &str = "settings";

/// How long a script may take to be found, fetched and run the first time.
const PATIENCE: Duration = Duration::from_secs(30);

/// KDE's file of the settings, in each of the configuration folders.
const KIOSLAVERC: &str = "kioslaverc";

/// What dconf keeps GNOME's settings under.
const DCONF_PROXY: &str = "/system/proxy/";

/// What is on the way to `url`, the first choice first. Nothing is, when the host cannot say:
/// its own programs go there directly then.
pub fn ways(url: &str) -> Vec<Way> {
    let settings = match std::env::var_os(PUBLISHED) {
        // In the container: what the program outside keeps there, or the environment, which
        // the container has as the program outside has it, when that program keeps nothing.
        Some(file) => std::fs::read_to_string(file)
            .map(|text| Settings::from_text(&text))
            .unwrap_or_else(|_| environment().unwrap_or_default()),
        None => own().current(),
    };
    let found = match settings.answer(url, &resolve) {
        Answer::Ways(ways) => ways,
        Answer::Script(script) => run(&script, url, Desktop::now()).unwrap_or_default(),
    };
    if found.is_empty() {
        vec![Way::Direct]
    } else {
        found
    }
}

/// The settings this process follows itself, outside a container.
fn own() -> &'static Follow {
    static OWN: OnceLock<Follow> = OnceLock::new();
    OWN.get_or_init(|| Follow::new(|_| {}))
}

fn resolve(host: &str) -> Option<IpAddr> {
    (host, 0).to_socket_addrs().ok()?.next().map(|it| it.ip())
}

/// Which desktop's settings the user's are.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Desktop {
    /// GNOME, and the desktops whose settings are GNOME's (`org.gnome.system.proxy`).
    Gnome,
    Kde,
    /// One that keeps no proxy settings of its own: the environment has them.
    Other,
}

impl Desktop {
    /// The desktop that `XDG_CURRENT_DESKTOP` names (`ubuntu:GNOME`, `KDE`), the first one
    /// that is known.
    fn of(names: &str) -> Self {
        for name in names.split(':') {
            match name.trim().to_ascii_uppercase().as_str() {
                "KDE" => return Self::Kde,
                "GNOME" | "GNOME-FLASHBACK" | "GNOME-CLASSIC" | "UNITY" | "X-CINNAMON"
                | "CINNAMON" | "BUDGIE" | "PANTHEON" | "MATE" => return Self::Gnome,
                _ => {}
            }
        }
        Self::Other
    }

    fn now() -> Self {
        Self::of(&std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default())
    }
}

fn env(name: &str) -> Option<String> {
    std::env::var(name).ok()
}

fn environment() -> Option<Settings> {
    Settings::from_environment(&env)
}

/// What the settings of `desktop` say now, and the environment's where it says nothing.
fn read(desktop: Desktop) -> Settings {
    let found = match desktop {
        Desktop::Gnome => gsettings(),
        Desktop::Kde => kioslaverc(),
        Desktop::Other => None,
    };
    found.or_else(environment).unwrap_or_default()
}

/// GNOME's settings, as GLib reads them: the user's, the administrator's over them where they
/// are locked, and the defaults the schema gives.
fn gsettings() -> Option<Settings> {
    let output = Command::new("gsettings")
        .args(["list-recursively", "org.gnome.system.proxy"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()
        .filter(|output| output.status.success())?;
    Settings::from_gsettings(&String::from_utf8_lossy(&output.stdout))
}

/// The user's configuration folder.
fn config_home() -> Option<PathBuf> {
    match std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from) {
        Some(home) if home.is_absolute() => Some(home),
        _ => Some(PathBuf::from(std::env::var_os("HOME")?).join(".config")),
    }
}

/// The system's configuration folders, the most important first.
fn config_dirs() -> Vec<PathBuf> {
    let dirs: Vec<PathBuf> = (std::env::var_os("XDG_CONFIG_DIRS").unwrap_or_default())
        .to_string_lossy()
        .split(':')
        .map(PathBuf::from)
        .filter(|it| it.is_absolute())
        .collect();
    if dirs.is_empty() {
        vec![PathBuf::from("/etc/xdg")]
    } else {
        dirs
    }
}

/// The folders KDE's settings are read from, the least important first.
fn kde_folders() -> Vec<PathBuf> {
    let mut folders: Vec<PathBuf> = config_dirs().into_iter().rev().collect();
    folders.extend(config_home());
    folders
}

/// KDE's settings, as KDE reads them: the system's files, and the user's over them.
fn kioslaverc() -> Option<Settings> {
    let texts: Vec<String> = (kde_folders().iter())
        .filter_map(|folder| std::fs::read_to_string(folder.join(KIOSLAVERC)).ok())
        .collect();
    let texts: Vec<&str> = texts.iter().map(String::as_str).collect();
    Settings::from_kioslaverc(&texts, &env)
}

/// The session bus, for the engines that run a script, made the first time one is asked.
static BUS: Mutex<Option<Connection>> = Mutex::new(None);

fn bus() -> Option<Connection> {
    let mut bus = locked(&BUS);
    if bus.is_none() {
        *bus = zbus::blocking::connection::Builder::session()
            .ok()?
            .method_timeout(PATIENCE)
            .build()
            .ok();
    }
    bus.clone()
}

/// Whether the bus at the other end of `bus` is gone, as it is once its user signed out: the
/// next one asked is the bus of the session they began since.
fn gone(bus: &Connection) -> bool {
    let answered = bus.call_method(
        Some("org.freedesktop.DBus"),
        "/org/freedesktop/DBus",
        Some("org.freedesktop.DBus.Peer"),
        "Ping",
        &(),
    );
    if answered.is_err() {
        *locked(&BUS) = None;
    }
    answered.is_err()
}

/// The ways an engine said, `None` when it did not answer or said nothing this can use.
fn said(reply: zbus::Result<zbus::Message>) -> Option<Vec<Way>> {
    let found: Vec<String> = reply.ok()?.body().deserialize().ok()?;
    let ways: Vec<Way> = found.iter().filter_map(|it| way_of(it)).collect();
    (!ways.is_empty()).then_some(ways)
}

/// What the script at `script` says of `url`, the one the network names when it is empty, as
/// the desktop's engine runs it.
fn run(script: &str, url: &str, desktop: Desktop) -> Option<Vec<Way>> {
    let asked = bus()?;
    run_over(&asked, script, url, desktop).or_else(|| {
        gone(&asked)
            .then(bus)
            .flatten()
            .and_then(|again| run_over(&again, script, url, desktop))
    })
}

fn run_over(bus: &Connection, script: &str, url: &str, desktop: Desktop) -> Option<Vec<Way>> {
    // KDE 5's own engine, which runs the script its settings name.
    let kde = || {
        said(bus.call_method(
            Some("org.kde.kded5"),
            "/modules/proxyscout",
            Some("org.kde.KPAC.ProxyScout"),
            "proxiesForUrl",
            &(url,),
        ))
    };
    // GLib's, which libproxy's engine runs; an address that is no script's has it look for
    // the one the network names.
    let glib = || {
        said(bus.call_method(
            Some("org.gtk.GLib.PACRunner"),
            "/org/gtk/GLib/PACRunner",
            Some("org.gtk.GLib.PACRunner"),
            "Lookup",
            &(script, url),
        ))
    };
    // The portal's, which asks the desktop's settings itself.
    let portal = || {
        said(bus.call_method(
            Some("org.freedesktop.portal.Desktop"),
            "/org/freedesktop/portal/desktop",
            Some("org.freedesktop.portal.ProxyResolver"),
            "Lookup",
            &(url,),
        ))
    };
    match desktop {
        Desktop::Kde => kde().or_else(glib),
        Desktop::Gnome => glib(),
        // The environment names no desktop, as that of a program the host's service started for
        // the user. An engine that the session does not have says so at once.
        Desktop::Other => glib().or_else(kde),
    }
    .or_else(portal)
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|held| held.into_inner())
}

/// The settings of the user's desktop, read again each time the desktop says they changed.
pub struct Follow {
    settings: Arc<Mutex<Option<Settings>>>,
    _watch: Option<Watch>,
}

impl Follow {
    /// Reads the settings now, and again each time the desktop says they changed, and calls
    /// `changed` with them: now, and on a thread of its own each time they are other than
    /// before.
    pub fn new(changed: impl Fn(&Settings) + Send + 'static) -> Self {
        let desktop = Desktop::now();
        let settings: Arc<Mutex<Option<Settings>>> = Arc::new(Mutex::new(None));
        let changed = Mutex::new(changed);
        let again = {
            let settings = settings.clone();
            Arc::new(move || {
                // Held while reading, so that two reads never tell in the wrong order.
                let mut told = locked(&settings);
                let now = read(desktop);
                if told.as_ref() != Some(&now) {
                    (locked(&changed))(&now);
                    *told = Some(now);
                }
            })
        };
        // Before the first read, so that no change is missed.
        let watch = Watch::new(desktop, again.clone());
        again();
        Self {
            settings,
            _watch: watch,
        }
    }

    /// What the settings say now.
    pub fn current(&self) -> Settings {
        locked(&self.settings).clone().unwrap_or_default()
    }
}

/// What tells that the settings changed.
enum Watch {
    // Each is held for what it does when dropped.
    Bus(#[allow(dead_code)] BusWatch),
    Files(#[allow(dead_code)] FileWatch),
}

impl Watch {
    fn new(desktop: Desktop, again: Arc<dyn Fn() + Send + Sync>) -> Option<Self> {
        let watch = match desktop {
            Desktop::Gnome => BusWatch::new(again).map(Self::Bus),
            Desktop::Kde => FileWatch::new(&kde_folders(), again).map(Self::Files),
            // The environment does not change.
            Desktop::Other => return None,
        };
        watch
            .inspect_err(|why| eprintln!("proxy: the desktop's changes are not followed: {why}"))
            .ok()
    }
}

/// Whether dconf's word that the keys `keys` under `prefix` changed is of the proxy's keys.
/// A path that ends with `/` holds every key under it.
fn of_the_proxy(prefix: &str, keys: &[String]) -> bool {
    let touches = |path: &str| path.starts_with(DCONF_PROXY) || DCONF_PROXY.starts_with(path);
    if keys.is_empty() {
        return touches(prefix);
    }
    keys.iter().any(|key| touches(&format!("{prefix}{key}")))
}

/// Hears dconf's writer tell the session bus of each change, on a thread that waits for nothing
/// else.
///
/// Dropping it closes its connection: zbus shuts the socket down both ways, so the read that
/// zbus's reader waits in ends at once, and the reader gives every stream of the connection that
/// error and then ends them. The thread ends on that error, and the drop waits for it.
struct BusWatch {
    bus: Connection,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl BusWatch {
    fn new(again: Arc<dyn Fn() + Send + Sync>) -> Result<Self> {
        let bus = Connection::session().map_err(Error::other)?;
        let rule = zbus::MatchRule::builder()
            .msg_type(zbus::message::Type::Signal)
            .interface("ca.desrt.dconf.Writer")
            .and_then(|rule| rule.member("Notify"))
            .map_err(Error::other)?
            .build();
        let changes = MessageIterator::for_match_rule(rule, &bus, None).map_err(Error::other)?;
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = stop.clone();
        let thread = std::thread::Builder::new()
            .name("proxy settings".into())
            .stack_size(256 << 10)
            .spawn(move || {
                // It ends with the connection, which the drop closes.
                for message in changes {
                    let Ok(message) = message else {
                        return;
                    };
                    if stopped.load(Ordering::Acquire) {
                        return;
                    }
                    let Ok((prefix, keys, _)) =
                        (message.body()).deserialize::<(String, Vec<String>, String)>()
                    else {
                        continue;
                    };
                    if of_the_proxy(&prefix, &keys) {
                        again();
                    }
                }
            })?;
        Ok(Self {
            bus,
            stop,
            thread: Some(thread),
        })
    }
}

impl Drop for BusWatch {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        let _ = self.bus.clone().close();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Hears each file written, replaced or removed in KDE's configuration folders, on a thread
/// that waits for nothing else.
struct FileWatch {
    stop: OwnedFd,
    thread: Option<JoinHandle<()>>,
}

impl FileWatch {
    fn new(folders: &[PathBuf], again: Arc<dyn Fn() + Send + Sync>) -> Result<Self> {
        // SAFETY: plain flags; the result is checked.
        let inotify = unsafe { libc::inotify_init1(libc::IN_CLOEXEC) };
        if inotify < 0 {
            return Err(Error::last_os_error());
        }
        // SAFETY: made just now, and this function's own.
        let inotify = unsafe { OwnedFd::from_raw_fd(inotify) };
        // A file written in place, or one put in its place (KDE writes a new file and renames
        // it over the old one).
        let mask = libc::IN_CLOSE_WRITE | libc::IN_MOVED_TO | libc::IN_MOVED_FROM | libc::IN_DELETE;
        let mut watched = false;
        for folder in folders {
            let Ok(path) = CString::new(folder.as_os_str().as_bytes()) else {
                continue;
            };
            // SAFETY: an inotify descriptor and a path that ends in its zero byte.
            watched |=
                unsafe { libc::inotify_add_watch(inotify.as_raw_fd(), path.as_ptr(), mask) } >= 0;
        }
        if !watched {
            return Err(Error::other("no configuration folder can be watched"));
        }
        // SAFETY: plain flags; the result is checked.
        let stop = unsafe { libc::eventfd(0, libc::EFD_CLOEXEC) };
        if stop < 0 {
            return Err(Error::last_os_error());
        }
        // SAFETY: made just now, and this function's own.
        let stop = unsafe { OwnedFd::from_raw_fd(stop) };
        let stopping = stop.as_raw_fd();
        let thread = std::thread::Builder::new()
            .name("proxy settings".into())
            .stack_size(64 << 10)
            .spawn(move || {
                let mut buffer = [0u64; 512];
                loop {
                    let mut waits = [
                        libc::pollfd {
                            fd: inotify.as_raw_fd(),
                            events: libc::POLLIN,
                            revents: 0,
                        },
                        libc::pollfd {
                            fd: stopping,
                            events: libc::POLLIN,
                            revents: 0,
                        },
                    ];
                    // SAFETY: two entries of this frame's own; it waits until one is ready.
                    let ready = unsafe { libc::poll(waits.as_mut_ptr(), 2, -1) };
                    if ready < 0 {
                        if Error::last_os_error().raw_os_error() == Some(libc::EINTR) {
                            continue;
                        }
                        return;
                    }
                    if waits[1].revents != 0 {
                        return;
                    }
                    let bytes = std::mem::size_of_val(&buffer);
                    // SAFETY: the buffer is this frame's own and as long as `bytes`.
                    let read = unsafe {
                        libc::read(inotify.as_raw_fd(), buffer.as_mut_ptr().cast(), bytes)
                    };
                    if read <= 0 {
                        return;
                    }
                    // SAFETY: the bytes the call wrote, as bytes.
                    let events = unsafe {
                        std::slice::from_raw_parts(buffer.as_ptr().cast::<u8>(), read as usize)
                    };
                    if names(events).any(|name| name == KIOSLAVERC.as_bytes()) {
                        again();
                    }
                }
            })?;
        Ok(Self {
            stop,
            thread: Some(thread),
        })
    }
}

impl Drop for FileWatch {
    fn drop(&mut self) {
        let one = 1u64;
        // SAFETY: the thread's eventfd, which is open until it ends; eight bytes of this frame's.
        unsafe {
            libc::write(
                self.stop.as_raw_fd(),
                std::ptr::from_ref(&one).cast(),
                std::mem::size_of_val(&one),
            )
        };
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// The name of each event in a buffer of inotify's.
fn names(buffer: &[u8]) -> impl Iterator<Item = &[u8]> + '_ {
    const HEADER: usize = std::mem::size_of::<libc::inotify_event>();
    let mut at = 0;
    std::iter::from_fn(move || {
        let header = buffer.get(at..at + HEADER)?;
        // wd, mask, cookie, then the name's length, each four bytes.
        let length = u32::from_ne_bytes(header[12..16].try_into().ok()?) as usize;
        let name = buffer.get(at + HEADER..at + HEADER + length)?;
        at += HEADER + length;
        let end = name.iter().position(|&b| b == 0).unwrap_or(name.len());
        Some(&name[..end])
    })
}

/// The settings of the user's desktop, kept in a file for the programs of a container, which
/// cannot read them where the desktop keeps them.
pub struct Published {
    folder: PathBuf,
    /// Whether the folder stays when this goes, as a container that runs on is shown it.
    stays: bool,
    follow: Option<Follow>,
}

impl Published {
    /// Keeps the settings in a file of a new folder under `under`, which only this user may
    /// open, from now until it is dropped: written anew, and put in the old one's place, each
    /// time they change. A container that is shown the folder, read only, and is told the
    /// file's path in [`PUBLISHED`], has its programs follow them.
    pub fn start(under: &Path) -> Result<Self> {
        static MADE: AtomicU32 = AtomicU32::new(0);
        let folder = under.join(format!(
            "dsx-proxy-{}-{}",
            std::process::id(),
            MADE.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::DirBuilder::new().mode(0o700).create(&folder)?;
        Ok(Self::keep_in(folder, false))
    }

    /// Keeps the settings for the container `name`, which another program starts: the host's
    /// service, for the user whose session this program is in. They are in the folder that
    /// [`Published::folder_for`] says, which stays under `under` once this is dropped, as the
    /// container may be shown it already. The file in it goes.
    pub fn start_for(under: &Path, name: &str) -> Result<Self> {
        let folder = Self::folder_for(under, name);
        match std::fs::DirBuilder::new().mode(0o700).create(&folder) {
            Err(why) if why.kind() != std::io::ErrorKind::AlreadyExists => Err(why),
            _ => Ok(Self::keep_in(folder, true)),
        }
    }

    /// The folder under `under` that the settings for the container `name` are kept in.
    pub fn folder_for(under: &Path, name: &str) -> PathBuf {
        under.join(format!("dsx-proxy-{name}"))
    }

    /// The file of `folder` that the settings are in.
    pub fn file_in(folder: &Path) -> PathBuf {
        folder.join(FILE)
    }

    fn keep_in(folder: PathBuf, stays: bool) -> Self {
        let follow = Follow::new({
            let folder = folder.clone();
            move |settings| {
                if let Err(why) = keep(&folder, settings) {
                    eprintln!("proxy: the settings cannot be kept for the container: {why}");
                }
            }
        });
        Self {
            folder,
            stays,
            follow: Some(follow),
        }
    }

    /// The folder the container is shown.
    pub fn folder(&self) -> &Path {
        &self.folder
    }

    /// The file the settings are in, which [`PUBLISHED`] names.
    pub fn file(&self) -> PathBuf {
        Self::file_in(&self.folder)
    }
}

/// Writes `settings` to a new file of `folder`, and puts it in the old one's place, so that a
/// reader sees the old settings or the new, whole.
fn keep(folder: &Path, settings: &Settings) -> Result<()> {
    let new = folder.join(".settings");
    std::fs::write(&new, settings.to_text())?;
    std::fs::rename(new, folder.join(FILE))
}

impl Drop for Published {
    fn drop(&mut self) {
        // Nothing is written after this.
        drop(self.follow.take());
        let _ = if self.stays {
            std::fs::remove_file(self.file())
        } else {
            std::fs::remove_dir_all(&self.folder)
        };
    }
}

/// Whether a user's settings send connections through a proxy.
pub struct Proxied {
    follow: Follow,
    /// The network and the settings that the last look was for, and what it found. Looking for
    /// a script that the network names takes a while, so it is done once for each: a look is
    /// made again when the connection is asked with another network (it asks when the host's
    /// network changes) or the settings are other than before (their change is told by
    /// `changed`), never because time has passed.
    looked: Mutex<Option<(Vec<IpAddr>, Settings, bool)>>,
}

impl Proxied {
    /// Follows the settings of the desktop this process runs in, which are its user's: Linux
    /// keeps them for each user's session, so `_user` is that user. Calls `changed` on a thread
    /// of its own when they change.
    pub fn new(_user: &str, changed: impl Fn() + Send + 'static) -> Self {
        Self {
            follow: Follow::new(move |_| changed()),
            looked: Mutex::new(None),
        }
    }

    /// Whether connections go through a proxy on the network the host has `addresses` on.
    pub fn now(&self, addresses: &[IpAddr]) -> bool {
        let settings = self.follow.current();
        if let Some(proxies) = settings.proxies() {
            return proxies;
        }
        let mut looked = locked(&self.looked);
        if let Some((network, was, found)) = looked.as_ref() {
            if network == addresses && *was == settings {
                return *found;
            }
        }
        // The network names a script by giving the name `wpad` an address, which is where
        // libproxy's engine looks for it.
        let found = resolve("wpad").is_some();
        *looked = Some((addresses.to_vec(), settings, found));
        found
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fr28_the_desktop_is_the_one_its_session_names() {
        assert_eq!(Desktop::of("ubuntu:GNOME"), Desktop::Gnome);
        assert_eq!(Desktop::of("X-Cinnamon"), Desktop::Gnome);
        assert_eq!(Desktop::of("KDE"), Desktop::Kde);
        assert_eq!(Desktop::of("XFCE"), Desktop::Other);
        assert_eq!(Desktop::of(""), Desktop::Other);
    }

    #[test]
    fn fr28_only_a_change_of_the_proxys_keys_is_read_again() {
        let keys = |it: &[&str]| it.iter().map(|it| it.to_string()).collect::<Vec<_>>();
        assert!(of_the_proxy("/system/proxy/mode", &[]));
        assert!(of_the_proxy(
            "/system/proxy/",
            &keys(&["http/host", "mode"])
        ));
        assert!(of_the_proxy("/system/", &keys(&["proxy/mode"])));
        // A reset of everything under a folder above.
        assert!(of_the_proxy("/", &[]));
        assert!(!of_the_proxy(
            "/org/gnome/desktop/interface/",
            &keys(&["font-name"])
        ));
    }

    #[test]
    fn fr28_each_file_written_in_a_folder_is_named() {
        let mut buffer = Vec::new();
        for name in [&b"kioslaverc\0\0"[..], &b""[..], &b"kdeglobals\0\0"[..]] {
            buffer.extend_from_slice(&1i32.to_ne_bytes());
            buffer.extend_from_slice(&libc::IN_MOVED_TO.to_ne_bytes());
            buffer.extend_from_slice(&0u32.to_ne_bytes());
            buffer.extend_from_slice(&(name.len() as u32).to_ne_bytes());
            buffer.extend_from_slice(name);
        }
        assert_eq!(
            names(&buffer).collect::<Vec<_>>(),
            [&b"kioslaverc"[..], &b""[..], &b"kdeglobals"[..]]
        );
    }

    #[test]
    fn fr28_what_is_kept_for_a_services_container_leaves_its_folder() {
        let under = std::env::temp_dir().join(format!("dsx-proxy-for-{}", std::process::id()));
        std::fs::create_dir_all(&under).unwrap();
        let folder = Published::folder_for(&under, "test");
        // Twice, as the user's program may start again while the container runs on.
        for _ in 0..2 {
            let kept = Published::start_for(&under, "test").unwrap();
            assert_eq!(kept.folder(), folder);
            assert!(Published::file_in(&folder).is_file());
            drop(kept);
            assert!(folder.is_dir());
            assert!(!Published::file_in(&folder).exists());
        }
        std::fs::remove_dir_all(&under).unwrap();
    }

    #[test]
    fn fr28_a_containers_settings_are_what_the_program_outside_keeps() {
        let folder = std::env::temp_dir().join(format!("dsx-proxy-test-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let settings = Settings::from_environment(&|name| {
            (name == "http_proxy").then(|| "proxy.example:3128".to_owned())
        })
        .unwrap();
        keep(&folder, &settings).unwrap();
        let text = std::fs::read_to_string(folder.join(FILE)).unwrap();
        assert_eq!(Settings::from_text(&text), settings);
        std::fs::remove_dir_all(&folder).unwrap();
    }
}
