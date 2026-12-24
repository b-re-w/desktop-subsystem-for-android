//! A host thread that runs as a guest thread, for the tests: with the first filter, on pages that are
//! mapped for it before it begins, as a guest process's are.

use dsx_syscall::channel::Channel;
use dsx_syscall::pass::{self, List, Processor};
use dsx_syscall::trap::{self, CODE_AT, SIGNAL_STACK};
use std::os::unix::thread::JoinHandleExt;

/// Where the thread's channel and its signal stack are.
pub const CHANNEL_AT: u64 = 0x38ff_f000;
pub const SIGNAL_STACK_AT: u64 = CHANNEL_AT + 4096;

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

impl GuestThread {
    /// Has a new host thread take the first filter and run as the guest thread of `channel`, whose
    /// other end stays the caller's. The process's trap is made.
    pub fn begin(channel: &Channel) -> Self {
        let file = channel.handles()[0] as libc::c_int;
        let both = libc::PROT_READ | libc::PROT_WRITE;
        map(CHANNEL_AT, 4096, both, file, 0);
        map(SIGNAL_STACK_AT, SIGNAL_STACK, both, -1, 0);
        if let Some(code) = CODE_AT {
            let run = libc::PROT_READ | libc::PROT_EXEC;
            map(SIGNAL_STACK_AT + code, 4096, run, file, 4096);
            map(SIGNAL_STACK_AT + code + 4096, 4096, both, file, 4096);
        }
        let own_from = trap::own_descriptors().unwrap();
        let program = pass::filter(&List::first(), Processor::this().unwrap(), own_from).unwrap();
        let (say, told) = std::sync::mpsc::channel();
        let thread = std::thread::spawn(move || {
            // SAFETY: plain call.
            say.send(unsafe { libc::gettid() }).unwrap();
            pass::install(&program, false).unwrap();
            // SAFETY: the pages were mapped above for this thread alone, and nobody waits for it to
            // come back.
            unsafe { trap::live(Channel::mapped(CHANNEL_AT, Channel::SPIN), SIGNAL_STACK_AT) }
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
