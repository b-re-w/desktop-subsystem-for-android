//! What a thread leaves beside a call for the kernel to read.
//!
//! The memory a program gives a call is mostly in pages of its process's own, which the kernel's
//! process reads through the host, at some microseconds each time however few the bytes are. The
//! thread that makes the call has them at hand. For the calls below the kernel reads the same small
//! things every time, so the thread leaves them with the call ([`Channel::leave_inputs`]): the list of
//! places of `readv` and those like it, and of binder's `ioctl` what it says of itself and the first
//! commands it brings.
//!
//! The kernel looks at the program's pages as it does without them, and takes the words only in place
//! of the read. What cannot be had at once is not left: the kernel reads it itself then.

use dsx_syscall::{Call, Channel};

#[cfg(target_arch = "x86_64")]
mod number {
    pub const IOCTL: u64 = 16;
    /// `readv`, `writev`, `preadv`, `pwritev`, `preadv2` and `pwritev2`.
    pub const LISTS: [u64; 6] = [19, 20, 295, 296, 327, 328];
}
#[cfg(target_arch = "aarch64")]
mod number {
    pub const IOCTL: u64 = 29;
    /// `readv`, `writev`, `preadv`, `pwritev`, `preadv2` and `pwritev2`.
    pub const LISTS: [u64; 6] = [65, 66, 69, 70, 286, 287];
}

/// `BINDER_WRITE_READ`: how much there is to write, how much of it was, where it is, and the same
/// three for what is read.
const BINDER: u32 = 0xC030_6201;
const BINDER_WORDS: usize = 12;
/// As many words of binder's commands as a reply and the end of the call before it take.
const COMMANDS: usize = 32;
/// The kernel has room for as many places without asking for memory, and reads all of them at once.
const PLACES: usize = 8;
const PLACE_WORDS: usize = 4;

/// Leaves what `call` is known to read beside it in `channel`. `read` reads words of the process's
/// memory from an address on, and says whether it could.
pub(crate) fn leave(channel: &Channel, call: &Call, read: impl Fn(u64, &mut [u32]) -> bool) {
    let [_, second, third, ..] = call.arguments;
    if call.number == number::IOCTL && second as u32 == BINDER {
        let mut says = [0; BINDER_WORDS];
        if !read(third, &mut says) {
            return;
        }
        let double = |at: usize| u64::from(says[at]) | u64::from(says[at + 1]) << 32;
        let (size, done, at) = (double(0), double(2), double(4));
        let mut commands = [0; COMMANDS];
        let count = (size.saturating_sub(done) / 4).min(COMMANDS as u64) as usize;
        let commands = &mut commands[..count];
        match at.checked_add(done) {
            Some(at) if count != 0 && read(at, commands) => {
                channel.leave_inputs(&[(third, &says), (at, commands)]);
            }
            _ => {
                channel.leave_inputs(&[(third, &says)]);
            }
        }
    } else if number::LISTS.contains(&call.number) && (1..=PLACES as u64).contains(&third) {
        let mut places = [0; PLACES * PLACE_WORDS];
        let places = &mut places[..third as usize * PLACE_WORDS];
        if read(second, places) {
            channel.leave_inputs(&[(second, places)]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    const BASE: u64 = 0x1000;

    /// What `call` leaves of a memory that has `memory` from [`BASE`] on and nothing else.
    fn left(call: Call, memory: &[u32]) -> Channel {
        let channel = Channel::create(Duration::ZERO).unwrap();
        leave(&channel, &call, |at, words| {
            let from = at.checked_sub(BASE).filter(|from| from % 4 == 0);
            let there = from.and_then(|from| memory.get(from as usize / 4..)?.get(..words.len()));
            there.map(|there| words.copy_from_slice(there)).is_some()
        });
        channel
    }

    fn call(number: u64, second: u64, third: u64) -> Call {
        Call {
            number,
            arguments: [3, second, third, 0, 0, 0],
            next: 0,
        }
    }

    fn has(channel: &Channel, at: u64, words: &[u32]) -> bool {
        let mut bytes = vec![0; 4 * words.len()];
        let wanted: Vec<u8> = words.iter().flat_map(|word| word.to_le_bytes()).collect();
        channel.input(at, &mut bytes) == Some(true) && bytes == wanted
    }

    #[test]
    fn nfr1_the_list_of_places_is_left_with_the_call_when_all_of_it_can_be() {
        let memory: Vec<u32> = (1..=64).collect();
        for number in number::LISTS {
            let channel = left(call(number, BASE + 16, 2), &memory);
            assert!(has(&channel, BASE + 16, &memory[4..12]));
        }
        let list = number::LISTS[0];
        let nothing = |call| left(call, &memory).input(BASE, &mut [0; 4]).is_none();
        assert!(nothing(call(list, BASE, 0)));
        assert!(
            nothing(call(list, BASE, 9)),
            "the kernel reads it elsewhere"
        );
        assert!(nothing(call(list, BASE, u64::MAX)));
        assert!(nothing(call(list, BASE + 4 * 62, 1)), "it has no end");
        assert!(nothing(call(list, BASE + 1, 1)));
        assert!(nothing(call(number::IOCTL, 0x5401, BASE)));
    }

    #[test]
    fn nfr1_binders_first_commands_are_left_with_what_it_says_of_itself() {
        let mut memory: Vec<u32> = (0..256).collect();
        let mut binder = |size: u64, done: u64, at: u64| {
            for (to, word) in memory.chunks_mut(2).zip([size, done, at]) {
                to.copy_from_slice(&[word as u32, (word >> 32) as u32]);
            }
            let channel = left(call(number::IOCTL, BINDER.into(), BASE), &memory);
            assert!(has(&channel, BASE, &memory[..BINDER_WORDS]));
            channel
        };
        let at = BASE + 4 * 40;
        let commands: Vec<u32> = (40..120).collect();
        assert!(has(&binder(68, 0, at), at, &commands[..17]));
        assert!(has(&binder(68, 4, at), at + 4, &commands[1..17]));
        assert!(!has(&binder(68, 0, at), at, &commands[..18]));
        assert!(has(&binder(4000, 0, at), at, &commands[..COMMANDS]));
        // Nothing to write, and sizes and places that no program means.
        for (size, done, at) in [(0, 0, at), (4, 8, at), (8, 0, 4), (u64::MAX, 8, u64::MAX)] {
            assert!(!has(&binder(size, done, at), at, &commands[..1]));
        }
    }
}
