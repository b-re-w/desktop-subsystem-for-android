//! The process that the host ends first when it has no memory left.
//!
//! A host that runs out of memory ends a process, and with it every other one that shares its memory.
//! For an app whose process runs the guest's kernel too that is the one end that nobody can finish the
//! kernel's work after: the process beside it (`stand_in.linuxX64.rs`) is ended as well.
//!
//! Which process the host ends goes by its size and by what is said of the process (`oom_score_adj`):
//! the two are added, and 1000 there is as much as all of the host's memory. Any program may say that it
//! is the one to go first. So one process of the guest's that can be spared says so: one that only
//! waits, such as one that was made ahead for the next app. The kernel's process asks the host to hold
//! it as it ends (`PTRACE_O_TRACEEXIT`), and hears of it by the wait for its child.
//!
//! Saying 1000 is not enough by itself. What a program was started with is said of its children too, and
//! a program without rights of its own takes back only as much as was not given to it with rights: the
//! programs of a desktop's session have 100 or more. Such an app goes before a small process that says
//! 1000 once it has 900 thousandths of the host's memory, which is when the memory runs out. And 1000 is
//! a little less than all of it: the host leaves out what is over a thousandth in whole pages, and adds an
//! app's page tables and the files it maps, which may be counted against another control group than the
//! one that has no memory left. In a small group that is enough for an app of which 0 is said. So two
//! things are done besides:
//!
//! - The kernel's process has the least said of itself that the host allows, before it starts an app
//!   ([`go_late`]).
//! - The process to go first makes up for what is left by its size ([`go_before_others`]). It maps one
//!   small piece of memory again and again, which the host counts each time. It costs that piece and the
//!   page tables, a 512th of what is counted: 1 MiB on a host of 16 GiB, and 3 MiB more for each 100
//!   that is said of the apps.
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

/// Has the host end this process, and those it starts from now on, as late as this program may ask for.
/// Gives what is still said of it, in thousandths of the host's memory.
pub fn go_late() -> Result<i32> {
    let said = said_of("self")?;
    if said <= 0 {
        return Ok(said);
    }
    // The host does not say how low this program may go. The last one that it takes is the lowest.
    let (mut low, mut high) = (0, said);
    while low < high {
        let middle = (low + high) / 2;
        match say("self", middle) {
            Ok(()) => high = middle,
            Err(error) if error.kind() == ErrorKind::PermissionDenied => low = middle + 1,
            Err(error) => return Err(error),
        }
    }
    Ok(high)
}

/// How many thousandths of the host's memory the process to go first is ahead of an app that has all of
/// it. An app's page tables are two of them.
const AHEAD: i32 = 10;

/// The smallest piece that is mapped again and again, and how often it may be: the host lets a program
/// have 65,530 mappings.
const PIECE: usize = 512 << 10;
const MOST_TIMES: usize = 8192;

/// Has the host end this process before any that has the same said of it as this one had until now, no
/// matter how much memory that one has. The process is one that only waits, and it calls this itself,
/// since what it maps is its own.
pub fn go_before_others() -> Result<()> {
    let others = said_of("self")?;
    if let Some(more) = more_than(others, memory()?, page()) {
        map(piece_of(more), more)?;
    }
    say("self", 1000)
}

/// How much a process that says 1000 has to have to go before one of all the memory there is, of which
/// `others` is said, and [`AHEAD`] more. The host counts in thousandths of whole pages and leaves out
/// what is over. Nothing for apps that go so late that they never come near.
fn more_than(others: i32, memory: usize, page: usize) -> Option<usize> {
    let more = usize::try_from(others + AHEAD)
        .ok()
        .filter(|&more| more > 0)?;
    Some(memory / 1000 * more + 1000 * page)
}

/// How long the piece is that makes up `more` when it is mapped again and again.
fn piece_of(more: usize) -> usize {
    let mut piece = PIECE;
    while more.div_ceil(piece) > MOST_TIMES {
        piece *= 2;
    }
    piece
}

/// Maps a piece of memory of `len` as often as makes `more`, one behind the other. It stays for as long
/// as this process, and the host does not take it out of memory, or it would not count it when none is
/// left.
fn map(len: usize, more: usize) -> Result<()> {
    let times = more.div_ceil(len);
    // SAFETY: a new piece of memory, which only this process knows of, and calls with its number. It is
    // attached in place of a range that was reserved for it above, and it goes with this process.
    unsafe {
        let piece = libc::shmget(libc::IPC_PRIVATE, len, libc::IPC_CREAT | 0o600);
        if piece < 0 {
            return Err(Error::last_os_error());
        }
        let mapped = (|| {
            ask(libc::shmctl(piece, libc::SHM_LOCK, std::ptr::null_mut()).into())?;
            let at = libc::mmap(
                std::ptr::null_mut(),
                times * len,
                libc::PROT_NONE,
                libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | libc::MAP_NORESERVE,
                -1,
                0,
            );
            if at == libc::MAP_FAILED {
                return Err(Error::last_os_error());
            }
            for index in 0..times {
                let to = at.cast::<u8>().add(index * len).cast();
                if libc::shmat(piece, to, libc::SHM_RDONLY | libc::SHM_REMAP) != to {
                    return Err(Error::last_os_error());
                }
            }
            ask(libc::madvise(at, times * len, libc::MADV_POPULATE_READ).into())
        })();
        // It goes once nobody has it attached.
        let left = ask(libc::shmctl(piece, libc::IPC_RMID, std::ptr::null_mut()).into());
        mapped.and(left)
    }
}

fn page() -> usize {
    // SAFETY: a plain call.
    unsafe { libc::sysconf(libc::_SC_PAGESIZE) as usize }
}

/// All of the host's memory, with what it may put on a disk.
fn memory() -> Result<usize> {
    // SAFETY: zero is a valid value of every field, and the call fills them in.
    unsafe {
        let mut says: libc::sysinfo = std::mem::zeroed();
        ask(libc::sysinfo(&mut says).into())?;
        Ok((says.totalram + says.totalswap) as usize * says.mem_unit as usize)
    }
}

fn say(of: &str, what: i32) -> Result<()> {
    std::fs::write(format!("/proc/{of}/oom_score_adj"), what.to_string())
}

fn said_of(process: &str) -> Result<i32> {
    number(&format!("/proc/{process}/oom_score_adj"))
}

fn number(file: &str) -> Result<i32> {
    let says = std::fs::read_to_string(file)?;
    says.trim().parse().map_err(Error::other)
}

/// Whether a process of this score (`/proc/<pid>/oom_score`) goes before one of all the memory there is,
/// of which `others` is said, with [`AHEAD`] between them. The host gives two thirds of the thousandths, a thousand of them for a
/// process that has nothing, and rounds down twice.
fn goes_first(score: i32, others: i32) -> bool {
    score + 1 >= (2000 + (others + AHEAD).max(0)) * 2 / 3
}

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
    /// Has `child` be the first to go from now on, which has come back from [`go_before_others`]. An
    /// error when an app that this process starts could go before it. `group` is the control group it is
    /// in, where the host counts the processes that it ended for their memory.
    pub fn new(child: &Child, group: &Path) -> Result<Self> {
        let pid = child.id() as libc::pid_t;
        let events = File::open(group.join("memory.events"))?;
        let before = ended_for_memory(&events)?;
        let score = number(&format!("/proc/{pid}/oom_score"))?;
        let others = said_of("self")?;
        if !goes_first(score, others) {
            return Err(Error::other(format!(
                "the host may end an app before the process that is to go first: its score is {score}, \
                 and {others} is said of the apps"
            )));
        }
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

    /// The host's own sum (`oom_badness`), in pages.
    fn points(has: usize, said: usize, memory: usize) -> usize {
        has + memory / 1000 * said
    }

    #[test]
    fn xfr33_an_app_with_all_of_the_memory_does_not_go_before_the_first_to_go() {
        const PAGE: usize = 4096;
        for memory in [76_800, 4_194_304, 16_777_999] {
            for others in [0, 1, 100, 200, 500, 990] {
                let more = more_than(others, memory * PAGE, PAGE).unwrap() / PAGE;
                // Its page tables are counted with it.
                let app = points(memory + memory / 512, others as usize, memory);
                assert!(points(more, 1000, memory) >= app, "{others} of {memory}");
                assert!(points(0, 1000, memory) < app, "{others} of {memory}");
            }
        }
        assert_eq!(more_than(-500, 1 << 34, PAGE), None);
    }

    #[test]
    fn xfr33_an_app_with_all_of_a_small_group_does_not_go_before_the_first_to_go() {
        const PAGE: usize = 4096;
        // What a host of 16 GiB counted in a group of 300 MiB, in pages: the app with its tables and
        // files, and the process that was to go first and had nothing mapped.
        const GROUP: usize = 76_800;
        let app = points((304_812 + 2_308 + 80 + 676) / 4, 0, GROUP);
        let first = (136 + 2_440 + 44) / 4;
        assert!(points(first, 1000, GROUP) < app);
        let more = more_than(0, 16 << 30, PAGE).unwrap() / PAGE;
        assert!(points(first + more, 1000, GROUP) > app + GROUP / 100);
    }

    #[test]
    fn xfr33_the_piece_is_mapped_no_more_often_than_the_host_allows() {
        for more in [1, PIECE, 200 << 20, 7 << 30, 64 << 30] {
            let piece = piece_of(more);
            assert!(more.div_ceil(piece) <= MOST_TIMES);
            assert!(piece == PIECE || more.div_ceil(piece / 2) > MOST_TIMES);
        }
        assert_eq!(piece_of(200 << 20), PIECE);
    }

    #[test]
    fn xfr33_the_hosts_score_says_who_goes_first() {
        let score = |has: usize, said: usize, memory: usize| {
            ((1000 + points(has, said, memory) * 1000 / memory) * 2 / 3) as i32
        };
        const MEMORY: usize = 4_194_999;
        let more = |others| more_than(others, MEMORY * 4096, 4096).unwrap() / 4096;
        assert!(!goes_first(score(200, 1000, MEMORY), 0));
        assert!(goes_first(score(more(0), 1000, MEMORY), 0));
        assert!(!goes_first(score(more(0), 1000, MEMORY), 100));
        assert!(goes_first(score(more(100), 1000, MEMORY), 100));
        assert!(!goes_first(score(more(100), 1000, MEMORY), 500));
        assert!(goes_first(score(200, 1000, MEMORY), -500));
    }

    #[test]
    fn xfr33_the_hosts_count_is_that_of_processes_and_not_of_groups() {
        let says = b"low 0\nhigh 3\nmax 12\noom 5\noom_kill 4\noom_group_kill 1\n";
        assert_eq!(count(says), Some(4));
        assert_eq!(count(b"low 0\n"), None);
    }
}
