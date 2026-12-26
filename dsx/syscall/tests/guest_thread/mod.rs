//! A host thread that runs as a guest thread, for the tests: with the first filter, on pages that are
//! mapped for it before it begins, as a guest process's are.

use dsx_syscall::channel::Channel;
use dsx_syscall::pass::{self, List, Processor, CHANNEL_LEN};
use dsx_syscall::trap::{self, Waiting, CODE_AT, SIGNAL_STACK};
use std::os::unix::thread::JoinHandleExt;

/// Where the thread's channel and its signal stack are.
pub const CHANNEL_AT: u64 = 0x38ff_f000;
pub const SIGNAL_STACK_AT: u64 = CHANNEL_AT + CHANNEL_LEN as u64;
const LEN: usize = CHANNEL_LEN;

pub struct GuestThread {
    /// Its id, which a kick is sent to.
    #[allow(dead_code)] // Not every test sends one.
    pub id: libc::pid_t,
    thread: libc::pthread_t,
}

fn map(at: u64, len: usize, protection: libc::c_int, file: libc::c_int, from: u64) {
    let shown = if file < 0 {
        libc::MAP_PRIVATE | libc::MAP_ANONYMOUS
    } else {
        libc::MAP_SHARED
    };
    // SAFETY: a new mapping at addresses that are the tests' own.
    let mapped = unsafe {
        libc::mmap(
            at as *mut libc::c_void,
            len,
            protection,
            shown | libc::MAP_FIXED,
            file,
            from as libc::off_t,
        )
    };
    assert_eq!(mapped as u64, at);
}

/// Takes the thread's pages away.
#[allow(dead_code)] // Only a test of a thread's end does.
pub fn unmap() {
    let code = CODE_AT.map_or(0, |code| code as usize + 4096);
    let stack = SIGNAL_STACK.max(code);
    // SAFETY: the pages that `ringing` mapped, which nothing else of the test uses.
    assert_eq!(
        unsafe { libc::munmap(CHANNEL_AT as *mut libc::c_void, LEN + stack) },
        0
    );
}

/// Where a bell is that a guest thread rings: right before the guest's descriptors, and the first that the
/// thread's filter lets a call name.
fn bell_at() -> libc::c_int {
    trap::guests_from().unwrap() as libc::c_int - 1
}

/// A new bell there, in place of one that was.
#[allow(dead_code)] // Not every test rings one.
pub fn new_bell() -> libc::c_int {
    trap::allow_descriptors().unwrap();
    // SAFETY: plain values; the descriptors are this process's, and the first of the two goes again.
    unsafe {
        let made = libc::eventfd(0, libc::EFD_CLOEXEC);
        assert!(made >= 0);
        assert_eq!(libc::dup3(made, bell_at(), libc::O_CLOEXEC), bell_at());
        libc::close(made);
    }
    bell_at()
}

impl GuestThread {
    /// Has a new host thread take the first filter and run as the guest thread of `channel`, whose
    /// other end stays the caller's. The process's trap is made.
    pub fn begin(channel: &Channel) -> Self {
        Self::ringing(channel, None)
    }

    /// As [`GuestThread::begin`], for a thread that has the descriptor `bell` to ring.
    pub fn ringing(channel: &Channel, bell: Option<libc::c_int>) -> Self {
        let file = channel.handles()[0] as libc::c_int;
        let both = libc::PROT_READ | libc::PROT_WRITE;
        map(SIGNAL_STACK_AT, SIGNAL_STACK, both, -1, 0);
        // Where a thread has code of its own, the page to write it is behind the channel's.
        let shown = LEN + if CODE_AT.is_some() { 4096 } else { 0 };
        map(CHANNEL_AT, shown, both, file, 0);
        if let Some(code) = CODE_AT {
            let run = libc::PROT_READ | libc::PROT_EXEC;
            map(SIGNAL_STACK_AT + code, 4096, run, file, LEN as u64);
        }
        let named_from = bell_at() as u32;
        let program = pass::filter(&List::first(), Processor::this().unwrap(), named_from).unwrap();
        let (say, told) = std::sync::mpsc::channel();
        let thread = std::thread::spawn(move || {
            // SAFETY: plain call.
            say.send(unsafe { libc::gettid() }).unwrap();
            pass::install(&program, false).unwrap();
            // SAFETY: the pages were mapped above for this thread alone, nobody waits for it to come
            // back, and the bell stays open.
            unsafe {
                let channel = Channel::mapped(CHANNEL_AT, Channel::SPIN);
                if let Some(bell) = bell {
                    channel.rings(bell as usize);
                }
                trap::live(channel, SIGNAL_STACK_AT)
            }
        });
        Self {
            id: told.recv().unwrap(),
            thread: thread.into_pthread_t(),
        }
    }

    /// Returns once the thread has ended. It ends alone only when its kernel ended it: anything else
    /// ends the process.
    pub fn ended(self) {
        // SAFETY: the thread is this value's, and joined once. The host's kernel says when it is
        // gone, however it ended.
        assert_eq!(
            unsafe { libc::pthread_join(self.thread, std::ptr::null_mut()) },
            0
        );
    }
}

/// Has `ask` look at the guest thread, which waits for `kernel`'s answer, from outside its code.
#[allow(dead_code)] // Not every test looks at one.
pub fn waiting<T>(kernel: &Channel, ask: impl FnOnce(&Waiting) -> T) -> T {
    ask(&Waiting {
        stands: kernel.stands(),
        pages: SIGNAL_STACK_AT..SIGNAL_STACK_AT + SIGNAL_STACK as u64,
        read: &|at, into| {
            // SAFETY: among the pages of the thread, which waits and changes nothing there.
            unsafe { (at as *const u8).copy_to_nonoverlapping(into.as_mut_ptr(), into.len()) };
            true
        },
        write: &|at, bytes| {
            // SAFETY: as above, and nothing refers to them.
            unsafe { (at as *mut u8).copy_from_nonoverlapping(bytes.as_ptr(), bytes.len()) };
            true
        },
    })
}
