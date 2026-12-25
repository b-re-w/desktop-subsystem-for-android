//! Folders that nobody but this user looks into, wherever they are.
//!
//! A folder on a drive's root is open to every user of a Windows computer, and one in a user's
//! profile to whoever a program let into that. Neither is asked for with a folder made here. On Windows
//! SYSTEM and the administrators get in too, who may take any file of the computer.

use std::io;
use std::path::Path;

#[cfg(windows)]
#[path = "own_folder.mingw.rs"]
mod host;
#[cfg(not(windows))]
#[path = "own_folder.posix.rs"]
mod host;

/// Makes `folder`, which is not there yet, in one that is.
pub fn make(folder: &Path) -> io::Result<()> {
    host::make(folder)
}

/// Closes a folder that is there, and all that is in it, to everybody else.
pub fn close(folder: &Path) -> io::Result<()> {
    host::close(folder)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn scratch(name: &str) -> PathBuf {
        let folder = std::env::temp_dir().join(format!("dsx-own-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(&folder).unwrap();
        folder
    }

    /// Opens `folder` to every user, as a drive's root is.
    #[cfg(windows)]
    fn open_to_all(folder: &Path) {
        let user = crate::user::current_user_sid().unwrap();
        let sddl = format!("D:P(A;OICI;FA;;;{user})(A;OICI;0x1301bf;;;AU)");
        crate::folder_access::protect_folder_as(folder, &sddl).unwrap();
    }

    #[cfg(not(windows))]
    fn open_to_all(folder: &Path) {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(folder, std::fs::Permissions::from_mode(0o777)).unwrap();
    }

    /// Whether others get to `path`, which is in a folder of this module's.
    #[cfg(windows)]
    fn is_open(path: &Path) -> bool {
        let list = crate::folder_access::access_list(path).unwrap();
        list.contains(";;;AU)") || list.contains(";;;BU)") || list.contains(";;;WD)")
    }

    #[cfg(not(windows))]
    fn is_open(path: &Path) -> bool {
        use std::os::unix::fs::PermissionsExt;
        path.is_dir() && std::fs::metadata(path).unwrap().permissions().mode() & 0o077 != 0
    }

    #[test]
    fn l_fr15_a_folder_under_one_that_every_user_may_change_is_the_users_alone() {
        let place = scratch("made");
        open_to_all(&place);
        std::fs::create_dir(place.join("any")).unwrap();
        #[cfg(windows)]
        assert!(is_open(&place.join("any")), "the test opened nothing");
        let own = place.join("own");
        make(&own).unwrap();
        std::fs::create_dir(own.join("in")).unwrap();
        std::fs::write(own.join("in/file"), "secret").unwrap();
        for path in [&own, &own.join("in/file")] {
            assert!(!is_open(path), "{}", path.display());
        }
        assert_eq!(make(&own).unwrap_err().kind(), io::ErrorKind::AlreadyExists);
        std::fs::remove_dir_all(&place).unwrap();
    }

    #[test]
    fn l_fr15_what_a_moved_folder_had_from_its_old_place_goes() {
        let place = scratch("moved");
        open_to_all(&place);
        let folder = place.join("old");
        std::fs::create_dir_all(folder.join("in")).unwrap();
        std::fs::write(folder.join("in/file"), "secret").unwrap();
        let moved = place.join("new");
        std::fs::rename(&folder, &moved).unwrap();
        close(&moved).unwrap();
        assert!(!is_open(&moved));
        #[cfg(windows)]
        for path in [moved.join("in"), moved.join("in/file")] {
            assert!(!is_open(&path), "{}", path.display());
        }
        assert_eq!(std::fs::read(moved.join("in/file")).unwrap(), b"secret");
        std::fs::remove_dir_all(&place).unwrap();
    }
}
