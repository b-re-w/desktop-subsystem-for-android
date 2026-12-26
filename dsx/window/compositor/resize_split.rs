//! Where the time goes while a window takes a new size, for the resize trace.
//!
//! A window takes the size of a frame inside one call of its thread, which shows the frame,
//! waits for the desktop's compositor and brings the title bar to the new width before it
//! returns. Nothing else of the window happens meanwhile: no pointer move is read and no next
//! frame is taken. [`begin`] opens the measurement around that call, [`timed`] adds what each
//! part of it took, and [`Open::end`] gives the line's detail.
//!
//! With no measurement open on the thread, [`timed`] runs what it is given and reads no clock,
//! so a window whose trace is off pays for a check of one thread local.

use std::cell::Cell;
use std::time::{Duration, Instant};

use dsx_base::resize_trace::millis;

/// The resize trace stage of the line, once for each size a window gives itself.
pub const SPLIT_STAGE: &str = "app.resize_split";

/// A part of the call in which a window takes a size.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Part {
    /// Showing the frame of the new size with the title bar's buttons moved, up to the commit.
    Show,
    /// Waiting until the compositor has taken the commit in.
    CommitWait,
    /// Waiting until the desktop has composed.
    ComposeWait,
    /// Bringing the title bar's band to the new width, with [`Part::CaptionCall`] in it.
    Caption,
    /// The part of [`Part::Caption`] that waits for the window manager to answer.
    CaptionCall,
    /// Telling the accessibility tree where the title bar's buttons are.
    Buttons,
}

const PARTS: usize = 6;

/// What each part took so far.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Split([Duration; PARTS]);

thread_local! {
    static OPEN: Cell<Option<Split>> = const { Cell::new(None) };
}

/// A measurement open on this thread. One opened inside another counts alone; the outer one
/// goes on when it ends.
#[derive(Debug)]
pub struct Open {
    outer: Option<Split>,
    started: Instant,
}

/// Opens a measurement on this thread.
pub fn begin() -> Open {
    Open {
        outer: OPEN.replace(Some(Split::default())),
        started: Instant::now(),
    }
}

/// Runs `work`, and adds what it took to `part` of the measurement open on this thread.
pub fn timed<T>(part: Part, work: impl FnOnce() -> T) -> T {
    if OPEN.get().is_none() {
        return work();
    }
    let started = Instant::now();
    let done = work();
    let took = started.elapsed();
    if let Some(mut split) = OPEN.get() {
        split.0[part as usize] += took;
        OPEN.set(Some(split));
    }
    done
}

impl Open {
    /// Ends the measurement and returns the trace line's detail.
    pub fn end(self) -> String {
        let total = self.started.elapsed();
        detail(OPEN.replace(self.outer).unwrap_or_default(), total)
    }
}

fn detail(split: Split, total: Duration) -> String {
    let of = |part: Part| split.0[part as usize];
    let named = [
        Part::Show,
        Part::CommitWait,
        Part::ComposeWait,
        Part::Caption,
        Part::Buttons,
    ]
    .into_iter()
    .map(of)
    .sum();
    format!(
        "total_ms={} show_ms={} commit_wait_ms={} compose_wait_ms={} caption_ms={} \
         caption_call_ms={} buttons_ms={} other_ms={}",
        millis(total),
        millis(of(Part::Show)),
        millis(of(Part::CommitWait)),
        millis(of(Part::ComposeWait)),
        millis(of(Part::Caption)),
        millis(of(Part::CaptionCall)),
        millis(of(Part::Buttons)),
        millis(total.saturating_sub(named)),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    #[test]
    fn fr4_the_split_of_a_resize_adds_up_to_the_whole_call() {
        // Show, commit wait, compose wait, caption (its call within it), call, buttons.
        let split = Split([ms(2), ms(16), ms(17), ms(40), ms(30), ms(1)]);
        assert_eq!(
            detail(split, ms(80)),
            "total_ms=80.0 show_ms=2.0 commit_wait_ms=16.0 compose_wait_ms=17.0 \
             caption_ms=40.0 caption_call_ms=30.0 buttons_ms=1.0 other_ms=4.0"
        );
    }

    #[test]
    fn fr4_parts_count_only_while_a_measurement_is_open() {
        assert_eq!(timed(Part::Show, || 7), 7);
        assert_eq!(OPEN.get(), None);
        let outer = begin();
        timed(Part::Buttons, || std::thread::sleep(ms(2)));
        let inner = begin();
        assert_eq!(OPEN.get(), Some(Split::default()));
        inner.end();
        let kept = OPEN.get().expect("the outer measurement goes on");
        assert!(kept.0[Part::Buttons as usize] >= ms(2));
        assert_eq!(kept.0[Part::Show as usize], Duration::ZERO);
        outer.end();
        assert_eq!(OPEN.get(), None);
    }
}
