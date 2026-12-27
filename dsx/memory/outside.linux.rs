//! Changes that the kernel's process makes in a guest process's private memory by itself, with no
//! thread of that process: it puts a page where there is none, moves one away, and takes and gives back
//! the right to write to the pages that are there.
//!
//! The host has one object for that, a `userfaultfd`. A process makes it for its own memory, and
//! whoever has the descriptor changes that memory from then on, wherever it is. So the guest process
//! makes it before any of the guest's code runs and gives it away ([`offer`]), and the kernel's process
//! alone has it ([`Outside`]). None is ever in reach of the guest's code: that could put pages where the
//! guest's kernel has none, and write where it may not.
//!
//! In the pages that are looked after ([`Outside::look_after`]) a touch of a page that is not there, and
//! a write to one that may not be written, is a signal (`SIGBUS`) for the thread that did it, with the
//! address and what was tried, as a touch of memory with no access is. Nobody reads the descriptor and
//! no thread waits in the host's kernel. When the host's kernel itself touches such a page for a call,
//! the call fails (`EFAULT`).
//!
//! It needs no rights since Linux 5.11, where a process may say that the faults of its own code are all
//! it is for (`UFFD_USER_MODE_ONLY`), whatever `vm.unprivileged_userfaultfd` says. ARM64 has the right to
//! write from Linux 6.10 on ([`Outside::protects`]). A host may have none at all: a kernel built without
//! it, or a container that refuses the call.

use std::io::{Error, ErrorKind, Result};
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, FromRawFd, OwnedFd, RawFd};

/// `UFFD_USER_MODE_ONLY`: a fault of the host's kernel is never told, so that it waits for nobody.
pub const USER_MODE_ONLY: libc::c_int = 1;

/// The version of the host's interface (`UFFD_API`), and what is asked of it: that a page that may not be
/// written can be told, and that a fault is a signal.
const VERSION: u64 = 0xaa;
const TELLS_WRITES: u64 = 1 << 0;
const SIGNALS: u64 = 1 << 7;
/// What the host says of itself when it moves pages (Linux 6.8 and later), whoever asks.
const MOVES: u64 = 1 << 16;

/// What is looked after: pages that are not there, and those that may not be written.
const MISSING: u64 = 1 << 0;
const PROTECTED: u64 = 1 << 1;

const fn request(number: u64, len: usize) -> u64 {
    const READ_AND_WRITE: u64 = 3;
    READ_AND_WRITE << 30 | (len as u64) << 16 | 0xaa << 8 | number
}

const START: u64 = request(0x3f, size_of::<[u64; 3]>());
const REGISTER: u64 = request(0x00, size_of::<[u64; 4]>());
const FORGET: u64 = {
    const READ: u64 = 2;
    READ << 30 | (size_of::<[u64; 2]>() as u64) << 16 | 0xaa << 8 | 0x01
};
const COPY: u64 = request(0x03, size_of::<[u64; 5]>());
const ZEROS: u64 = request(0x04, size_of::<[u64; 4]>());
const MOVE: u64 = request(0x05, size_of::<[u64; 5]>());
const PROTECT: u64 = request(0x06, size_of::<[u64; 3]>());

/// Makes what the calling process's memory is changed by from outside, and finds out what the host does
/// with it. The caller gives the descriptor to the kernel's process and closes it before any of the
/// guest's code runs. An error says that this host has no such thing for it.
pub fn offer() -> Result<Outside> {
    let flags = libc::O_CLOEXEC | USER_MODE_ONLY;
    // SAFETY: plain values; the call only makes a descriptor.
    let made = unsafe { libc::syscall(libc::SYS_userfaultfd, flags) };
    if made < 0 {
        return Err(Error::last_os_error());
    }
    // SAFETY: made just now, and this function's own.
    let memory = unsafe { OwnedFd::from_raw_fd(made as RawFd) };
    // It answers with all that it has.
    let start = |features| {
        let mut asked = [VERSION, features, 0];
        tell(&memory, START, &mut asked).map(|()| asked[1] & MOVES != 0)
    };
    let (protects, moves) = match start(SIGNALS | TELLS_WRITES) {
        Ok(moves) => (true, moves),
        // The processor's page tables have no such thing in this kernel.
        Err(error) if error.raw_os_error() == Some(libc::EINVAL) => (false, start(SIGNALS)?),
        Err(error) => return Err(error),
    };
    Ok(Outside {
        memory,
        protects,
        moves,
    })
}

/// The private memory of another process, to be changed from here.
pub struct Outside {
    memory: OwnedFd,
    protects: bool,
    moves: bool,
}

impl Outside {
    /// For the memory of the process that made `memory` and found out what it `protects` ([`offer`]),
    /// and whether it `moves` pages.
    pub fn of(memory: OwnedFd, protects: bool, moves: bool) -> Self {
        Self {
            memory,
            protects,
            moves,
        }
    }

    /// Whether pages can be moved from here ([`Outside::take`]).
    pub fn moves(&self) -> bool {
        self.moves
    }

    /// The descriptor, for the process that made it to give away.
    pub fn descriptor(&self) -> BorrowedFd<'_> {
        self.memory.as_fd()
    }

    /// Whether the right to write can be taken and given back from here.
    pub fn protects(&self) -> bool {
        self.protects
    }

    /// Looks after the pages from `at`, which are private memory with nothing behind it. It holds until
    /// something else is mapped there.
    ///
    /// Pages that are looked after must not be moved within the process: [`Outside::forget`] them first.
    /// The host does not look after them where they come to. When it makes them one mapping there with
    /// what lies beside them, as it does with pages that come back to where they were first, it does not
    /// look after any of that mapping from then on, and says so to nobody.
    pub fn look_after(&self, at: u64, len: u64) -> Result<()> {
        let how = match self.protects {
            true => MISSING | PROTECTED,
            false => MISSING,
        };
        tell(&self.memory, REGISTER, &mut [at, len, how, 0])
    }

    /// Nobody looks after the pages from `at` any more: they are private memory as any other, and those that
    /// could not be written can.
    pub fn forget(&self, at: u64, len: u64) -> Result<()> {
        tell(&self.memory, FORGET, &mut [at, len])
    }

    /// Puts pages of zeros at `at`, where none are. They take no memory until they are written, which
    /// they may be at once: for pages that may only be read, [`Outside::writable`] says so next, and
    /// none of the process's code may run in between.
    pub fn zeros(&self, at: u64, len: u64) -> Result<()> {
        in_parts(len, |done| {
            let mut asked = [at + done, len - done, 0, 0];
            let told = tell(&self.memory, ZEROS, &mut asked);
            (told, asked[3])
        })
    }

    /// Puts pages with `bytes`, which are whole pages, at `at`, where none are. No thread sees them with
    /// anything else, and they may not be written yet unless `write` says so.
    pub fn put(&self, at: u64, bytes: &[u8], write: bool) -> Result<()> {
        if !write && !self.protects {
            return Err(ErrorKind::Unsupported.into());
        }
        let from = bytes.as_ptr() as u64;
        let len = bytes.len() as u64;
        in_parts(len, |done| {
            let mut asked = [
                at + done,
                from + done,
                len - done,
                if write { 0 } else { 1 << 1 },
                0,
            ];
            let told = tell(&self.memory, COPY, &mut asked);
            (told, asked[4])
        })
    }

    /// Moves what is there of the pages from `at` to `to`, where none are and which is looked after too:
    /// whoever touches them finds them gone, wherever it runs. An error leaves some of them where they
    /// were.
    pub fn take(&self, at: u64, to: u64, len: u64) -> Result<()> {
        const HOLES_TOO: u64 = 1 << 1;
        in_parts(len, |done| {
            let mut asked = [to + done, at + done, len - done, HOLES_TOO, 0];
            let told = tell(&self.memory, MOVE, &mut asked);
            (told, asked[4])
        })
    }

    /// Says whether the pages from `at` that are there may be written.
    pub fn writable(&self, at: u64, len: u64, write: bool) -> Result<()> {
        if !self.protects {
            return Err(ErrorKind::Unsupported.into());
        }
        tell(&self.memory, PROTECT, &mut [at, len, u64::from(!write)])
    }
}

/// Has `part` done from so many bytes on until `len` are. It returns what it was told, and the number of
/// bytes that were done, if that says so.
fn in_parts(len: u64, mut part: impl FnMut(u64) -> (Result<()>, u64)) -> Result<()> {
    let mut done = 0;
    while done < len {
        match part(done) {
            (Ok(()), _) => return Ok(()),
            // It stopped on the way, and goes on from there.
            (Err(error), some)
                if error.raw_os_error() == Some(libc::EAGAIN) && (1..len).contains(&some) =>
            {
                done += some;
            }
            (Err(error), _) => return Err(error),
        }
    }
    Ok(())
}

fn tell<const N: usize>(memory: &OwnedFd, what: u64, words: &mut [u64; N]) -> Result<()> {
    // SAFETY: the request's number says as many bytes as `words` has, which live for the call. What it
    // changes is another process's memory.
    match unsafe { libc::ioctl(memory.as_raw_fd(), what as _, words.as_mut_ptr()) } {
        0 => Ok(()),
        _ => Err(Error::last_os_error()),
    }
}
