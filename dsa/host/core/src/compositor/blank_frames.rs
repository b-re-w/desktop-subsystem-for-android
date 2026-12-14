//! Which watched tasks' newest frame was one colour, as the code that shows the frames finds it.
//!
//! The window manager watches the tasks that outlived its restart for frames that stay one
//! colour ([`super::blank_windows::BlankWatch`]). Only what shows the frames can look at them,
//! and it looks only at the watched tasks, so the others cost nothing. [`BlankFrames`] is what
//! the two share: which tasks are watched, whether the newest frame of each was one colour,
//! and what is told when that changes, so the window manager looks then rather than on a
//! timer.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

/// What is told when a watched task's frames turn one colour or stop being so.
pub type BlankChanged = Arc<dyn Fn() + Send + Sync>;

/// The watched tasks and what their newest frame showed.
pub struct BlankFrames {
    watched: BTreeSet<i32>,
    blank: BTreeMap<i32, bool>,
    changed: Option<BlankChanged>,
}

impl Default for BlankFrames {
    fn default() -> BlankFrames {
        BlankFrames::new()
    }
}

impl BlankFrames {
    /// No task is watched.
    pub const fn new() -> BlankFrames {
        BlankFrames {
            watched: BTreeSet::new(),
            blank: BTreeMap::new(),
            changed: None,
        }
    }

    /// The tasks whose frames are looked at from now on, and what is told when one of them
    /// turns one colour or stops being so. None ends the watch, and nothing is told.
    pub fn watch(&mut self, tasks: &[i32], changed: BlankChanged) {
        self.changed = (!tasks.is_empty()).then_some(changed);
        self.watched = tasks.iter().copied().collect();
        let watched = &self.watched;
        self.blank.retain(|task_id, _| watched.contains(task_id));
    }

    /// Whether the frames of `task_id` are looked at.
    pub fn is_watched(&self, task_id: i32) -> bool {
        self.watched.contains(&task_id)
    }

    /// Whether the newest frame of each watched task was one colour, for the tasks that have
    /// had one.
    pub fn frames(&self) -> Vec<(i32, bool)> {
        self.blank
            .iter()
            .map(|(task, blank)| (*task, *blank))
            .collect()
    }

    /// The newest frame of `task_id` was one colour (`blank`) or not. Returns what is to be
    /// told when that changed what was known, which the caller calls once it has let go of
    /// this, since the window manager reads the frames when it looks.
    pub fn note(&mut self, task_id: i32, blank: bool) -> Option<BlankChanged> {
        let before = self.blank.insert(task_id, blank);
        (before != Some(blank))
            .then(|| self.changed.clone())
            .flatten()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn counter() -> (Arc<AtomicUsize>, BlankChanged) {
        let told = Arc::new(AtomicUsize::new(0));
        let ring = Arc::clone(&told);
        (
            told,
            Arc::new(move || {
                ring.fetch_add(1, Ordering::SeqCst);
            }),
        )
    }

    #[test]
    fn nfr5_only_a_change_of_a_watched_tasks_frames_wakes_the_window_manager() {
        let mut frames = BlankFrames::new();
        let (told, changed) = counter();
        frames.watch(&[7], changed);
        assert!(frames.is_watched(7));
        assert!(!frames.is_watched(8));
        // The first frame is news, the same again is not, a drawn one is.
        frames.note(7, true).expect("told")();
        assert!(frames.note(7, true).is_none());
        frames.note(7, false).expect("told")();
        assert_eq!(told.load(Ordering::SeqCst), 2);
        assert_eq!(frames.frames(), vec![(7, false)]);
    }

    #[test]
    fn nfr3_a_watch_of_no_task_tells_nothing_and_forgets_the_others() {
        let mut frames = BlankFrames::new();
        let (told, changed) = counter();
        frames.watch(&[7, 9], Arc::clone(&changed));
        frames.note(7, true);
        frames.note(9, true);
        frames.watch(&[9], Arc::clone(&changed));
        assert_eq!(frames.frames(), vec![(9, true)]);
        frames.watch(&[], changed);
        assert!(frames.frames().is_empty());
        assert!(frames.note(9, false).is_none());
        assert_eq!(told.load(Ordering::SeqCst), 0);
    }
}
