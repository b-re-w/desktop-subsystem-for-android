//! The root certificates an administrator added to the Linux system's certificate store, for
//! the user's guest to trust beside its own.
//!
//! Every distribution builds its trust store from the Mozilla bundle it packages and from the
//! folders an administrator puts certificates in. Those folders hold only what someone added,
//! so they are what the service reads ([`ADDED_FOLDERS`]): `update-ca-certificates` reads
//! `/usr/local/share/ca-certificates` (Debian, Ubuntu, Alpine), `update-ca-trust` reads
//! `/etc/pki/ca-trust/source/anchors` (Fedora, RHEL), `trust` reads
//! `/etc/ca-certificates/trust-source/anchors` (Arch) and `update-ca-certificates` on SUSE reads
//! `/etc/pki/trust/anchors`. A certificate there that is also in the distribution's Mozilla bundle
//! ([`BUNDLE_FOLDERS`]) is left out, so the bundle's roots are never given twice.
//!
//! The folders and the bundles are followed with inotify: a certificate added, rewritten or
//! removed wakes the watcher. A folder that does not exist yet is followed through its nearest
//! parent that does, and a file that is a link through the file it names.

use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};

use dsx_transport::{Closer, Stop};

use crate::host_certificates::{self, source, FoundCertificate, HostRootStore};

/// The folders an administrator adds root certificates to, on each family of distributions.
pub const ADDED_FOLDERS: &[&str] = &[
    "/usr/local/share/ca-certificates",
    "/etc/pki/ca-trust/source/anchors",
    "/etc/ca-certificates/trust-source/anchors",
    "/etc/pki/trust/anchors",
];

/// The distributions' own bundles, as one certificate per file.
pub const BUNDLE_FOLDERS: &[&str] = &["/usr/share/ca-certificates/mozilla"];

/// How deep a folder of added certificates is read: Debian's tools read its subfolders.
const MAX_DEPTH: usize = 4;

/// The system's added certificates, under `root` (`/` but in tests).
pub struct LinuxRootStore {
    root: PathBuf,
}

impl LinuxRootStore {
    pub fn system() -> LinuxRootStore {
        LinuxRootStore::under("/")
    }

    pub fn under(root: impl Into<PathBuf>) -> LinuxRootStore {
        LinuxRootStore { root: root.into() }
    }

    fn folder(&self, path: &str) -> PathBuf {
        self.root.join(path.trim_start_matches('/'))
    }
}

impl HostRootStore for LinuxRootStore {
    fn added_roots(&self) -> Result<Vec<FoundCertificate>, String> {
        let mut bundle = std::collections::HashSet::new();
        for folder in BUNDLE_FOLDERS {
            for (_, der) in certificates_under(&self.folder(folder), 0) {
                bundle.insert(der);
            }
        }
        let mut found = Vec::new();
        for folder in ADDED_FOLDERS {
            for (file, der) in certificates_under(&self.folder(folder), 0) {
                found.push(FoundCertificate::new(
                    der,
                    source::SYSTEM,
                    file.display().to_string(),
                ));
            }
        }
        Ok(host_certificates::added_roots(found, |certificate| {
            bundle.contains(&certificate.der)
        }))
    }

    fn follow(&self, stop: &Stop, changed: &mut dyn FnMut()) -> Result<(), String> {
        let folders: Vec<PathBuf> = ADDED_FOLDERS
            .iter()
            .chain(BUNDLE_FOLDERS)
            .map(|f| self.folder(f))
            .collect();
        // A stop writes to the one end, which wakes the wait on the other.
        let (woken, wake) = UnixStream::pair().map_err(|e| e.to_string())?;
        let _stopping = stop.close_on_stop(Closer::new(move || {
            let _ = std::io::Write::write(&mut &wake, &[1]);
        }));
        while !stop.is_stopped() {
            // The folders are watched anew before each read: one made since is among them, and
            // what comes after the read is in the new watch.
            let watch = watch_folders(&folders)?;
            changed();
            let entry = |fd| libc::pollfd {
                fd,
                events: libc::POLLIN,
                revents: 0,
            };
            let mut waits = [entry(watch.as_raw_fd()), entry(woken.as_raw_fd())];
            // SAFETY: two entries of this frame's own, for descriptors that stay open.
            while unsafe { libc::poll(waits.as_mut_ptr(), 2, -1) } < 0 {
                let error = std::io::Error::last_os_error();
                if error.kind() != std::io::ErrorKind::Interrupted {
                    return Err(format!("waiting for a change: {error}"));
                }
            }
        }
        Ok(())
    }
}

/// Each certificate in the files under `folder`, with its file, in the order of the files'
/// names. Links are followed, as the distributions' tools do; a file that cannot be read is
/// skipped.
fn certificates_under(folder: &Path, depth: usize) -> Vec<(PathBuf, Vec<u8>)> {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return Vec::new();
    };
    let mut paths: Vec<PathBuf> = entries.flatten().map(|entry| entry.path()).collect();
    paths.sort();
    let mut found = Vec::new();
    for path in paths {
        let Ok(meta) = std::fs::metadata(&path) else {
            continue;
        };
        if meta.is_dir() {
            if depth + 1 < MAX_DEPTH {
                found.extend(certificates_under(&path, depth + 1));
            }
            continue;
        }
        if !meta.is_file() || meta.len() > 4 * 1024 * 1024 {
            continue;
        }
        let Ok(bytes) = std::fs::read(&path) else {
            continue;
        };
        for der in host_certificates::certificates_in_file(&bytes) {
            found.push((path.clone(), der));
        }
    }
    found
}

/// An inotify descriptor that hears of each file in `folders`, or below them as deep as they are
/// read, that is added, rewritten, moved or removed.
fn watch_folders(folders: &[PathBuf]) -> Result<OwnedFd, String> {
    // SAFETY: a new inotify descriptor, owned below.
    let fd = unsafe { libc::inotify_init1(libc::IN_CLOEXEC | libc::IN_NONBLOCK) };
    if fd < 0 {
        return Err(format!("inotify: {}", std::io::Error::last_os_error()));
    }
    // SAFETY: the descriptor made above, which nothing else owns.
    let watch = unsafe { OwnedFd::from_raw_fd(fd) };
    for folder in folders {
        loop {
            if folder.is_dir() {
                watch_folder(&watch, folder, 0)?;
                break;
            }
            let Some(parent) = folder.ancestors().skip(1).find(|p| p.is_dir()) else {
                break;
            };
            add_watch(&watch, parent)?;
            // Made between the look and the watch, nothing would tell of it.
            let next = folder.ancestors().take_while(|p| *p != parent).last();
            if !next.is_some_and(Path::is_dir) {
                break;
            }
        }
    }
    Ok(watch)
}

/// Watches `folder`, its subfolders and the files its links name.
fn watch_folder(watch: &OwnedFd, folder: &Path, depth: usize) -> Result<(), String> {
    add_watch(watch, folder)?;
    let Ok(entries) = std::fs::read_dir(folder) else {
        return Ok(());
    };
    for path in entries.flatten().map(|entry| entry.path()) {
        if path.is_dir() {
            if depth + 1 < MAX_DEPTH {
                watch_folder(watch, &path, depth + 1)?;
            }
        } else if path.is_symlink() && path.exists() {
            add_watch(watch, &path)?;
        }
    }
    Ok(())
}

/// Watches `path`, unless it has gone: whatever holds it is watched and tells that.
fn add_watch(watch: &OwnedFd, path: &Path) -> Result<(), String> {
    use std::os::unix::ffi::OsStrExt;
    let mask = libc::IN_CREATE
        | libc::IN_DELETE
        | libc::IN_CLOSE_WRITE
        | libc::IN_MOVED_FROM
        | libc::IN_MOVED_TO
        | libc::IN_ATTRIB
        | libc::IN_DELETE_SELF
        | libc::IN_MOVE_SELF;
    let name = std::ffi::CString::new(path.as_os_str().as_bytes()).map_err(|e| e.to_string())?;
    // SAFETY: an open inotify descriptor and a NUL-terminated path.
    if unsafe { libc::inotify_add_watch(watch.as_raw_fd(), name.as_ptr(), mask) } < 0 {
        let error = std::io::Error::last_os_error();
        if !matches!(
            error.kind(),
            std::io::ErrorKind::NotFound | std::io::ErrorKind::PermissionDenied
        ) {
            return Err(format!("{} cannot be watched: {error}", path.display()));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("dsx-hal-certs-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// A small certificate the host can read: a subject and issuer of one common name.
    fn certificate(common_name: &str) -> Vec<u8> {
        fn der(tag: u8, contents: &[u8]) -> Vec<u8> {
            // DER gives a length below 128 in one byte, and a longer one after a byte that
            // says how many bytes it takes.
            let mut out = vec![tag];
            match contents.len() {
                short @ 0..=127 => out.push(short as u8),
                medium @ 128..=255 => out.extend_from_slice(&[0x81, medium as u8]),
                long => out.extend_from_slice(&[0x82, (long >> 8) as u8, long as u8]),
            }
            out.extend_from_slice(contents);
            out
        }
        let name = der(
            0x30,
            &der(
                0x31,
                &der(
                    0x30,
                    &[
                        der(0x06, &[0x55, 0x04, 0x03]),
                        der(0x0c, common_name.as_bytes()),
                    ]
                    .concat(),
                ),
            ),
        );
        let algorithm = der(
            0x30,
            &der(0x06, &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04, 0x03, 0x02]),
        );
        let tbs = der(
            0x30,
            &[
                der(0x02, &[1]),
                algorithm.clone(),
                name.clone(),
                der(
                    0x30,
                    &[der(0x17, b"250101000000Z"), der(0x17, b"300101000000Z")].concat(),
                ),
                name,
                der(0x30, &[algorithm.clone(), der(0x03, &[0, 1])].concat()),
            ]
            .concat(),
        );
        der(0x30, &[tbs, algorithm, der(0x03, &[0, 1])].concat())
    }

    #[test]
    fn nfr3_a_certificate_added_later_is_heard_of_without_reading_on_a_clock() {
        use std::sync::mpsc;
        const LONG: std::time::Duration = std::time::Duration::from_secs(30);
        let root = scratch("followed");
        let store = LinuxRootStore::under(&root);
        // Below a folder that does not exist yet, in subfolders made one by one.
        let deep = store.folder("/usr/local/share/ca-certificates/company/2026");
        let stop = Stop::new();
        let (tell, heard) = mpsc::channel();
        let follower = {
            let (root, stop) = (root.clone(), stop.clone());
            std::thread::spawn(move || {
                let store = LinuxRootStore::under(root);
                let mut look = || {
                    let _ = tell.send(store.added_roots().unwrap().len());
                };
                LinuxRootStore::follow(&store, &stop, &mut look)
            })
        };
        assert_eq!(heard.recv_timeout(LONG).unwrap(), 0);
        std::fs::create_dir_all(&deep).unwrap();
        std::fs::write(deep.join("company.crt"), certificate("Company Root")).unwrap();
        while heard
            .recv_timeout(LONG)
            .expect("the certificate went unheard")
            != 1
        {}
        std::fs::remove_file(deep.join("company.crt")).unwrap();
        while heard.recv_timeout(LONG).expect("its removal went unheard") != 0 {}
        // It ends when it is told to, with nothing changing.
        stop.stop();
        follower.join().unwrap().unwrap();
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn fr28_certificates_an_administrator_added_are_read_and_the_bundles_are_not() {
        let root = scratch("added");
        let store = LinuxRootStore::under(&root);
        let bundled = certificate("Bundled Root");
        let added = certificate("Company Root");
        let fedora = certificate("Fedora Admin Root");
        let mozilla = store.folder(BUNDLE_FOLDERS[0]);
        std::fs::create_dir_all(&mozilla).unwrap();
        std::fs::write(mozilla.join("Bundled_Root.crt"), &bundled).unwrap();
        let local = store.folder("/usr/local/share/ca-certificates/company");
        std::fs::create_dir_all(&local).unwrap();
        std::fs::write(local.join("company.crt"), &added).unwrap();
        // An administrator copied a bundled root there too; it is not given twice.
        std::fs::write(local.join("bundled-copy.crt"), &bundled).unwrap();
        let anchors = store.folder("/etc/pki/ca-trust/source/anchors");
        std::fs::create_dir_all(&anchors).unwrap();
        std::fs::write(anchors.join("fedora.der"), &fedora).unwrap();

        let found = store.added_roots().unwrap();
        let ders: Vec<&Vec<u8>> = found.iter().map(|f| &f.der).collect();
        assert_eq!(ders, vec![&added, &fedora]);
        assert!(found.iter().all(|f| f.source == source::SYSTEM));
        assert!(
            found[0].location.ends_with("company.crt"),
            "{}",
            found[0].location
        );
        let _ = std::fs::remove_dir_all(&root);
    }
}
