//! The process that the host ends first when it has no memory left.
//!
//! A host that runs out of memory ends a process, and with it every other one that shares its memory.
//! For an app whose process runs the guest's kernel too that is the one end that nobody can finish the
//! kernel's work after: the process beside it (`stand_in.linuxX64.rs`) is ended as well.
//!
//! Which process the host ends goes by its size and by what the process itself says (`oom_score_adj`).
//! Any program may say that it is the one to go first. So one process of the guest's that can be spared
//! says so: one that only waits, such as one that was made ahead for the next app. The kernel's process
//! asks the host to hold it as it ends (`PTRACE_O_TRACEEXIT`), and hears of it by the wait for its child.
//!
//! While it is held, the host ends nothing else: it waits for the memory of the one it chose, and gives
//! that one up after two seconds (Linux 5.18 and later; an older one gives it up at once). In that time
//! the kernel's process ends an app the usual way, with the one beside it alive, and so with nothing of
//! the kernel's lost. Then it has another process be the first to go, and lets this one go.
//!
//! What is done in that time may ask the host for no memory before the app has gone.

use std::fs::File;
use std::io::{Error, ErrorKind, Result};
use std::marker::PhantomData;
use std::os::unix::fs::FileExt;
use std::path::Path;
use std::process::Child;

/// A child of this process that the host ends first. It is the calling thread's to wait for: the host
/// answers the calls on a held process for no other one, and lets it go when that thread ends.
pub struct FirstToGo {
    pid: libc::pid_t,
    /// What the host counts for the control group, kept open: reading it again needs no memory.
    events: File,
    before: u64,
    thread: PhantomData<*const ()>,
}

/// Why the process was about to end.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Going {
    /// The host had no memory left and chose it.
    NoMemory,
    /// Something else ended it, or it ended itself.
    Otherwise,
}

impl FirstToGo {
    /// Has `child` be the first to go from now on. `group` is the control group it is in, where the
    /// host counts the processes that it ended for their memory.
    pub fn new(child: &Child, group: &Path) -> Result<Self> {
        let pid = child.id() as libc::pid_t;
        let events = File::open(group.join("memory.events"))?;
        let before = ended_for_memory(&events)?;
        std::fs::write(format!("/proc/{pid}/oom_score_adj"), "1000")?;
        // SAFETY: a child of this process; the call reads and writes nothing here.
        ask(unsafe {
            libc::ptrace(
                libc::PTRACE_SEIZE,
                pid,
                0usize,
                libc::PTRACE_O_TRACEEXIT as usize,
            )
        })?;
        Ok(Self {
            pid,
            events,
            before,
            thread: PhantomData,
        })
    }

    /// Waits until the process is about to end. It is held there until [`FirstToGo::let_go`].
    pub fn wait(&self) -> Result<Going> {
        const AT_EXIT: i32 = libc::SIGTRAP | (libc::PTRACE_EVENT_EXIT << 8);
        loop {
            let mut status = 0;
            // SAFETY: room for one number.
            if unsafe { libc::waitpid(self.pid, &mut status, libc::__WALL) } < 0 {
                let error = Error::last_os_error();
                match error.kind() {
                    ErrorKind::Interrupted => continue,
                    _ => return Err(error),
                }
            }
            if !libc::WIFSTOPPED(status) {
                return Err(Error::other(format!(
                    "the host did not hold a process as it ended ({status:#x})"
                )));
            }
            if status >> 8 == AT_EXIT {
                return Ok(match ended_for_memory(&self.events)? > self.before {
                    true => Going::NoMemory,
                    false => Going::Otherwise,
                });
            }
            // It stands at a signal, which it is to have as if nobody looked, or stands still with the
            // others of its group, which it is to go on doing.
            let (what, with) = match status >> 16 {
                libc::PTRACE_EVENT_STOP => (libc::PTRACE_LISTEN, 0),
                _ => (libc::PTRACE_CONT, libc::WSTOPSIG(status) as usize),
            };
            // SAFETY: as in `new`.
            ask(unsafe { libc::ptrace(what, self.pid, 0usize, with) })?;
        }
    }

    /// Lets the process end that [`FirstToGo::wait`] told of. Its owner waits for it as for any child.
    pub fn let_go(self) -> Result<()> {
        // SAFETY: as in `new`.
        ask(unsafe { libc::ptrace(libc::PTRACE_CONT, self.pid, 0usize, 0usize) })
    }
}

fn ask(answer: libc::c_long) -> Result<()> {
    match answer {
        0 => Ok(()),
        _ => Err(Error::last_os_error()),
    }
}

/// How many processes the host has ended for their memory in the group whose `memory.events` this is.
fn ended_for_memory(events: &File) -> Result<u64> {
    let mut says = [0; 1024];
    let len = events.read_at(&mut says, 0)?;
    count(&says[..len]).ok_or_else(|| Error::other("the host does not count what it ends"))
}

fn count(says: &[u8]) -> Option<u64> {
    let line =
        (says.split(|&byte| byte == b'\n')).find_map(|line| line.strip_prefix(b"oom_kill "))?;
    std::str::from_utf8(line).ok()?.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xfr33_the_hosts_count_is_that_of_processes_and_not_of_groups() {
        let says = b"low 0\nhigh 3\nmax 12\noom 5\noom_kill 4\noom_group_kill 1\n";
        assert_eq!(count(says), Some(4));
        assert_eq!(count(b"low 0\n"), None);
    }
}
