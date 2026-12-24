//! Where everything of a guest process's host process is, on a host whose guest processes run
//! with no compartment: inside the host's own pages that the guest's kernel sets aside in the
//! process's memory map (`[host]`), one run for the process and one for each of its threads.
//! Every other address of the process is the guest's, so nothing of the host may be anywhere
//! else, not even for a moment while the guest's code runs.
//!
//! Both sides read the same layout: the kernel's process to say how many pages the runs take
//! and to find the process's room for its own pages ([`Layout::room`]), and the host process to
//! put itself there. The process's run, from its start:
//!
//! | Part | Bytes | What |
//! |---|---|---|
//! | image | the program's segments | the host process's own program, moved here from wherever the host loaded it |
//! | stack | [`STACK`] | the stack of the process's first thread, which waits on the control channel |
//! | descriptors | [`DESCRIPTORS_LEN`] | the table of passed descriptors, which the kernel's process writes |
//! | control | [`CHANNEL`] | the control channel |
//! | queue | [`QUEUE_PAGES`] pages | the queue of address space changes, mapped from the pool |
//! | room | `Room::len_for(pool)` | the address space's scratch area and its shelf |
//! | heap | [`HEAP`] | the C library's memory, and whatever the host's kernel places where the process names no address |
//! | clock | [`CLOCK`] | the host's own function for the time, with the pages it reads, at the end; the guest's code calls it |
//!
//! A thread's run: its channel ([`CHANNEL`]), its handler's stack ([`SIGNAL_STACK`]) and the stack of
//! the host thread itself ([`THREAD_STACK`]).
//!
//! Pages are addresses only until something is written there: what the layout sets aside costs
//! the host page tables for what is used and no memory for the rest.
//!
//! This file names no host's interface.

use dsx_syscall::pass::{CHANNEL_LEN, DESCRIPTORS_LEN, HOST_THREAD_PAGES};

/// The size of a page of the host, in bytes.
pub const PAGE: u64 = 4096;

/// The stack of the process's first thread: what a program's main thread has on most hosts.
pub const STACK: u64 = 8 << 20;

/// The most pages a queue of changes has: the guest's kernel makes one of at most four
/// (`HOSTED_QUEUE_ORDER` 2).
pub const QUEUE_PAGES: u64 = 4;

/// The room for the host process's own memory that is not the address space's: the C library's
/// and Rust's, and the bookkeeping of the address space, which grows with how many runs of
/// pages the guest maps (a few dozen bytes each; a process with every mapping Linux allows,
/// 65530, needs a few MiB). The process stops with an error when it is full, as it does when
/// the host refuses it memory.
pub const HEAP: u64 = 256 << 20;

/// The room for the pages of the host's own function for the time: more than any host's take.
pub const CLOCK: u64 = 16 * PAGE;

/// A channel's memory: the control's, and that of each guest thread.
pub const CHANNEL: u64 = up(CHANNEL_LEN as u64);

/// A guest thread's handler's stack, which the trap runs on.
pub const SIGNAL_STACK: u64 = HOST_THREAD_PAGES * PAGE;

/// The stack of a guest thread's host thread: it only enters the trap, so a little more than the
/// C library's least, with its own thread data at the top.
pub const THREAD_STACK: u64 = 32 * PAGE;

/// How many pages of the host each guest thread has: its channel's, then its handler's stack,
/// then its host thread's stack.
pub const THREAD_PAGES: u64 = (CHANNEL + SIGNAL_STACK + THREAD_STACK) / PAGE;

/// What the host process's C library is told in its environment, by name and value: to register
/// no restartable sequence area (glibc's setting; another C library registers none). The host's
/// kernel writes to a registered area each time its thread runs again after a wait. The area of
/// the program as the host started it is gone once the program has moved, and the host's kernel
/// would end the process when the thread wakes next.
pub const NO_SEQUENCES: (&str, &str) = ("GLIBC_TUNABLES", "glibc.pthread.rseq=0");

/// Where each part of a thread's run is, from the run's start.
pub const THREAD_CHANNEL: u64 = 0;
pub const THREAD_SIGNAL_STACK: u64 = CHANNEL;
pub const THREAD_STACK_AT: u64 = THREAD_SIGNAL_STACK + SIGNAL_STACK;

/// The parts of the process's run, each as its distance in bytes from the run's start.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Layout {
    pub stack: u64,
    pub descriptors: u64,
    pub control: u64,
    pub queue: u64,
    pub room: u64,
    pub heap: u64,
    pub clock: u64,
    /// The whole run, in bytes.
    pub len: u64,
}

impl Layout {
    /// The layout for a program whose segments take `image` bytes from its first, and a room
    /// of `room_len` bytes (`Room::len_for` of the pool's length).
    pub fn new(image: u64, room_len: u64) -> Self {
        let stack = up(image);
        let descriptors = stack + STACK;
        let control = descriptors + up(DESCRIPTORS_LEN as u64);
        let queue = control + CHANNEL;
        let room = queue + QUEUE_PAGES * PAGE;
        let heap = room + up(room_len);
        Self {
            stack,
            descriptors,
            control,
            queue,
            room,
            heap,
            clock: heap + HEAP,
            len: heap + HEAP + CLOCK,
        }
    }

    /// How many pages the run takes.
    pub fn pages(&self) -> u64 {
        self.len / PAGE
    }
}

/// `bytes`, rounded up to whole pages.
pub const fn up(bytes: u64) -> u64 {
    bytes.div_ceil(PAGE) * PAGE
}

/// What a program's segments take, by their ELF program headers: from the first byte of the
/// first segment, which a position-independent program has at 0, to the end of the last. `None`
/// when `headers` is not a 64-bit little-endian ELF file's start, or names no segment.
pub fn image_len(headers: &[u8]) -> Option<u64> {
    let word = |at: usize, len: usize| -> Option<u64> {
        let bytes = headers.get(at..at + len)?;
        let mut value = [0u8; 8];
        value[..len].copy_from_slice(bytes);
        Some(u64::from_le_bytes(value))
    };
    if headers.get(..6)? != b"\x7fELF\x02\x01" {
        return None;
    }
    let (phoff, phentsize, phnum) = (word(32, 8)?, word(54, 2)?, word(56, 2)?);
    let mut end = 0;
    for index in 0..phnum {
        let at = usize::try_from(phoff + index * phentsize).ok()?;
        // PT_LOAD
        if word(at, 4)? == 1 {
            end = end.max(word(at + 16, 8)? + word(at + 40, 8)?);
        }
    }
    (end != 0).then(|| up(end))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fr49_the_parts_of_the_hosts_run_follow_each_other_in_whole_pages() {
        let layout = Layout::new(5000, 3 * PAGE + 1);
        assert_eq!(layout.stack, 2 * PAGE);
        assert_eq!(layout.descriptors, layout.stack + STACK);
        assert!(layout.control >= layout.descriptors + DESCRIPTORS_LEN as u64);
        // A channel is mapped whole: what is behind it would be gone.
        assert_eq!(layout.queue, layout.control + up(CHANNEL_LEN as u64));
        assert_eq!(layout.room, layout.queue + QUEUE_PAGES * PAGE);
        assert_eq!(layout.heap, layout.room + 4 * PAGE);
        assert_eq!(layout.clock, layout.heap + HEAP);
        assert_eq!(layout.len, layout.clock + CLOCK);
        assert_eq!(layout.len % PAGE, 0);
    }

    #[test]
    fn fr49_the_parts_of_a_threads_run_follow_each_other_in_whole_pages() {
        let channel_ends = THREAD_CHANNEL + up(CHANNEL_LEN as u64);
        assert_eq!(THREAD_SIGNAL_STACK, channel_ends);
        assert_eq!(THREAD_STACK_AT, THREAD_SIGNAL_STACK + SIGNAL_STACK);
        assert_eq!(THREAD_PAGES * PAGE, THREAD_STACK_AT + THREAD_STACK);
    }

    #[test]
    fn fr49_a_programs_segments_are_measured_from_its_headers() {
        let mut headers = vec![0u8; 64 + 2 * 56];
        headers[..6].copy_from_slice(b"\x7fELF\x02\x01");
        headers[32..40].copy_from_slice(&64u64.to_le_bytes());
        headers[54..56].copy_from_slice(&56u16.to_le_bytes());
        headers[56..58].copy_from_slice(&2u16.to_le_bytes());
        // Two loads, the second ending at 0x5123.
        for (index, (vaddr, memsz)) in [(0u64, 0x1000u64), (0x5000, 0x123)].iter().enumerate() {
            let at = 64 + index * 56;
            headers[at..at + 4].copy_from_slice(&1u32.to_le_bytes());
            headers[at + 16..at + 24].copy_from_slice(&vaddr.to_le_bytes());
            headers[at + 40..at + 48].copy_from_slice(&memsz.to_le_bytes());
        }
        assert_eq!(image_len(&headers), Some(0x6000));
        assert_eq!(image_len(b"MZ"), None);
    }
}
