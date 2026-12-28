//! The system calls a guest process makes that a host's own kernel carries out, when that kernel
//! is Linux: on a Linux host and on an Android host.
//!
//! There is no compartment on such a host. The guest's kernel still runs, as a host process as
//! it does on Windows, and every call still reaches it, except the ones it has nothing left to
//! decide for. The rule is: the guest's kernel checks, the host's kernel executes.
//!
//! # How a call gets to the guest's kernel
//!
//! A guest process is one host process. Its code runs on the host processor as it is, with a
//! seccomp filter on every thread, made from [`List`]. The filter lets the host's kernel carry
//! out a call the list names as [`Route::Host`] that uses none of the program's memory, and turns
//! every other call into SIGSYS on the
//! thread that made it (`SECCOMP_RET_TRAP`). The signal's handler is the guest process's own
//! host code, in pages the guest's kernel set aside for it in the process's memory map, as it
//! sets aside the pages of a vDSO: they show as `[host]` in `/proc/<pid>/maps`, and the guest's
//! kernel never gives the guest anything there. The guest's code can jump into those pages all the
//! same, and write what they hold, so the filter does not ask where a call comes from: it lets the
//! few calls through that the handler needs, and a call of anybody's that is not on that list raises
//! SIGSYS (`pass.linux.rs`). What the process's memory and its descriptors are is changed by threads
//! that have no part in the guest's code (`dsx/process/errands.linux.rs`).
//!
//! The handler does one of these:
//!
//! - A call the list names as [`Route::Host`] that uses the program's memory it makes itself.
//! - A call the list names as [`Route::Descriptor`] uses a descriptor the guest's kernel may have
//!   passed. The handler reads the process's [`Descriptors`] table, which the guest's kernel
//!   writes and the process may only read. When the descriptor has the right the call needs, the
//!   handler makes the same call to the host's kernel, with the same arguments, and returns its
//!   result. Nothing leaves the thread. (A filter cannot read memory, so it cannot read the
//!   table: these calls always reach the handler.)
//! - Any other call goes to the guest's kernel over the thread's channel ([`crate::channel`]),
//!   as a call leaves a compartment on Windows, and the handler carries out the answer: a
//!   result, new registers, or a call made on the host after all ([`crate::Reply::Host`]).
//!
//! The handler and not a supervisor: a supervisor (`SECCOMP_RET_USER_NOTIF`) can only give the
//! call a result, while a signal's frame holds every register, which the guest's kernel changes
//! to deliver its own signals, to return from them and to start a program. It also costs no
//! second process, and no switch to one, for the calls the handler answers itself. And no
//! tracer (`ptrace`): a tracer stops the thread twice for each call and holds a thread of its
//! own for each process.
//!
//! What a supervisor is good at is to be told on the thread's own processor, and the handler uses it for
//! that alone where the host has it: it hands a call over to the guest's kernel with one marked call that the
//! kernel's process is told of (`hand.linux.rs`), and has the answer over the channel as ever.
//!
//! When the guest's kernel wants a thread while its code runs (a signal, a stop), it sends the
//! thread a host signal of its own, the kick, whose handler hands the thread over. A call that may
//! wait is made by the handler of SIGSYS, which lets the kick in for that one call. The kick breaks
//! it off, and it goes to the guest's kernel as a call a signal broke off
//! ([`crate::Request::Broke`]): the guest's kernel delivers its signal and then fails the call with
//! EINTR or has it made again, as Linux decides, and made again it is the host's kernel that makes
//! it. A futex wait with a time is made until a moment, which goes to the guest's kernel with it:
//! that one has the wait go on to the same moment, as Linux does.
//!
//! # Memory that is not there
//!
//! A page of the program's is in its process only once the code or the guest's kernel touched it,
//! and while the guest's kernel does not have it itself. The code's own touch raises a signal,
//! which brings the page. The host's kernel, when it reads or writes the page for a passed call,
//! only fails the call with EFAULT, or ends it short when some of it was done. So the handler makes
//! every passed call that uses the program's memory ([`Entry::memory`], and those by a descriptor),
//! and one that ended so goes to the guest's kernel, whose own reads and writes bring the page, or
//! fail with EFAULT where the program has nothing.
//!
//! # Who owns each fact
//!
//! Each fact both kernels could hold has one owner, and the other kernel never keeps its own
//! copy of it:
//!
//! - **The descriptor table** is the guest's kernel's: it gives every number, as Linux does.
//!   The host process holds a host descriptor for one of the guest's only when the guest's kernel
//!   passed it, always so many numbers after the guest's ([`crate::trap::guests_from`]), and the
//!   guest's kernel is the one that has it put there and closed, by a thread of the process that runs
//!   none of the guest's code, before the thread that asked runs code again. The numbers below are the
//!   process's own, where the host's kernel puts every new descriptor. As many may pass as there are
//!   of those ([`DESCRIPTORS`], or fewer where the host allows the process fewer descriptors): one of
//!   the guest's beyond them stays the guest kernel's alone.
//! - **The position in a file** is the guest's kernel's. So a regular file passes only for the
//!   calls that name where they read or write ([`READ_AT`], [`WRITE_AT`]), and `lseek` never
//!   passes.
//! - **The memory map** is the guest's kernel's: `mmap`, `mprotect`, `munmap`, `brk` and
//!   `mremap` go to it (SELinux checks what may run and what may be written), and the host
//!   process maps what it is told, where it is told. Advice about which pages are in memory is
//!   the host's, since the host keeps them in its memory as any program's.
//! - **Process and thread ids** are the guest's kernel's. Every call that names one, or that
//!   reads one out of memory (the futex calls of PI locks), goes to it.
//! - **The queues of a futex private to a process** (`FUTEX_PRIVATE_FLAG`) are the host's, which
//!   knows the word by the process and its address: every wait and wake that is not a PI lock's
//!   passes, so one queue holds all of a word's waiters. A call that comes to the guest's kernel
//!   after all (a debugger or the thread's own filters sent it there, or it waits until a time of a
//!   time namespace) is made on the host's queues too, by the thread itself, once the guest's
//!   kernel is done with it ([`crate::Reply::Wait`]).
//! - **Every other futex** is the guest's kernel's, queues and all. Such a word is known by the
//!   memory behind it, which processes may share and the guest's kernel wakes by itself (a thread's
//!   end, `CLONE_CHILD_CLEARTID`; a lock whose holder died). The host's kernel would know it by
//!   where its page is at the time, and the guest's kernel moves a page between the process and
//!   itself: a thread that went to sleep before the page moved would never hear of a wake after it.
//! - **The monotonic clock and the wall clock** are the host's: the guest's kernel reads the
//!   host's own as its own, so reading them (`clock_gettime` and `clock_getres` of
//!   `CLOCK_REALTIME`, `CLOCK_MONOTONIC` and their coarse forms, `gettimeofday` without a time
//!   zone, `time`) passes. Setting the wall clock, the time zone, the clocks of processor time
//!   and the clock of the time since boot are the guest kernel's. A process in a time namespace
//!   of the guest's has a monotonic clock of its own: the calls that name a time on it go to the
//!   guest's kernel ([`Entry::monotonic`]).
//!
//! # No check of the guest's is skipped
//!
//! - **SELinux.** A descriptor gets a right only after the guest's kernel has carried out such a
//!   call on it and its checks allowed it (`rw_verify_area`, and in it
//!   `security_file_permission`), and only while what SELinux decided it by stays as it was: the
//!   process's credentials, the file, the policy and its enforcing. SELinux decides a read or a
//!   write again only when one of those changes, and the guest's kernel takes the rights away
//!   then. Opening is never passed. Today a file of a host folder is what may pass: it is the
//!   host's own file, and the guest's kernel adds nothing to its reads and writes.
//! - **The guest's own seccomp filters.** When a guest thread adds a filter, the guest's kernel
//!   has the host's kernel judge it ([`narrowed_by`]): every call the list names that the filter
//!   might refuse is sent to the guest's kernel from then on, by a second host filter
//!   ([`crate::Reply::Narrow`]) that stacks on the first.
//! - **A debugger** and the audit of system calls. A thread they follow has every call sent to
//!   the guest's kernel from then on.
//! - **File watches** (inotify, fanotify, dnotify), whose events of reads and writes are the
//!   guest kernel's to send: a file system something watches passes nothing.
//!
//! # What the host itself must hold
//!
//! The handler is code in the guest process's own memory, which the guest's code can read and jump
//! into, with whatever it wrote to the handler's stack. So whatever the host's kernel lets the handler
//! do, a program that attacks it can do too. That is the fixed list of the filter, and no more:
//!
//! - It holds for a program that attacks the handler as for any other that it maps nothing, opens
//!   nothing, reaches no other process and names no descriptor of the process's own. The files it has
//!   are those the guest's kernel passed it, open for no more than it may do.
//! - It does not hold for such a program that the guest's kernel hears of each call: with the
//!   handler's mark it makes a listed call that its own seccomp filter, a debugger, a file lease or a
//!   freeze of the guest's would have held back, and a request of a graphics device that the guest's
//!   SELinux policy denies it (`pass.linux.rs`).
//!
//! # The list is data
//!
//! `pass.calls` is the list, read here at the start ([`List::first`]). Which calls are in it is
//! decided by how often a running guest makes each call and what the way through the guest's
//! kernel costs it. [`NEVER`] names the calls no list may pass, whatever a measurement says.

use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

#[cfg(target_os = "linux")]
#[path = "pass.linux.rs"]
mod host;
#[cfg(target_os = "linux")]
pub(crate) use host::{add, add_as, argument_word, refused_request, CALL_NUMBER};
#[cfg(target_os = "linux")]
pub use host::{
    filter, filters, install, install_now, marked, may_be_given, narrowing, opened_within, Filters,
    Refused, MARKED, NARROWING_MOST,
};

/// The first list, as the project keeps it.
pub const LIST: &str = include_str!("pass.calls");

/// The processors whose numbers the list gives, in the order of its columns.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Processor {
    X86_64,
    Arm64,
}

impl Processor {
    /// The processor this program runs on, `None` for one the list has no numbers for.
    pub const fn this() -> Option<Self> {
        if cfg!(target_arch = "x86_64") {
            Some(Self::X86_64)
        } else if cfg!(target_arch = "aarch64") {
            Some(Self::Arm64)
        } else {
            None
        }
    }

    fn column(self) -> usize {
        match self {
            Self::X86_64 => 0,
            Self::Arm64 => 1,
        }
    }
}

/// The first argument of a call that raises SIGSYS on an ARM64 host, where the host's kernel may
/// have written over it: `pass.linux.rs` says when. The answer of a filter carries 16 bits to
/// the signal's handler.
pub mod first_argument {
    /// The low halves the host's kernel takes for its own results (ERESTARTNOHAND and
    /// ERESTART_RESTARTBLOCK, negated), in the order of the answer's lowest bit.
    pub const TAKEN: [u32; 2] = [-514i32 as u32, -516i32 as u32];
    /// The bits of the argument's upper half that the answer has room for.
    pub const HIGH: u32 = 0x3fff;

    /// The argument, from the answer's bits and what x0 holds in the handler. An address may have
    /// two more bits than the answer has room for: `readable` says whether the process has
    /// memory at an address, and the one that it has is the argument. What is no address of the
    /// process is a number, whose upper half is its low half's sign or nothing.
    pub fn of(answer: u16, x0: u64, readable: impl Fn(u64) -> bool) -> u64 {
        let Some(code) = u64::from(answer).checked_sub(1) else {
            return x0;
        };
        let low = u64::from(TAKEN[(code & 1) as usize]);
        let high = code >> 1;
        for top in (0..4u64).rev() {
            let address = (top << 14 | high) << 32 | low;
            if readable(address) {
                return address;
            }
        }
        if high == u64::from(HIGH) {
            low | 0xffff_ffff << 32
        } else {
            high << 32 | low
        }
    }
}

/// The rights a passed descriptor may have, as bits. Each names the calls it lets through.
pub const READ: u8 = 1;
pub const WRITE: u8 = 2;
pub const READ_AT: u8 = 4;
pub const WRITE_AT: u8 = 8;
pub const SYNC: u8 = 16;
/// `ioctl`, each command only once the guest's kernel allowed it for the descriptor
/// ([`Descriptors::allow_command`]).
pub const IOCTL: u8 = 32;

/// The calls no list may pass, by name. Each either skips a check of the guest's kernel (SELinux
/// when a file, a socket or a process is reached, the guest's own seccomp filters, a debugger) or
/// changes a fact the guest's kernel owns: the descriptor table, the position in a file, the memory
/// map, the ids of processes and threads, signals, credentials. Or it has the host's kernel write
/// to the process's memory later, when the guest's kernel may have changed it (`rseq`).
pub const NEVER: &[&str] = &[
    "open",
    "openat",
    "openat2",
    "creat",
    "open_by_handle_at",
    "execve",
    "execveat",
    "clone",
    "clone3",
    "fork",
    "vfork",
    "exit",
    "exit_group",
    "wait4",
    "waitid",
    "kill",
    "tkill",
    "tgkill",
    "rt_sigqueueinfo",
    "rt_tgsigqueueinfo",
    "pidfd_open",
    "pidfd_getfd",
    "sendmsg",
    "sendmmsg",
    "recvmsg",
    "recvmmsg",
    "pidfd_send_signal",
    "process_vm_readv",
    "process_vm_writev",
    "ptrace",
    "seccomp",
    "prctl",
    "bpf",
    "getpid",
    "getppid",
    "gettid",
    "set_tid_address",
    "rseq",
    "set_robust_list",
    "get_robust_list",
    "setuid",
    "setgid",
    "setreuid",
    "setregid",
    "setresuid",
    "setresgid",
    "setfsuid",
    "setfsgid",
    "setgroups",
    "capset",
    "rt_sigaction",
    "rt_sigprocmask",
    "rt_sigreturn",
    "sigaltstack",
    "mmap",
    "mprotect",
    "pkey_mprotect",
    "munmap",
    "mremap",
    "brk",
    "remap_file_pages",
    "mlock",
    "mlock2",
    "munlock",
    "mlockall",
    "munlockall",
    "close",
    "close_range",
    "dup",
    "dup2",
    "dup3",
    "fcntl",
    "lseek",
    "fstat",
    "newfstatat",
    "statx",
    "ftruncate",
    "fallocate",
    "socket",
    "socketpair",
    "connect",
    "bind",
    "listen",
    "accept",
    "accept4",
    "getsockopt",
    "setsockopt",
    "getsockname",
    "getpeername",
    "shutdown",
    "mount",
    "umount2",
    "unshare",
    "setns",
    "chroot",
    "pivot_root",
    "settimeofday",
    "clock_settime",
    "clock_adjtime",
    "adjtimex",
    "inotify_add_watch",
    "fanotify_mark",
    "arch_prctl",
];

/// What happens to a call the list names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Route {
    /// The host's kernel carries it out, once [`Entry::when`] holds.
    Host,
    /// Argument `argument` is a descriptor, and the host's kernel carries the call out when the
    /// guest's kernel passed it with `right`. Otherwise the guest's kernel takes the call.
    Descriptor { argument: usize, right: u8 },
}

/// One test of an argument, as the filter can make it before the call runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Test {
    /// The low 32 bits of the argument, masked with `mask`, are one of `values`.
    In {
        argument: usize,
        mask: u32,
        values: Vec<u32>,
    },
    /// All 64 bits of the argument are `value`.
    Is { argument: usize, value: u64 },
    /// All 64 bits of the argument are not `value`.
    IsNot { argument: usize, value: u64 },
}

impl Test {
    /// Whether the test holds for these arguments.
    pub fn holds(&self, arguments: &[u64; 6]) -> bool {
        match self {
            Test::In {
                argument,
                mask,
                values,
            } => values.contains(&(arguments[*argument] as u32 & mask)),
            Test::Is { argument, value } => arguments[*argument] == *value,
            Test::IsNot { argument, value } => arguments[*argument] != *value,
        }
    }
}

/// One call of the list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    /// Its number on each processor, by [`Processor`]'s order.
    pub numbers: [Option<u32>; 2],
    pub route: Route,
    /// The call may wait, for data or for a word to change. The process's host code makes it, so
    /// that the guest's kernel can take the thread out of it.
    pub waits: bool,
    /// When the call passes: one of these lists of tests holds whole. Empty when it always may.
    pub when: Vec<Vec<Test>>,
    /// When the host's kernel reads or writes the program's memory for a call of the route
    /// [`Route::Host`]: as `when`, and empty when it never does. The filter then does not let the
    /// call run, and the process's host code makes it.
    pub memory: Vec<Vec<Test>>,
    /// When the call names a time on the monotonic clock: as `when`, and empty when it never does.
    /// Such a call goes to the guest's kernel on a thread whose clock is not the host's
    /// ([`Narrowed::add_monotonic`]).
    pub monotonic: Vec<Vec<Test>>,
}

impl Entry {
    /// Whether the call names a time on the monotonic clock.
    pub fn is_monotonic(&self, arguments: &[u64; 6]) -> bool {
        (self.monotonic.iter()).any(|tests| tests.iter().all(|test| test.holds(arguments)))
    }

    /// Whether the arguments let the call pass as far as the filter can tell.
    pub fn may_pass(&self, arguments: &[u64; 6]) -> bool {
        self.when.is_empty()
            || (self.when.iter()).any(|tests| tests.iter().all(|test| test.holds(arguments)))
    }
}

/// The calls that pass, read from a list in the form of `pass.calls`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct List {
    entries: Vec<Entry>,
}

/// How many arguments a call has.
const ARGUMENTS: usize = 6;

impl List {
    /// The project's list ([`LIST`]).
    pub fn first() -> Self {
        Self::parse(LIST).expect("pass.calls is a list this module reads")
    }

    /// Reads a list, or says which line is wrong and why.
    pub fn parse(text: &str) -> Result<Self, String> {
        let mut entries: Vec<Entry> = Vec::new();
        for (index, line) in text.lines().enumerate() {
            let at = |what: String| format!("line {}: {what}", index + 1);
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let mut clauses = line.split(';').map(str::trim);
            let line = clauses.next().unwrap_or_default();
            let (mut memory, mut monotonic) = (Vec::new(), Vec::new());
            for clause in clauses {
                if clause == "memory" {
                    // Always: one list of no test, which holds.
                    memory = vec![Vec::new()];
                } else if let Some(when) = clause.strip_prefix("memory if ") {
                    memory = parse_when(when).map_err(at)?;
                } else if let Some(when) = clause.strip_prefix("monotonic if ") {
                    monotonic = parse_when(when).map_err(at)?;
                } else {
                    return Err(at(format!(
                        "`{clause}` is not `memory`, `memory if WHEN` or `monotonic if WHEN`"
                    )));
                }
            }
            let (head, when) = match line.split_once(" if ") {
                Some((head, when)) => (head, Some(when)),
                None => (line, None),
            };
            let words: Vec<&str> = head.split_ascii_whitespace().collect();
            let &[name, x86_64, arm64, route, ref rest @ ..] = words.as_slice() else {
                return Err(at(format!("`{line}` is not NAME X86_64 ARM64 ROUTE")));
            };
            if NEVER.contains(&name) {
                return Err(at(format!(
                    "`{name}` never passes: it would skip a check of the guest's kernel or \
                     change a fact it owns"
                )));
            }
            if entries.iter().any(|entry| entry.name == name) {
                return Err(at(format!("`{name}` is in the list twice")));
            }
            let number = |word: &str| -> Result<Option<u32>, String> {
                if word == "-" {
                    return Ok(None);
                }
                word.parse()
                    .map(Some)
                    .map_err(|_| at(format!("`{word}` is not a call's number")))
            };
            let numbers = [number(x86_64)?, number(arm64)?];
            let (waits, rest) = match rest {
                [rest @ .., "waits"] => (true, rest),
                rest => (false, rest),
            };
            let route = match (route, rest) {
                ("host", []) => Route::Host,
                ("fd", &[argument, right]) => Route::Descriptor {
                    argument: argument_index(argument).map_err(at)?,
                    right: right_bit(right).map_err(at)?,
                },
                _ => {
                    return Err(at(format!(
                        "`{}` is not `host` or `fd ARG RIGHT`, then `waits` or nothing",
                        words[3..].join(" ")
                    )))
                }
            };
            let when = match when {
                None => Vec::new(),
                Some(when) => parse_when(when).map_err(at)?,
            };
            if route == Route::Host && waits && memory.is_empty() {
                return Err(at(format!(
                    "`{name}` waits and uses no memory: the filter would let it run where nothing \
                     takes the thread out of it"
                )));
            }
            entries.push(Entry {
                name: name.to_owned(),
                numbers,
                route,
                waits,
                when,
                memory,
                monotonic,
            });
        }
        for processor in [Processor::X86_64, Processor::Arm64] {
            let mut seen: Vec<u32> = (entries.iter())
                .filter_map(|entry| entry.numbers[processor.column()])
                .collect();
            let all = seen.len();
            seen.sort_unstable();
            seen.dedup();
            if seen.len() != all {
                return Err(format!("two calls have the same number on {processor:?}"));
            }
        }
        Ok(Self { entries })
    }

    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    /// The entry of call `number` on `processor`, `None` for a call that always goes to the
    /// guest's kernel.
    pub fn entry(&self, processor: Processor, number: u64) -> Option<&Entry> {
        let number = u32::try_from(number).ok()?;
        (self.entries.iter()).find(|entry| entry.numbers[processor.column()] == Some(number))
    }

    /// Where call `number` with `arguments` goes, as the host process decides it from the list
    /// and the process's table of passed descriptors.
    ///
    /// `narrowed` names the calls that go to the guest's kernel on this thread whatever the list
    /// says: those its own seccomp filters might not allow, or all, while a debugger follows it.
    pub fn decide(
        &self,
        processor: Processor,
        number: u64,
        arguments: &[u64; 6],
        descriptors: &Descriptors<'_>,
        narrowed: &Narrowed,
    ) -> Decision {
        let Some(entry) = self.entry(processor, number) else {
            return Decision::Guest;
        };
        if narrowed.contains(number)
            || !entry.may_pass(arguments)
            || (narrowed.monotonic() && entry.is_monotonic(arguments))
        {
            return Decision::Guest;
        }
        match entry.route {
            Route::Host => Decision::Host,
            Route::Descriptor { argument, right } => {
                let descriptor = arguments[argument];
                let allowed = if right == IOCTL {
                    descriptors.allows_command(descriptor, arguments[1] as u32)
                } else {
                    descriptors.allows(descriptor, right)
                };
                if allowed {
                    Decision::Host
                } else {
                    Decision::Guest
                }
            }
        }
    }
}

/// Where one call goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    /// The host's kernel carries it out, now, on the thread that made it.
    Host,
    /// The guest's kernel takes it.
    Guest,
}

fn argument_index(word: &str) -> Result<usize, String> {
    let index = word
        .strip_prefix("arg")
        .unwrap_or(word)
        .parse::<usize>()
        .map_err(|_| format!("`{word}` is not an argument"))?;
    if index >= ARGUMENTS {
        return Err(format!("a call has no argument {index}"));
    }
    Ok(index)
}

fn right_bit(word: &str) -> Result<u8, String> {
    Ok(match word {
        "read" => READ,
        "write" => WRITE,
        "read-at" => READ_AT,
        "write-at" => WRITE_AT,
        "sync" => SYNC,
        "ioctl" => IOCTL,
        _ => return Err(format!("`{word}` is not a right")),
    })
}

fn value(word: &str) -> Result<u64, String> {
    let word = word.trim();
    let parsed = if let Some(hex) = word.strip_prefix("0x") {
        u64::from_str_radix(hex, 16).ok()
    } else if let Some(negative) = word.strip_prefix('-') {
        negative.parse::<u64>().ok().map(u64::wrapping_neg)
    } else {
        word.parse().ok()
    };
    parsed.ok_or_else(|| format!("`{word}` is not a value"))
}

fn parse_when(text: &str) -> Result<Vec<Vec<Test>>, String> {
    text.split('|')
        .map(|alternative| {
            let mut tests: Vec<String> = Vec::new();
            for part in alternative.split('&').map(str::trim) {
                // `argN & MASK in ...` has an `&` of its own: such a mask goes back to its
                // argument.
                match tests.last_mut() {
                    Some(last) if !last.contains(' ') && last.starts_with("arg") => {
                        last.push_str(" & ");
                        last.push_str(part);
                    }
                    _ => tests.push(part.to_owned()),
                }
            }
            tests.iter().map(String::as_str).map(parse_test).collect()
        })
        .collect()
}

fn parse_test(text: &str) -> Result<Test, String> {
    let (left, op, right) = if let Some((left, right)) = text.split_once(" in ") {
        (left, "in", right)
    } else if let Some((left, right)) = text.split_once("==") {
        (left, "==", right)
    } else if let Some((left, right)) = text.split_once("!=") {
        (left, "!=", right)
    } else {
        return Err(format!("`{text}` is not a test"));
    };
    let (argument, mask) = match left.split_once('&') {
        Some((argument, mask)) => (argument.trim(), Some(value(mask)?)),
        None => (left.trim(), None),
    };
    let argument = argument_index(argument)?;
    match op {
        "in" => {
            let mask = match mask {
                Some(mask) => {
                    u32::try_from(mask).map_err(|_| format!("`{text}` masks too wide"))?
                }
                None => u32::MAX,
            };
            let values = (right.split(','))
                .map(|word| {
                    value(word).and_then(|value| {
                        u32::try_from(value).map_err(|_| format!("`{word}` is wider than 32 bits"))
                    })
                })
                .collect::<Result<Vec<u32>, String>>()?;
            Ok(Test::In {
                argument,
                mask,
                values,
            })
        }
        _ if mask.is_some() => Err(format!("`{text}` masks a 64-bit test")),
        "==" => Ok(Test::Is {
            argument,
            value: value(right)?,
        }),
        _ => Ok(Test::IsNot {
            argument,
            value: value(right)?,
        }),
    }
}

/// How many bytes of a channel's shared memory both of its sides use ([`crate::channel`]): a page, and
/// two more for the counts of a build that has them. Whoever sets addresses aside for a channel sets this
/// aside.
pub const CHANNEL_LEN: usize = if cfg!(feature = "counts") {
    12288
} else {
    4096
};

/// How many pages of its own the host process has for each guest thread, which the guest's
/// kernel sets aside in the process's memory map as it does the pages of the host's code: the
/// stack the thread's handler runs on. Pages nothing touched take no memory.
pub const HOST_THREAD_PAGES: u64 = 64;

/// How many descriptors, from 0, may pass: the table has rights for these. On a host that lets
/// a process have fewer than twice as many, half of what it allows may pass, and the other half is
/// the host process's own.
pub const DESCRIPTORS: u64 = 1 << 16;

/// How many `ioctl` commands a process may have allowed at once, over all its descriptors. A
/// command that does not fit goes to the guest's kernel each time, which still answers it.
pub const COMMANDS: usize = 1024;

/// How many bytes the table of one process takes: a byte of rights for each descriptor, then
/// the allowed commands. The host gives memory only for the pages that are written.
pub const DESCRIPTORS_LEN: usize = DESCRIPTORS as usize + COMMANDS * 8;

/// The descriptors the guest's kernel passed to the host's kernel for one process, and what each
/// may do: memory that the kernel's process writes and the guest process only reads. A
/// descriptor with no rights, or above [`DESCRIPTORS`], is the guest's kernel's alone.
///
/// The guest's kernel is the one owner of these facts. It puts a host descriptor in the process
/// before it gives it rights, and takes the rights before it takes the descriptor away, so a
/// reader never finds rights for a descriptor the host process does not hold. A reader that races
/// a change finds what it would have found a moment before or after, as a thread of a native
/// program would.
pub struct Descriptors<'a> {
    rights: &'a [AtomicU32],
    commands: &'a [AtomicU64],
}

impl<'a> Descriptors<'a> {
    /// The table in the `DESCRIPTORS_LEN` bytes at `memory`, which is aligned to 8 bytes.
    ///
    /// # Safety
    ///
    /// `memory` is valid for [`DESCRIPTORS_LEN`] bytes for as long as `'a`, aligned to 8 bytes,
    /// and changed by nothing but the atomics of tables over it.
    pub unsafe fn at(memory: *mut u8) -> Self {
        // SAFETY: the caller's contract: the bytes are there for 'a and only reached as atomics,
        // which are laid out as the plain words.
        unsafe {
            Self {
                rights: std::slice::from_raw_parts(
                    memory.cast::<AtomicU32>(),
                    DESCRIPTORS as usize / 4,
                ),
                commands: std::slice::from_raw_parts(
                    memory.add(DESCRIPTORS as usize).cast::<AtomicU64>(),
                    COMMANDS,
                ),
            }
        }
    }

    fn word(&self, descriptor: u64) -> Option<(&AtomicU32, u32)> {
        if descriptor >= DESCRIPTORS {
            return None;
        }
        let word = &self.rights[descriptor as usize / 4];
        Some((word, (descriptor as u32 % 4) * 8))
    }

    /// The rights `descriptor` was passed with, 0 for none.
    pub fn rights(&self, descriptor: u64) -> u8 {
        self.word(descriptor).map_or(0, |(word, shift)| {
            (word.load(Ordering::Acquire) >> shift) as u8
        })
    }

    /// Whether `descriptor` was passed with `right`.
    pub fn allows(&self, descriptor: u64, right: u8) -> bool {
        self.rights(descriptor) & right != 0
    }

    /// Gives `descriptor` these rights in place of those it had. Only the guest's kernel's host
    /// calls this, once the host process holds the descriptor. Above [`DESCRIPTORS`] it does
    /// nothing: such a descriptor stays the guest's kernel's alone.
    pub fn set(&self, descriptor: u64, rights: u8) {
        let Some((word, shift)) = self.word(descriptor) else {
            return;
        };
        let mask = !(0xff << shift);
        let mut now = word.load(Ordering::Relaxed);
        loop {
            let new = (now & mask) | (u32::from(rights) << shift);
            match word.compare_exchange_weak(now, new, Ordering::Release, Ordering::Relaxed) {
                Ok(_) => break,
                Err(held) => now = held,
            }
        }
        if rights & IOCTL == 0 {
            self.forget_commands(descriptor);
        }
    }

    fn key(descriptor: u64, command: u32) -> u64 {
        ((descriptor + 1) << 32) | u64::from(command)
    }

    fn slot(key: u64) -> usize {
        // Fibonacci hashing of the key: the commands of one driver differ in few bits.
        (key.wrapping_mul(0x9e37_79b9_7f4a_7c15) >> 54) as usize % COMMANDS
    }

    /// Whether the guest's kernel allowed `command` for `descriptor`, which has [`IOCTL`].
    pub fn allows_command(&self, descriptor: u64, command: u32) -> bool {
        if !self.allows(descriptor, IOCTL) {
            return false;
        }
        let key = Self::key(descriptor, command);
        let mut slot = Self::slot(key);
        for _ in 0..COMMANDS {
            match self.commands[slot].load(Ordering::Acquire) {
                0 => return false,
                held if held == key => return true,
                _ => slot = (slot + 1) % COMMANDS,
            }
        }
        false
    }

    /// Notes that the guest's kernel allowed `command` for `descriptor` from now on. `false` when
    /// the table has no room left, and the command then goes on reaching the guest's kernel.
    /// Only the guest's kernel's host calls this, one change at a time for a process.
    pub fn allow_command(&self, descriptor: u64, command: u32) -> bool {
        if descriptor >= DESCRIPTORS {
            return false;
        }
        let key = Self::key(descriptor, command);
        let mut slot = Self::slot(key);
        for _ in 0..COMMANDS {
            match self.commands[slot].load(Ordering::Relaxed) {
                0 => {
                    self.commands[slot].store(key, Ordering::Release);
                    return true;
                }
                held if held == key => return true,
                _ => slot = (slot + 1) % COMMANDS,
            }
        }
        false
    }

    /// Takes away every command allowed for `descriptor`. The entries behind a removed one move
    /// back into its place, so a search still ends at the first empty slot. A reader during the
    /// move may miss a command for a moment, and then asks the guest's kernel, which answers.
    fn forget_commands(&self, descriptor: u64) {
        let mut slot = 0;
        while slot < COMMANDS {
            let held = self.commands[slot].load(Ordering::Relaxed);
            if held != 0 && (held >> 32) == descriptor + 1 {
                self.remove_at(slot);
                // The slot holds what moved into it now: look at it again.
                continue;
            }
            slot += 1;
        }
    }

    fn remove_at(&self, mut hole: usize) {
        self.commands[hole].store(0, Ordering::Release);
        let mut next = (hole + 1) % COMMANDS;
        loop {
            let held = self.commands[next].load(Ordering::Relaxed);
            if held == 0 {
                return;
            }
            let home = Self::slot(held);
            // Whether `home` lies cyclically outside (hole, next]: the entry may move back.
            let between = if hole <= next {
                hole < home && home <= next
            } else {
                hole < home || home <= next
            };
            if !between {
                self.commands[hole].store(held, Ordering::Release);
                self.commands[next].store(0, Ordering::Release);
                hole = next;
            }
            next = (next + 1) % COMMANDS;
        }
    }

    /// Takes every right and command away: the process's credentials or the policy changed, and
    /// the guest's kernel checks every descriptor again as it is used.
    pub fn clear(&self) {
        for word in self.rights {
            word.store(0, Ordering::Release);
        }
        for command in self.commands {
            command.store(0, Ordering::Release);
        }
    }
}

/// The calls a thread sends to the guest's kernel whatever the list says, by number: what its own
/// seccomp filters might not allow ([`always_allows`]), or every call, while a debugger follows
/// the thread's calls. A thread starts with what the thread that made it had, as a filter is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Narrowed {
    bits: [u64; NARROWED_WORDS],
    all: bool,
    monotonic: bool,
}

/// Room for every call number a processor has: x86-64's end below 512 and ARM64's below 512.
pub const NARROWED_WORDS: usize = 8;

impl Narrowed {
    /// No call is narrowed.
    pub const NONE: Narrowed = Narrowed {
        bits: [0; NARROWED_WORDS],
        all: false,
        monotonic: false,
    };

    /// Every call is narrowed.
    pub const ALL: Narrowed = Narrowed {
        bits: [0; NARROWED_WORDS],
        all: true,
        monotonic: false,
    };

    pub fn contains(&self, number: u64) -> bool {
        if self.all {
            return true;
        }
        let Ok(number) = usize::try_from(number) else {
            return true;
        };
        // A number past the room is no call the list names, and goes to the guest's kernel.
        (self.bits.get(number / 64)).is_none_or(|word| word & (1 << (number % 64)) != 0)
    }

    pub fn add(&mut self, number: u64) {
        let number = number as usize;
        if let Some(word) = self.bits.get_mut(number / 64) {
            *word |= 1 << (number % 64);
        }
    }

    /// Adds every call that `other` narrows.
    pub fn add_all(&mut self, other: &Narrowed) {
        self.all |= other.all;
        self.monotonic |= other.monotonic;
        for (word, more) in self.bits.iter_mut().zip(other.bits) {
            *word |= more;
        }
    }

    /// Narrows the calls that name a time on the monotonic clock ([`Entry::monotonic`]): the
    /// thread is in a time namespace, whose clock is not the host's.
    pub fn add_monotonic(&mut self) {
        self.monotonic = true;
    }

    pub fn monotonic(&self) -> bool {
        self.monotonic
    }

    /// Whether every call is narrowed.
    pub fn is_all(&self) -> bool {
        self.all
    }

    /// The calls narrowed whatever their arguments, as a bit for each number, and whether it is
    /// all, as a channel carries them.
    pub fn words(&self) -> ([u64; NARROWED_WORDS], bool) {
        (self.bits, self.all)
    }

    /// What [`Narrowed::words`] gave.
    pub fn from_words(bits: [u64; NARROWED_WORDS], all: bool) -> Self {
        Self {
            bits,
            all,
            monotonic: false,
        }
    }

    /// The numbers of the list's calls on `processor` that this narrows.
    pub fn of_list<'a>(
        &'a self,
        list: &'a List,
        processor: Processor,
    ) -> impl Iterator<Item = u32> + 'a {
        (list.entries.iter())
            .filter_map(move |entry| entry.numbers[processor.column()])
            .filter(|number| self.contains(u64::from(*number)))
    }
}

/// One instruction of a classic BPF program, as seccomp takes it (`struct sock_filter`).
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Instruction {
    pub code: u16,
    pub jt: u8,
    pub jf: u8,
    pub k: u32,
}

impl Instruction {
    pub const fn statement(code: u16, k: u32) -> Self {
        Self {
            code,
            jt: 0,
            jf: 0,
            k,
        }
    }

    pub const fn jump(code: u16, k: u32, jt: u8, jf: u8) -> Self {
        Self { code, jt, jf, k }
    }
}

/// The parts of an instruction's code, as classic BPF has them.
pub mod bpf {
    pub const LD: u16 = 0x00;
    pub const LDX: u16 = 0x01;
    pub const ST: u16 = 0x02;
    pub const STX: u16 = 0x03;
    pub const ALU: u16 = 0x04;
    pub const JMP: u16 = 0x05;
    pub const RET: u16 = 0x06;
    pub const MISC: u16 = 0x07;

    pub const W: u16 = 0x00;
    pub const ABS: u16 = 0x20;
    pub const IMM: u16 = 0x00;
    pub const MEM: u16 = 0x60;
    pub const LEN: u16 = 0x80;

    pub const ADD: u16 = 0x00;
    pub const SUB: u16 = 0x10;
    pub const MUL: u16 = 0x20;
    pub const DIV: u16 = 0x30;
    pub const OR: u16 = 0x40;
    pub const AND: u16 = 0x50;
    pub const LSH: u16 = 0x60;
    pub const RSH: u16 = 0x70;
    pub const NEG: u16 = 0x80;
    pub const MOD: u16 = 0x90;
    pub const XOR: u16 = 0xa0;

    pub const JA: u16 = 0x00;
    pub const JEQ: u16 = 0x10;
    pub const JGT: u16 = 0x20;
    pub const JGE: u16 = 0x30;
    pub const JSET: u16 = 0x40;

    pub const K: u16 = 0x00;
    pub const X: u16 = 0x08;
    pub const A: u16 = 0x10;

    pub const TAX: u16 = 0x00;
    pub const TXA: u16 = 0x80;
}

/// The architecture word a filter of the guest's sees for a call of `processor`'s own (the
/// kernel's `AUDIT_ARCH_X86_64` and `AUDIT_ARCH_AARCH64`).
pub const fn arch_word(processor: Processor) -> u32 {
    match processor {
        Processor::X86_64 => 0xc000_003e,
        Processor::Arm64 => 0xc000_00b7,
    }
}

/// What a filter's verdict lets a call do: the top 16 bits of the word a seccomp filter returns
/// that allow it to run as it is.
pub const VERDICT_ALLOW: u32 = 0x7fff_0000;
/// The top bits of a verdict, which say what it is; the low bits are its data.
pub const VERDICT_ACTION: u32 = 0xffff_0000;

/// The most paths [`always_allows`] follows before it gives up and says no.
const PATHS: usize = 4096;

/// Whether a seccomp filter of the guest's lets call `number` of `processor` run as it is,
/// whatever its arguments and wherever it is made from. A filter that looks at more than the
/// call's number and the architecture for this call, or does anything this cannot follow, is
/// taken as one that might not. Only then may the host's kernel carry out the call without the
/// guest's kernel running the filter.
pub fn always_allows(program: &[Instruction], processor: Processor, number: u32) -> bool {
    #[derive(Clone, Copy)]
    struct State {
        at: usize,
        a: Option<u32>,
        x: Option<u32>,
        memory: [Option<u32>; 16],
    }
    let arch = arch_word(processor);
    let mut paths = vec![State {
        at: 0,
        a: Some(0),
        x: Some(0),
        memory: [Some(0); 16],
    }];
    let mut followed = 0;
    while let Some(mut state) = paths.pop() {
        followed += 1;
        if followed > PATHS {
            return false;
        }
        loop {
            let Some(instruction) = program.get(state.at) else {
                return false;
            };
            let code = instruction.code;
            let k = instruction.k;
            state.at += 1;
            match code & 0x07 {
                bpf::LD | bpf::LDX => {
                    let value = match code & 0xe0 {
                        bpf::ABS if code & 0x18 == bpf::W => match k {
                            0 => Some(number),
                            4 => Some(arch),
                            // Where the call is made from, and its arguments: anything.
                            8..=63 if k % 4 == 0 => None,
                            _ => return false,
                        },
                        bpf::IMM => Some(k),
                        bpf::MEM if k < 16 => state.memory[k as usize],
                        // The length of what a seccomp filter reads.
                        bpf::LEN => Some(64),
                        _ => return false,
                    };
                    if code & 0x07 == bpf::LD {
                        state.a = value;
                    } else {
                        state.x = value;
                    }
                }
                bpf::ST | bpf::STX if k < 16 => {
                    state.memory[k as usize] = if code & 0x07 == bpf::ST {
                        state.a
                    } else {
                        state.x
                    };
                }
                bpf::ALU => {
                    let operand = if code & bpf::X != 0 { state.x } else { Some(k) };
                    let op = code & 0xf0;
                    state.a = match (state.a, operand) {
                        (Some(a), _) if op == bpf::NEG => Some(a.wrapping_neg()),
                        (Some(a), Some(b)) => match op {
                            bpf::ADD => Some(a.wrapping_add(b)),
                            bpf::SUB => Some(a.wrapping_sub(b)),
                            bpf::MUL => Some(a.wrapping_mul(b)),
                            bpf::DIV | bpf::MOD if b == 0 => return false,
                            bpf::DIV => Some(a / b),
                            bpf::MOD => Some(a % b),
                            bpf::OR => Some(a | b),
                            bpf::AND => Some(a & b),
                            bpf::XOR => Some(a ^ b),
                            bpf::LSH => Some(a.checked_shl(b).unwrap_or(0)),
                            bpf::RSH => Some(a.checked_shr(b).unwrap_or(0)),
                            _ => return false,
                        },
                        _ => None,
                    };
                }
                bpf::JMP => {
                    let op = code & 0xf0;
                    if op == bpf::JA {
                        state.at += k as usize;
                        continue;
                    }
                    let operand = if code & bpf::X != 0 { state.x } else { Some(k) };
                    let taken = match (state.a, operand) {
                        (Some(a), Some(b)) => Some(match op {
                            bpf::JEQ => a == b,
                            bpf::JGT => a > b,
                            bpf::JGE => a >= b,
                            bpf::JSET => a & b != 0,
                            _ => return false,
                        }),
                        _ => None,
                    };
                    let (yes, no) = (
                        state.at + instruction.jt as usize,
                        state.at + instruction.jf as usize,
                    );
                    match taken {
                        Some(true) => state.at = yes,
                        Some(false) => state.at = no,
                        // It depends on what may be anything: both ways have to allow.
                        None => {
                            paths.push(State { at: no, ..state });
                            state.at = yes;
                        }
                    }
                }
                bpf::RET => {
                    let verdict = match code & 0x18 {
                        bpf::K => Some(k),
                        bpf::A => state.a,
                        _ => return false,
                    };
                    match verdict {
                        Some(verdict) if verdict & VERDICT_ACTION == VERDICT_ALLOW => break,
                        _ => return false,
                    }
                }
                bpf::MISC => match code & 0xf8 {
                    bpf::TAX => state.x = state.a,
                    bpf::TXA => state.a = state.x,
                    _ => return false,
                },
                _ => return false,
            }
        }
    }
    true
}

/// The calls of the list a seccomp filter of the guest's might not allow: they go to the guest's
/// kernel on the threads the filter is for.
pub fn narrowed_by(program: &[Instruction], list: &List, processor: Processor) -> Narrowed {
    let mut narrowed = Narrowed::NONE;
    for entry in &list.entries {
        if let Some(number) = entry.numbers[processor.column()] {
            if !always_allows(program, processor, number) {
                narrowed.add(u64::from(number));
            }
        }
    }
    narrowed
}
