//! Unix sockets at paths of any length.
//!
//! The address of a Unix socket holds 107 bytes of a path on Linux and 103 on macOS, while a
//! folder of the user's, such as their home, may be as deep as its host allows. A socket in such
//! a folder is therefore named from the folder: on Linux below the folder's own descriptor in
//! `/proc/self/fd`, on macOS from the folder as the calling thread's working folder, which the
//! other threads of the program do not share. The socket is the same file either way, so one
//! program may name it by its whole path and another from its folder.

use std::ffi::OsStr;
use std::io::{self, ErrorKind};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;

/// The bytes an address has for a path, with the zero that ends it.
const ROOM: usize =
    std::mem::size_of::<libc::sockaddr_un>() - std::mem::offset_of!(libc::sockaddr_un, sun_path);

/// Listens at `path`.
pub fn bind(path: impl AsRef<Path>) -> io::Result<UnixListener> {
    named(path.as_ref(), |path| UnixListener::bind(path))
}

/// Connects to the program that listens at `path`.
pub fn connect(path: impl AsRef<Path>) -> io::Result<UnixStream> {
    named(path.as_ref(), |path| UnixStream::connect(path))
}

/// Gives `call` a path that an address holds and that is the file `path`, for as long as `call`
/// runs and on this thread alone. That is `path` itself where it is short enough.
pub fn named<T>(path: &Path, call: impl FnOnce(&Path) -> io::Result<T>) -> io::Result<T> {
    if path.as_os_str().as_bytes().len() < ROOM {
        return call(path);
    }
    let (Some(folder), Some(name)) = (path.parent(), path.file_name()) else {
        return Err(ErrorKind::InvalidInput.into());
    };
    from_folder(folder, name, call)
}

#[cfg(target_os = "linux")]
fn from_folder<T>(
    folder: &Path,
    name: &OsStr,
    call: impl FnOnce(&Path) -> io::Result<T>,
) -> io::Result<T> {
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::OpenOptionsExt;
    // Only a name for the folder: whoever may not list it can still reach a file in it.
    let folder = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_PATH | libc::O_DIRECTORY)
        .open(folder)?;
    call(&Path::new(&format!("/proc/self/fd/{}", folder.as_raw_fd())).join(name))
}

#[cfg(target_os = "macos")]
fn from_folder<T>(
    folder: &Path,
    name: &OsStr,
    call: impl FnOnce(&Path) -> io::Result<T>,
) -> io::Result<T> {
    extern "C" {
        /// Gives the calling thread a working folder of its own (macOS 10.12).
        fn pthread_chdir_np(path: *const libc::c_char) -> libc::c_int;
        /// With -1, has the calling thread use the program's working folder again.
        fn pthread_fchdir_np(folder: libc::c_int) -> libc::c_int;
    }
    /// Gives the program's working folder back to the thread, also when `call` panics.
    struct Back;
    impl Drop for Back {
        fn drop(&mut self) {
            // SAFETY: a plain value.
            unsafe { pthread_fchdir_np(-1) };
        }
    }
    let folder = std::ffi::CString::new(folder.as_os_str().as_bytes())?;
    // SAFETY: a string that ends in a zero byte.
    if unsafe { pthread_chdir_np(folder.as_ptr()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    let _back = Back;
    call(Path::new(name))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::path::PathBuf;

    /// A new folder of this test's whose own path is longer than an address holds.
    fn deep(what: &str) -> (PathBuf, PathBuf) {
        let top = std::env::temp_dir().join(format!("dsx-deep-{what}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&top);
        let folder = top.join("a".repeat(100)).join("b".repeat(100));
        std::fs::create_dir_all(&folder).unwrap();
        (top, folder)
    }

    #[test]
    fn fr49_a_socket_is_reached_in_a_folder_deeper_than_an_address_holds() {
        let (top, folder) = deep("reached");
        let place = folder.join("graphics-process.sock.listens");
        let before = std::env::current_dir().unwrap();
        let listener = bind(&place).unwrap();
        assert!(place.exists(), "the socket is not where it was asked for");
        let mut ours = connect(&place).unwrap();
        let (mut theirs, _) = listener.accept().unwrap();
        ours.write_all(b"here").unwrap();
        let mut said = [0; 4];
        theirs.read_exact(&mut said).unwrap();
        assert_eq!(&said, b"here");
        assert_eq!(std::env::current_dir().unwrap(), before);
        // What the host says of such a socket is what it says of any other.
        assert_eq!(bind(&place).unwrap_err().kind(), ErrorKind::AddrInUse);
        drop(listener);
        let gone = connect(&place).unwrap_err();
        assert_eq!(gone.kind(), ErrorKind::ConnectionRefused);
        std::fs::remove_dir_all(top).unwrap();
    }

    #[test]
    fn fr49_a_short_path_is_given_as_it_is_and_a_name_too_long_is_refused() {
        let short = Path::new("/run/dsa/a.sock");
        named(short, |path| {
            assert_eq!(path, short);
            Ok(())
        })
        .unwrap();
        let (top, folder) = deep("refused");
        let refused = bind(folder.join("c".repeat(150))).unwrap_err();
        assert_eq!(refused.kind(), ErrorKind::InvalidInput);
        std::fs::remove_dir_all(top).unwrap();
    }
}
