//! Which processes' own memory the host is asked to put away once the guest rests.
//!
//! What a process at rest does not touch stays in the computer's memory for as long as the host has
//! enough of it. Asked to, a host packs such pages, and a page is there again when the process
//! touches it.
//!
//! Each process that may go goes whole. What that costs follows from what the guest did and needs no
//! limit of its own: a page that went and is not touched is not there to go again, so all that goes at one
//! rest was touched since the rest before. The host has its own way with a page that is wanted back soon:
//! it is still in memory for some seconds, and is neither packed nor written by then.
//!
//! A process that will run again soon is left alone, by what is known and not by a guess at how long:
//!
//! - The guest has to rest. While it still goes on with something, as Android does between turning its
//!   screen off and dozing, nothing goes ([`Quiet`]).
//! - The user must not see, hear or wait for the process ([`may_go`]). Those that carry the sound of all
//!   others keep what they have from the first sound that plays or is recorded until the last one's stream
//!   is let go, which the guest does some seconds after it fell silent. A sound that begins as one of them
//!   is at it ends it there.
//! - Where the guest says nothing of its processes, the process must not have run since the rest before.
//! - An app that the user opens ends it at once, wherever it is.

#[cfg(doc)]
use crate::orders::Quiet;
use crate::priority::State;
use dsx_syscall::channel::Rests;
use std::collections::BTreeSet;
use std::fmt;

/// What is known of a process as the guest comes to rest.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Known {
    /// The guest's own manager of its programs says what it is to the user.
    Said(State),
    /// Nobody says it in this guest, whose programs are all alike: whether it ran since the rest before
    /// this one. Such a guest comes to rest when no window of it is open and no terminal.
    Ran(bool),
}

/// Whether the memory of such a process may go. While the guest `sounds`, that of no app does, whichever of
/// them is heard, and in a guest that does not tell them apart that of no process. That of what carries the
/// sound does not while a stream is `in_use`, which one that is heard is too, and one that records.
pub(crate) fn may_go(known: Known, sounds: bool, in_use: bool) -> bool {
    match known {
        Known::Said(State::Sound) => !in_use,
        Known::Said(State::Front | State::Noticed) => false,
        Known::Said(State::Unseen) => true,
        Known::Said(State::Background | State::Away | State::Cached) => !sounds,
        Known::Ran(ran) => !ran && !sounds,
    }
}

/// What a process that is `said` to be that to the user gives up by itself after each wake, until the user works
/// with it. What it touched goes too where all of its memory may go now, whatever is heard later. The exception is what
/// carries the sound: a stream may begin while the guest rests, and what the host put away then is not to be late for
/// it, and what the user notices although they see no window.
///
/// A guest that does not tell its processes apart has servers among them, which somebody may call while nobody looks
/// at it. One that `serves` keeps everything for as long as while the user works. In a guest that does tell them
/// apart the processes serve each other, and who rests is known.
pub(crate) fn rests(said: Option<State>, serves: bool, sounds: bool) -> Rests {
    match said {
        None if serves => Rests::Not,
        None if sounds => Rests::Compartment,
        None => Rests::Memory,
        Some(State::Noticed) => Rests::Not,
        Some(State::Sound) => Rests::Compartment,
        Some(state) if may_go(Known::Said(state), sounds, sounds) => Rests::Memory,
        Some(_) => Rests::Compartment,
    }
}

/// What went at one rest, and what it came to since the guest started: a host may pack a page or write
/// it to its disk, and does not say which it did, so this is the most that it wrote.
#[derive(Default)]
pub(crate) struct Tally {
    /// The processes all of whose memory went at a rest before.
    whole: BTreeSet<u64>,
    processes: usize,
    bytes: u64,
    again: u64,
    /// At all rests.
    ever: u64,
    ever_again: u64,
}

impl Tally {
    /// A rest begins, with these processes there, in order.
    pub(crate) fn begins(&mut self, there: impl Iterator<Item = u64>) {
        let there: BTreeSet<u64> = there.collect();
        self.whole.retain(|number| there.contains(number));
        (self.processes, self.bytes, self.again) = (0, 0, 0);
    }

    /// `bytes` of process `number` went, which was all that it had there if `whole`.
    pub(crate) fn went(&mut self, number: u64, bytes: u64, whole: bool) {
        self.processes += usize::from(bytes != 0);
        self.bytes += bytes;
        self.ever += bytes;
        if self.whole.contains(&number) {
            self.again += bytes;
            self.ever_again += bytes;
        }
        if whole {
            self.whole.insert(number);
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.bytes == 0
    }
}

impl fmt::Display for Tally {
    fn fmt(&self, to: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            to,
            "{} KiB of {} processes at rest were put away, {} KiB of it touched since all of theirs went; \
             since the start {} KiB, {} KiB of it touched again",
            self.bytes >> 10,
            self.processes,
            self.again >> 10,
            self.ever >> 10,
            self.ever_again >> 10
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nfr1_what_the_user_sees_or_hears_keeps_its_memory() {
        for (sounds, in_use) in [(false, false), (false, true), (true, true)] {
            let goes = |known| may_go(known, sounds, in_use);
            assert!(!goes(Known::Said(State::Front)));
            assert!(!goes(Known::Said(State::Noticed)));
            assert!(goes(Known::Said(State::Unseen)));
            assert_eq!(goes(Known::Said(State::Background)), !sounds);
            assert_eq!(goes(Known::Said(State::Cached)), !sounds);
            assert_eq!(goes(Known::Said(State::Away)), !sounds);
            assert!(!goes(Known::Ran(true)));
            assert_eq!(goes(Known::Ran(false)), !sounds);
        }
    }

    #[test]
    fn nfr1_what_carries_the_sound_keeps_its_memory_while_any_plays_or_is_recorded() {
        let sound = Known::Said(State::Sound);
        assert!(may_go(sound, false, false));
        assert!(!may_go(sound, true, true), "music with the screen off");
        assert!(
            !may_go(sound, false, true),
            "a recording, or a stream that is paused"
        );
    }

    #[test]
    fn x_nfr5_what_a_wake_touched_goes_by_itself_but_never_what_carries_the_sound() {
        for sounds in [false, true] {
            for state in [State::Sound, State::Front] {
                let gives = rests(Some(state), false, sounds);
                assert_eq!(gives, Rests::Compartment, "{state:?}");
            }
            assert_eq!(rests(Some(State::Noticed), false, sounds), Rests::Not);
            // A part of Android's that others call.
            assert_eq!(rests(Some(State::Unseen), true, sounds), Rests::Memory);
        }
        for state in [State::Background, State::Away, State::Cached] {
            let gives = |sounds| rests(Some(state), false, sounds);
            assert_eq!(gives(false), Rests::Memory, "{state:?}");
            assert_eq!(gives(true), Rests::Compartment, "{state:?}");
        }
    }

    #[test]
    fn x_nfr5_a_server_is_as_ready_while_nobody_looks_as_while_somebody_does() {
        for sounds in [false, true] {
            assert_eq!(rests(None, true, sounds), Rests::Not);
        }
        assert_eq!(rests(None, false, false), Rests::Memory);
        assert_eq!(rests(None, false, true), Rests::Compartment);
    }

    #[test]
    fn nfr1_what_is_put_away_says_how_much_of_it_was_touched_again() {
        const KIB: u64 = 1 << 10;
        let mut tally = Tally::default();
        tally.begins([1, 2].into_iter());
        assert!(tally.is_empty());
        tally.went(1, 100 * KIB, true);
        // An app was opened as this one was at it, so what goes of it next never went before.
        tally.went(2, 30 * KIB, false);
        assert_eq!(
            tally.to_string(),
            "130 KiB of 2 processes at rest were put away, 0 KiB of it touched since all of theirs went; \
             since the start 130 KiB, 0 KiB of it touched again"
        );
        tally.begins([1, 2].into_iter());
        tally.went(1, 8 * KIB, true);
        tally.went(2, 50 * KIB, true);
        assert_eq!(
            tally.to_string(),
            "58 KiB of 2 processes at rest were put away, 8 KiB of it touched since all of theirs went; \
             since the start 188 KiB, 8 KiB of it touched again"
        );
        // The number is another process's by now, as far as anybody knows.
        tally.begins([2].into_iter());
        tally.begins([1, 2].into_iter());
        tally.went(1, 5 * KIB, true);
        tally.went(2, 0, true);
        assert!(tally.to_string().starts_with("5 KiB of 1 processes"));
        assert!(tally
            .to_string()
            .ends_with("193 KiB, 8 KiB of it touched again"));
    }
}
