//! Who attaches the guard ([`super::guard`]) to a container's control group and keeps it: this
//! program where the host's administrator started it, as a service of the whole computer, and
//! otherwise [`PROGRAM`], which is installed beside it.
//!
//! That program alone is given the two privileges the guard needs (`CAP_NET_ADMIN` and
//! `CAP_BPF`, as capabilities of its file), so a service of the user's own, and everything it
//! runs, has none. It attaches the guard to a control group of whoever runs it and does nothing
//! else, and a guard only takes away: a user gains nothing by running it.

use dsx_kernel::links::{hear, Hearing};
use std::ffi::OsStr;
use std::fs::File;
use std::io::{BufRead, BufReader, Error, Result};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

use super::guard::{self, Guard};

/// The program that attaches the guard for a program without the privilege.
const PROGRAM: &str = "dsx-process-guard";

/// How this program has the guard attached.
pub(super) enum Keeper {
    Own,
    Program(PathBuf),
}

/// The guard of a container that runs, for as long as this is kept.
pub(super) enum Kept {
    Own(Guard),
    Program {
        _running: Running,
    },
    /// This program follows the host's addresses for the guard.
    Followed {
        _hearing: Hearing,
    },
}

/// The program that keeps the guard. It ends as its input does.
pub(super) struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        drop(self.0.stdin.take());
        let _ = self.0.wait();
    }
}

impl Keeper {
    /// `None` where neither this program may attach the guard nor another is there for it.
    pub(super) fn find() -> Option<Keeper> {
        if may_attach() {
            return Some(Keeper::Own);
        }
        let beside = std::env::current_exe().ok()?.with_file_name(PROGRAM);
        beside.is_file().then_some(Keeper::Program(beside))
    }

    /// Attaches the guard to the control group whose folder is `group`. Once this returns the
    /// host itself is out of the group's reach.
    pub(super) fn attach(&self, group: &Path) -> Result<Kept> {
        match self {
            Keeper::Own => guard::attach(&File::open(group)?).map(Kept::Own),
            Keeper::Program(program) => {
                started(program, group.as_os_str()).map(|_running| Kept::Program { _running })
            }
        }
    }
}

fn started(program: &Path, group: &OsStr) -> Result<Running> {
    let said = |why: String| Error::other(format!("{}: {why}", program.display()));
    let mut running = Command::new(program)
        .arg(group)
        .env_clear()
        .current_dir("/")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .map(Running)
        .map_err(|why| said(why.to_string()))?;
    // An empty line once the guard is there, or why it is not.
    let mut line = String::new();
    if let Some(output) = running.0.stdout.take() {
        BufReader::new(output).read_line(&mut line)?;
    }
    match line.as_str() {
        "\n" => Ok(running),
        "" => Err(said("ended before the guard was attached".to_owned())),
        why => Err(said(why.trim_end().to_owned())),
    }
}

impl Kept {
    /// Has the guard's table follow the host's own addresses for as long as the result is kept.
    pub(super) fn follow(self) -> Result<Kept> {
        let Kept::Own(guard) = self else {
            return Ok(self);
        };
        let (news, mut table) = guard.apart();
        hear(news, move |fd| table.read(fd)).map(|_hearing| Kept::Followed { _hearing })
    }
}

/// Whether this process may attach the guard: it has the host's privilege over networks
/// (`CAP_NET_ADMIN`) and over BPF (`CAP_BPF`, or `CAP_SYS_ADMIN` before Linux 5.8).
fn may_attach() -> bool {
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
    let mut header = Header {
        version: 0x2008_0522,
        pid: 0,
    };
    let mut sets = [Set::default(); 2];
    // SAFETY: the header and two sets, as the third version's layout has them.
    let asked = unsafe {
        libc::syscall(
            libc::SYS_capget,
            std::ptr::from_mut(&mut header),
            sets.as_mut_ptr(),
        )
    };
    if asked != 0 {
        return false;
    }
    let has = |bit: usize| sets[bit / 32].effective & (1 << (bit % 32)) != 0;
    const NET_ADMIN: usize = 12;
    const SYS_ADMIN: usize = 21;
    const BPF: usize = 39;
    has(NET_ADMIN) && (has(BPF) || has(SYS_ADMIN))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn says(script: &str) -> Result<Running> {
        started(Path::new("/bin/sh"), OsStr::new(script))
    }

    #[test]
    fn x_fr7_without_the_guard_the_program_says_why() {
        // A shell takes the control group's folder for a script that is not there.
        let why = says("/of/nobody").err().unwrap().to_string();
        assert!(why.contains("ended before"), "{why}");
        let nobody = started(Path::new("/of/nobody"), OsStr::new("/")).err();
        assert!(nobody.unwrap().to_string().contains("/of/nobody"));
    }
}
