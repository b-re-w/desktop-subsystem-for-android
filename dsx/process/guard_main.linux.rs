//! What `dsx-process-guard` does.

use std::ffi::OsString;
use std::fs::{File, OpenOptions};
use std::io::{Error, Result, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::process::ExitCode;

use crate::guard;

pub fn main() -> ExitCode {
    let mut arguments = std::env::args_os().skip(1);
    let (Some(group), None) = (arguments.next(), arguments.next()) else {
        eprintln!("usage: dsx-process-guard <control group>");
        return ExitCode::from(2);
    };
    match keep(group) {
        Ok(()) => ExitCode::SUCCESS,
        Err(why) => {
            println!("{why}");
            ExitCode::FAILURE
        }
    }
}

/// Attaches the guard and keeps it until this program's input ends.
fn keep(group: OsString) -> Result<()> {
    let group = own_group(group)?;
    let (news, mut table) = guard::attach(&group)?.apart();
    keep_only_bpf()?;
    let mut output = std::io::stdout();
    output.write_all(b"\n")?;
    output.flush()?;
    let wait = |fd| libc::pollfd {
        fd,
        events: libc::POLLIN,
        revents: 0,
    };
    let mut waits = [wait(0), wait(news.as_raw_fd())];
    loop {
        // SAFETY: a list of this length, which outlives the call.
        if unsafe { libc::poll(waits.as_mut_ptr(), waits.len() as libc::nfds_t, -1) } < 0 {
            let why = Error::last_os_error();
            if why.raw_os_error() == Some(libc::EINTR) {
                continue;
            }
            return Err(why);
        }
        // Nothing is ever said on the input: it ends.
        if waits[0].revents != 0 {
            return Ok(());
        }
        if waits[1].revents != 0 && !table.read(news.as_raw_fd()) {
            // Said already. The guard stays as it is, and only the input is waited for.
            waits[1].fd = -1;
        }
    }
}

/// The folder at `path`, if it is a control group that belongs to the user who runs this.
fn own_group(path: OsString) -> Result<File> {
    let refused = |why: &str| Error::other(format!("{} {why}", path.to_string_lossy()));
    let folder = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY)
        .open(&path)
        .map_err(|why| refused(&format!("cannot be opened: {why}")))?;
    // SAFETY: a zeroed value is valid, and the call fills it.
    let mut about: libc::statfs = unsafe { std::mem::zeroed() };
    // SAFETY: an open descriptor and a value of this frame's.
    if unsafe { libc::fstatfs(folder.as_raw_fd(), &mut about) } != 0 {
        return Err(Error::last_os_error());
    }
    const CONTROL_GROUPS: u32 = 0x6367_7270;
    if about.f_type as u32 != CONTROL_GROUPS {
        return Err(refused("is no control group"));
    }
    // SAFETY: a plain call.
    if folder.metadata()?.uid() != unsafe { libc::getuid() } {
        return Err(refused("is another user's control group"));
    }
    Ok(folder)
}

/// Gives up every privilege but the one over BPF, which older kernels ask for at each change of
/// the guard's table.
fn keep_only_bpf() -> Result<()> {
    #[repr(C)]
    struct Header {
        version: u32,
        pid: i32,
    }
    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct Set {
        effective: u32,
        permitted: u32,
        inheritable: u32,
    }
    // The third version of the capabilities' layout, of two words of 32 bits.
    let header = Header {
        version: 0x2008_0522,
        pid: 0,
    };
    const BPF: usize = 39;
    let mut sets = [Set::default(); 2];
    sets[BPF / 32].permitted = 1 << (BPF % 32);
    sets[BPF / 32].effective = 1 << (BPF % 32);
    // SAFETY: the header and two sets, as the third version's layout has them, which are read.
    let set =
        unsafe { libc::syscall(libc::SYS_capset, std::ptr::from_ref(&header), sets.as_ptr()) };
    if set != 0 {
        return Err(Error::last_os_error());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn x_fr7_only_a_control_group_of_the_users_own_is_guarded() {
        let why = |path: &str| own_group(path.into()).err().unwrap().to_string();
        assert!(why("/").contains("no control group"));
        assert!(why("/dev/null").contains("cannot be opened"));
        // SAFETY: a plain call.
        if unsafe { libc::getuid() } != 0 && std::path::Path::new("/sys/fs/cgroup").is_dir() {
            assert!(why("/sys/fs/cgroup").contains("control group"));
        }
    }
}
