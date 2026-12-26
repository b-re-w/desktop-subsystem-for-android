//! The host's shared folders in Android's shared storage.
//!
//! The host says which folders it shares (`FileSharing`); the daemon writes that to the
//! property [`PROPERTY`] ([`property_value`]), and init runs `dsa-channeld --share-mount` as
//! root, which mounts each folder with the kernel's file system for the host's folders at
//! `/data/media/0/<location>/<folder>` (the location is [`LOCATION`]) and takes away the ones no
//! longer shared ([`plan`]).
//! Android's shared storage (`/storage/emulated/0`) is served from `/data/media/0` by the
//! media provider, so a mounted folder shows there for every app, under the storage
//! permissions Android gives each app. Mounts made under `/data/media` reach the media
//! provider's view of it because the mount is shared with its namespace.
//!
//! The kernel is a program of the host: each folder is one of its own folders of the host,
//! mounted with its file system for them (`hosted`) by the name [`kernel_folder`] gives. The
//! folder names and the location come from the host, and are checked here as well: each is one
//! plain name, so a mount never lands outside the storage.

use dsa_protocol::control::FileSharing;

/// The name the kernel gives the host's shared folder `folder`, as the host names it.
pub fn kernel_folder(folder: &str) -> String {
    format!("share-{folder}")
}

/// The mount options of one of the kernel's own folders: its files are `media_rw`'s, as the
/// rest of the storage is.
pub fn kernel_folder_options() -> String {
    format!("uid={MEDIA_RW},gid={MEDIA_RW}")
}

/// The property that carries what the host shares: [`property_value`].
pub const PROPERTY: &str = "vendor.dsa.shares";

/// The storage the folders are mounted in.
pub const STORAGE: &str = "/data/media/0";

/// The owner and group of the mount points: Android's `media_rw`, which owns the storage.
pub const MEDIA_RW: u32 = 1023;

/// The folder the host's folders go under when the host names none: `Host`, on every host.
pub const LOCATION: &str = "Host";

/// Where earlier versions put the host's folders, one folder per kind of host. Each is
/// emptied of the mount points left in it and taken away once empty ([`leftovers`]).
pub const OLD_LOCATIONS: [&str; 3] = ["Windows", "Linux", "Mac"];

/// The names a host's shared folder has, which are the only mount points [`leftovers`] takes.
const FOLDER_NAMES: [&str; 6] = [
    "Documents",
    "Downloads",
    "Pictures",
    "Music",
    "Videos",
    "Desktop",
];

/// What the host shares, as the property carries it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Wanted {
    pub location: String,
    pub folders: Vec<String>,
}

/// Whether `name` is one plain name, which a mount point may be.
pub fn plain_name(name: &str) -> bool {
    !name.is_empty()
        && name != "."
        && name != ".."
        && name.len() <= 64
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == ' ' || c == '-' || c == '_')
}

/// The property's value for `sharing`: `off`, or `<location> <folder>,<folder>...`.
/// Names that are not plain are left out.
pub fn property_value(sharing: &FileSharing) -> String {
    let folders: Vec<&str> = sharing
        .folders
        .iter()
        .map(String::as_str)
        .filter(|name| plain_name(name) && !name.contains(' '))
        .collect();
    if !sharing.on
        || folders.is_empty()
        || !plain_name(&sharing.location)
        || sharing.location.contains(' ')
    {
        return "off".into();
    }
    format!("{} {}", sharing.location, folders.join(","))
}

/// What a property value asks for; `None` for `off` or a value that is not well formed.
pub fn parse(value: &str) -> Option<Wanted> {
    let mut parts = value.split_whitespace();
    let location = parts.next()?.to_string();
    let folders: Vec<String> = parts
        .next()?
        .split(',')
        .filter(|name| plain_name(name))
        .map(str::to_string)
        .collect();
    (plain_name(&location) && !folders.is_empty() && parts.next().is_none())
        .then_some(Wanted { location, folders })
}

/// The mount points of the host's folders under `storage` in `mounts` (as `/proc/mounts` lists
/// them).
pub fn mounted(mounts: &str, storage: &str) -> Vec<String> {
    let prefix = format!("{}/", storage.trim_end_matches('/'));
    mounts
        .lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            let (_source, target, kind) = (fields.next()?, fields.next()?, fields.next()?);
            // /proc/mounts writes a space in a path as \040.
            let target = target.replace("\\040", " ");
            (kind == "hosted" && target.starts_with(&prefix)).then_some(target)
        })
        .collect()
}

/// What to do: the mount points to take away, and the folders to mount, with where.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Plan {
    pub unmount: Vec<String>,
    pub mount: Vec<(String, String)>,
}

/// Whether what `looked` says of a mount point is that the folder mounted there is gone on the
/// host. A folder the host stopped sharing and shares again is another one to the kernel, and the
/// two changes may come so close together that only the last is seen here: the mount of the
/// first is still there, and answers nothing any more.
#[cfg(any(target_os = "linux", target_os = "android"))]
pub fn is_gone<T>(looked: &std::io::Result<T>) -> bool {
    looked.as_ref().is_err_and(|why| {
        matches!(
            why.raw_os_error(),
            Some(libc::ESTALE | libc::EIO | libc::ENOTCONN)
        )
    })
}

/// What brings `mounted` (the mount points under `storage`) to `wanted`. Those of `gone` answer
/// nothing any more ([`is_gone`]), and are mounted again where they are wanted.
pub fn plan(wanted: Option<&Wanted>, mounted: &[String], gone: &[String], storage: &str) -> Plan {
    let target = |location: &str, folder: &str| {
        format!("{}/{location}/{folder}", storage.trim_end_matches('/'))
    };
    let targets: Vec<(String, String)> = wanted
        .map(|wanted| {
            wanted
                .folders
                .iter()
                .map(|folder| (folder.clone(), target(&wanted.location, folder)))
                .collect()
        })
        .unwrap_or_default();
    Plan {
        unmount: mounted
            .iter()
            .filter(|path| {
                gone.contains(path) || !targets.iter().any(|(_, target)| target == *path)
            })
            .cloned()
            .collect(),
        mount: targets
            .into_iter()
            .filter(|(_, target)| !mounted.contains(target) || gone.contains(target))
            .collect(),
    }
}

/// The folders an earlier location left behind under `storage`, in the order they are taken
/// away: each old mount point, then the old location itself. `location` is the one in use,
/// which is never among them. Only empty folders are taken away, so a folder the user made
/// there, or put files in, stays.
pub fn leftovers(storage: &str, location: &str) -> Vec<String> {
    let storage = storage.trim_end_matches('/');
    OLD_LOCATIONS
        .iter()
        .filter(|old| **old != location)
        .flat_map(|old| {
            FOLDER_NAMES
                .iter()
                .map(move |folder| format!("{storage}/{old}/{folder}"))
                .chain(std::iter::once(format!("{storage}/{old}")))
        })
        .collect()
}

/// Runs the mounts: `dsa-channeld --share-mount`, as init starts it. Returns the exit status.
#[cfg(any(target_os = "linux", target_os = "android"))]
pub fn run(read_property: &dyn Fn(&str) -> String, say: &dyn Fn(&str)) -> i32 {
    // A value that changes while the mounts are made is acted on before this ends.
    let mut seen = None;
    loop {
        let value = read_property(PROPERTY);
        if seen.as_deref() == Some(value.as_str()) {
            return 0;
        }
        apply(parse(&value).as_ref(), say);
        seen = Some(value);
    }
}

/// Takes every mount away: `dsa-channeld --share-unmount`, as init starts it while Android shuts
/// down. The mounts are inside /data, which init cannot unmount with them there, and init itself
/// unmounts only what is on a disk. The folders stay for the next start. Returns the exit status.
#[cfg(any(target_os = "linux", target_os = "android"))]
pub fn run_unmount(say: &dyn Fn(&str)) -> i32 {
    let mounts = std::fs::read_to_string("/proc/self/mounts").unwrap_or_default();
    let mut status = 0;
    for target in mounted(&mounts, STORAGE) {
        if let Err(error) = sys::unmount(&target) {
            say(&format!("could not take away {target}: {error}"));
            status = 1;
        }
    }
    status
}

#[cfg(any(target_os = "linux", target_os = "android"))]
fn apply(wanted: Option<&Wanted>, say: &dyn Fn(&str)) {
    let mounts = std::fs::read_to_string("/proc/self/mounts").unwrap_or_default();
    let now = mounted(&mounts, STORAGE);
    let gone: Vec<String> = (now.iter())
        .filter(|target| is_gone(&std::fs::metadata(target)))
        .cloned()
        .collect();
    let plan = plan(wanted, &now, &gone, STORAGE);
    for target in &plan.unmount {
        match sys::unmount(target) {
            Ok(()) => {
                let _ = std::fs::remove_dir(target);
                say(&format!("took away the host's folder at {target}"));
            }
            Err(error) => say(&format!("could not take away {target}: {error}")),
        }
    }
    if wanted.is_none() {
        // Nothing is shared: the location folder goes too when it is empty.
        for target in &plan.unmount {
            if let Some(parent) = std::path::Path::new(target).parent() {
                let _ = std::fs::remove_dir(parent);
            }
        }
    }
    // The folders an earlier version mounted under another name. Their mounts went with the
    // plan above, or with the last shutdown; the empty folders go now.
    let location = wanted.map_or(LOCATION, |wanted| wanted.location.as_str());
    for old in leftovers(STORAGE, location) {
        let path = std::path::Path::new(&old);
        if path.is_dir() && std::fs::remove_dir(path).is_ok() {
            say(&format!("took away the old folder {old}"));
        }
    }
    for (folder, target) in &plan.mount {
        match sys::mount_kernel_folder(folder, target) {
            Ok(()) => say(&format!("mounted the host's {folder} at {target}")),
            Err(error) => say(&format!("could not mount the host's {folder}: {error}")),
        }
    }
}

#[cfg(any(target_os = "linux", target_os = "android"))]
mod sys {
    use std::ffi::CString;
    use std::io;
    use std::os::unix::fs::{chown, DirBuilderExt};

    pub fn unmount(target: &str) -> io::Result<()> {
        let path = CString::new(target).map_err(|_| io::ErrorKind::InvalidInput)?;
        // SAFETY: a NUL-terminated path.
        if unsafe { libc::umount2(path.as_ptr(), libc::MNT_DETACH) } != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    fn make_dir(path: &std::path::Path) -> io::Result<()> {
        if !path.is_dir() {
            std::fs::DirBuilder::new().mode(0o770).create(path)?;
        }
        chown(path, Some(super::MEDIA_RW), Some(super::MEDIA_RW))
    }

    /// Mounts the kernel's own folder of the host's `folder` at `target`. The kernel uses the
    /// host's file with the host's own calls, so there is nothing to connect to and nothing to
    /// prove: only the kernel's own folders can be mounted so.
    pub fn mount_kernel_folder(folder: &str, target: &str) -> io::Result<()> {
        let target_path = std::path::Path::new(target);
        if let Some(location) = target_path.parent() {
            make_dir(location)?;
        }
        make_dir(target_path)?;
        let source =
            CString::new(super::kernel_folder(folder)).map_err(|_| io::ErrorKind::InvalidInput)?;
        let target_c = CString::new(target).map_err(|_| io::ErrorKind::InvalidInput)?;
        let kind = CString::new("hosted").expect("no NUL");
        let options = CString::new(super::kernel_folder_options()).expect("no NUL");
        // SAFETY: NUL-terminated strings.
        let mounted = unsafe {
            libc::mount(
                source.as_ptr(),
                target_c.as_ptr(),
                kind.as_ptr(),
                libc::MS_NOSUID | libc::MS_NODEV | libc::MS_NOEXEC,
                options.as_ptr().cast(),
            )
        };
        if mounted != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sharing(on: bool, folders: &[&str]) -> FileSharing {
        FileSharing {
            on,
            port: 0,
            location: "Host".into(),
            folders: folders.iter().map(|f| f.to_string()).collect(),
        }
    }

    #[test]
    fn fr29_the_host_sharing_becomes_a_property_and_back() {
        let value = property_value(&sharing(true, &["Documents", "Pictures"]));
        assert_eq!(value, "Host Documents,Pictures");
        assert_eq!(
            parse(&value),
            Some(Wanted {
                location: "Host".into(),
                folders: vec!["Documents".into(), "Pictures".into()],
            })
        );
        assert_eq!(property_value(&sharing(false, &["Documents"])), "off");
        assert_eq!(property_value(&sharing(true, &[])), "off");
        assert_eq!(parse("off"), None);
    }

    #[test]
    fn fr29_a_folder_name_that_leaves_the_storage_is_never_mounted() {
        assert_eq!(
            property_value(&sharing(true, &["..", "a/b", "Pictures"])),
            "Host Pictures"
        );
        let mut outside = sharing(true, &["Pictures"]);
        outside.location = "../../system".into();
        assert_eq!(property_value(&outside), "off");
        assert_eq!(parse(".. Pictures"), None);
        assert_eq!(
            parse("Host ..,Pictures").map(|w| w.folders),
            Some(vec!["Pictures".to_string()])
        );
    }

    #[test]
    fn fr29_turning_sharing_off_takes_every_mount_away() {
        let mounts = "share-Documents /data/media/0/Host/Documents hosted rw 0 0\n\
                      share-Pictures /data/media/0/Host/Pictures hosted rw 0 0\n\
                      /dev/block/dm-5 /data ext4 rw 0 0\n";
        let now = mounted(mounts, STORAGE);
        assert_eq!(now.len(), 2);
        let off = plan(None, &now, &[], STORAGE);
        assert_eq!(off.unmount, now);
        assert!(off.mount.is_empty());

        let wanted = parse("Host Pictures,Music").unwrap();
        let changed = plan(Some(&wanted), &now, &[], STORAGE);
        assert_eq!(
            changed.unmount,
            vec!["/data/media/0/Host/Documents".to_string()]
        );
        assert_eq!(
            changed.mount,
            vec![("Music".to_string(), "/data/media/0/Host/Music".to_string())]
        );
    }

    #[test]
    fn fr29_the_kernels_own_folders_are_mounted_by_their_names() {
        let wanted = parse(&property_value(&sharing(true, &["Pictures"]))).unwrap();
        assert_eq!(kernel_folder("Pictures"), "share-Pictures");
        assert_eq!(kernel_folder_options(), "uid=1023,gid=1023");
        let mounts = "share-Pictures /data/media/0/Host/Pictures hosted rw 0 0\n\
                      user /data/media/0/other hosted rw 0 0\n";
        let now = mounted(mounts, STORAGE);
        assert_eq!(now.len(), 2);
        assert_eq!(
            plan(Some(&wanted), &now, &[], STORAGE).unmount,
            ["/data/media/0/other"]
        );
        assert_eq!(plan(None, &now, &[], STORAGE).unmount, now);
    }

    #[test]
    fn fr29_the_old_windows_folder_is_moved_to_host() {
        // A guest that mounted the host's folders under Windows/ before: those mounts are taken
        // away, the new ones go under Host/, and the empty old folders go too.
        let mounts = "share-Documents /data/media/0/Windows/Documents hosted rw 0 0\n";
        let now = mounted(mounts, STORAGE);
        let wanted = parse("Host Documents").unwrap();
        let moved = plan(Some(&wanted), &now, &[], STORAGE);
        assert_eq!(
            moved.unmount,
            vec!["/data/media/0/Windows/Documents".to_string()]
        );
        assert_eq!(
            moved.mount,
            vec![(
                "Documents".to_string(),
                "/data/media/0/Host/Documents".to_string()
            )]
        );
        let old = leftovers(STORAGE, LOCATION);
        assert!(old.contains(&"/data/media/0/Windows/Documents".to_string()));
        assert!(old.contains(&"/data/media/0/Linux".to_string()));
        let windows = old
            .iter()
            .position(|p| p == "/data/media/0/Windows")
            .unwrap();
        let documents = old
            .iter()
            .position(|p| p == "/data/media/0/Windows/Documents")
            .unwrap();
        assert!(documents < windows, "a folder goes before the one it is in");
        assert!(old.iter().all(|p| !p.starts_with("/data/media/0/Host")));
    }

    /// Off and on again, seen here as one change: the folder is still mounted, and the kernel
    /// answers nothing for the one that went.
    #[test]
    fn fr29_a_folder_shared_again_is_mounted_again_where_its_mount_is_gone() {
        let wanted = parse("Host Documents,Pictures").unwrap();
        let documents = "/data/media/0/Host/Documents".to_string();
        let now = [documents.clone(), "/data/media/0/Host/Pictures".to_string()];
        let again = plan(
            Some(&wanted),
            &now,
            std::slice::from_ref(&documents),
            STORAGE,
        );
        assert_eq!(again.unmount, std::slice::from_ref(&documents));
        assert_eq!(again.mount, [("Documents".to_string(), documents.clone())]);
        // Taken away for good, it is only unmounted.
        let off = plan(None, &now, std::slice::from_ref(&documents), STORAGE);
        assert_eq!(off.unmount, now);
        assert!(off.mount.is_empty());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn fr29_only_a_mount_that_answers_nothing_is_gone() {
        use std::io::Error;
        for number in [libc::ESTALE, libc::EIO, libc::ENOTCONN] {
            assert!(is_gone::<()>(&Err(Error::from_raw_os_error(number))));
        }
        assert!(!is_gone(&Ok(())));
        assert!(!is_gone::<()>(&Err(Error::from_raw_os_error(libc::EACCES))));
    }
}
