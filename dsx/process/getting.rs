//! How far it is with what a guest's start still gets of its system, for who tells the user.

use std::time::{Duration, Instant};

/// What of a guest's system is still on its way to this computer as the guest starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Getting {
    /// How many bytes of the disk are still to come. None while that is not known.
    pub left: Option<u64>,
    /// How many seconds that takes at the pace so far. None while no pace is known.
    pub seconds: Option<u32>,
    /// None of it comes now.
    pub away: Option<Away>,
}

/// Why nothing comes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Away {
    /// The computer has no connection. It goes on by itself with the next one.
    Connection,
    /// The computer has one, and the server does not answer. Nobody says when it does again, so the user has it
    /// tried once more.
    Server,
    /// The host's disk has no room for it. The user makes some, and has it tried once more.
    Room,
}

/// The pace at which something comes, of the last while alone: a connection that became slower is not judged by how
/// it was.
#[derive(Debug, Default)]
pub struct Pace {
    /// When how much was left, the older one first.
    marks: Vec<(Instant, u64)>,
}

/// How long is looked before anything is said, and how far back at the most twice.
const SOON: Duration = Duration::from_secs(2);
const WHILE: Duration = Duration::from_secs(10);

impl Pace {
    /// `left` is left at `now`. How many seconds that takes.
    pub fn at(&mut self, left: u64, now: Instant) -> Option<u32> {
        // More than before: it began anew.
        if self.marks.last().is_none_or(|(_, before)| *before < left) {
            self.marks = vec![(now, left)];
            return None;
        }
        let since = |mark: &(Instant, u64)| now.saturating_duration_since(mark.0);
        if self.marks.last().is_some_and(|mark| since(mark) >= WHILE) {
            self.marks.push((now, left));
            if self.marks.len() > 2 {
                self.marks.remove(0);
            }
        }
        let first = self.marks.first()?;
        let (took, came) = (since(first), first.1 - left);
        if took < SOON || came == 0 {
            return None;
        }
        let seconds = left as f64 * took.as_secs_f64() / came as f64;
        Some(seconds.ceil().min(f64::from(u32::MAX)) as u32)
    }

    /// Nothing comes for a while, which says nothing of the pace after it.
    pub fn rests(&mut self) {
        self.marks.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn x_fr37_the_time_that_is_left_follows_the_pace_of_the_last_while() {
        let began = Instant::now();
        let at = |seconds: u64| began + Duration::from_secs(seconds);
        let mut pace = Pace::default();
        assert_eq!(pace.at(1000, at(0)), None);
        assert_eq!(pace.at(990, at(1)), None, "too soon to say");
        assert_eq!(pace.at(900, at(10)), Some(90));
        // Ten times as slow from now on, which counts more and more.
        assert_eq!(pace.at(899, at(11)), Some(98));
        for second in 12..=40 {
            pace.at(888 - (second - 11), at(second));
        }
        assert_eq!(pace.at(858, at(41)), Some(858));
        pace.rests();
        assert_eq!(pace.at(500, at(100)), None);
        assert_eq!(pace.at(500, at(110)), None, "nothing came");
        // It begins anew.
        assert_eq!(pace.at(2000, at(111)), None);
        assert_eq!(pace.at(0, at(121)), Some(0));
    }
}
