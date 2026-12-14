//! Which task windows the user cannot see although they are open and not minimized, as their
//! window hosts say.
//!
//! On a Mac each window is told by AppKit when it becomes wholly covered or is on another
//! Space, and when it can be seen again (its occlusion state); the window manager has no such
//! word of another program's window. So each window host says it of its own windows
//! (`WindowCovered`), and [`Covers`] keeps what they said for the manager, which looks when it
//! is told something changed.

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};

use dsa_host_core::compositor::window_hosts::HostId;

/// What is told when which windows are covered may have changed.
pub type CoversChanged = Arc<dyn Fn() + Send + Sync>;

#[derive(Default)]
struct State {
    /// The windows their window host said are covered, with that window host.
    covered: BTreeSet<(HostId, i32)>,
    /// Told of each change while the manager hears them.
    changed: Option<CoversChanged>,
}

/// The windows the window hosts said are covered.
#[derive(Default)]
pub struct Covers {
    state: Mutex<State>,
}

impl Covers {
    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The manager hears each change from now on through `changed`; `None` ends that. What
    /// the window hosts say is kept either way.
    pub fn listen(&self, changed: Option<CoversChanged>) {
        self.lock().changed = changed;
    }

    /// The window host on `host` said `window` is `covered` now, or can be seen.
    pub fn reported(&self, host: HostId, window: i32, covered: bool) {
        let changed = {
            let mut state = self.lock();
            let changed = if covered {
                state.covered.insert((host, window))
            } else {
                state.covered.remove(&(host, window))
            };
            changed.then(|| state.changed.clone()).flatten()
        };
        // Outside the lock: the manager reads the covered windows when it looks.
        if let Some(changed) = changed {
            changed();
        }
    }

    /// The window host on `host` is gone, and its windows with it.
    pub fn host_gone(&self, host: HostId) {
        let changed = {
            let mut state = self.lock();
            let before = state.covered.len();
            state.covered.retain(|(on, _)| *on != host);
            (state.covered.len() != before)
                .then(|| state.changed.clone())
                .flatten()
        };
        if let Some(changed) = changed {
            changed();
        }
    }

    /// The covered windows, each only when the window host that said so shows it
    /// (`shown_by`): a window host may only speak of its own windows.
    pub fn covered(&self, shown_by: impl Fn(i32) -> Option<HostId>) -> BTreeSet<i32> {
        self.lock()
            .covered
            .iter()
            .filter(|(host, window)| shown_by(*window) == Some(*host))
            .map(|(_, window)| *window)
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn counter() -> (Arc<AtomicUsize>, CoversChanged) {
        let told = Arc::new(AtomicUsize::new(0));
        let ring = Arc::clone(&told);
        (
            told,
            Arc::new(move || {
                ring.fetch_add(1, Ordering::SeqCst);
            }),
        )
    }

    const HOST: HostId = HostId(1);
    const OTHER: HostId = HostId(2);

    #[test]
    fn fr10_a_window_its_window_host_says_is_covered_is_covered_until_it_says_otherwise() {
        let covers = Covers::default();
        let on_host = |_: i32| Some(HOST);
        covers.reported(HOST, 7, true);
        assert_eq!(covers.covered(on_host), BTreeSet::from([7]));
        covers.reported(HOST, 7, false);
        assert!(covers.covered(on_host).is_empty());
    }

    #[test]
    fn fr10_only_a_change_wakes_the_manager_and_only_while_it_listens() {
        let covers = Covers::default();
        let (told, changed) = counter();
        // Not heard: kept, and nothing told.
        covers.reported(HOST, 7, true);
        assert_eq!(told.load(Ordering::SeqCst), 0);
        covers.listen(Some(changed));
        covers.reported(HOST, 7, true);
        assert_eq!(
            told.load(Ordering::SeqCst),
            0,
            "the same again is no change"
        );
        covers.reported(HOST, 7, false);
        covers.reported(HOST, 8, true);
        assert_eq!(told.load(Ordering::SeqCst), 2);
        covers.host_gone(HOST);
        assert_eq!(told.load(Ordering::SeqCst), 3);
        covers.host_gone(HOST);
        assert_eq!(told.load(Ordering::SeqCst), 3);
        covers.listen(None);
        covers.reported(HOST, 9, true);
        assert_eq!(told.load(Ordering::SeqCst), 3);
    }

    #[test]
    fn nfr5_a_window_host_cannot_say_another_apps_window_is_covered() {
        let covers = Covers::default();
        // Window 7 is shown by HOST; OTHER says it is covered.
        covers.reported(OTHER, 7, true);
        assert!(covers.covered(|_| Some(HOST)).is_empty());
        // A window no window host shows is not covered either.
        covers.reported(HOST, 8, true);
        assert!(covers.covered(|_| None).is_empty());
    }

    #[test]
    fn fr10_the_windows_of_a_window_host_that_went_are_not_covered() {
        let covers = Covers::default();
        covers.reported(HOST, 7, true);
        covers.reported(OTHER, 8, true);
        covers.host_gone(HOST);
        assert_eq!(covers.covered(|_| Some(OTHER)), BTreeSet::from([8]));
    }
}
