//! The programs of a user that wait for their guest to start, each for an app the user opened.
//!
//! The user may give one of them up while the guest's system is still on its way. The others go on waiting. The start
//! ends only once nobody waits for it any more, and only when it began for such programs alone: somebody who asked for
//! the guest itself has it start whatever becomes of an app.

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard, PoisonError};

#[derive(Debug, Default, Clone, Copy)]
struct Start {
    /// How many wait for it now.
    waiters: usize,
    /// Nobody asked for the guest but for an app.
    is_for_them: bool,
}

/// Who waits, by the user.
#[derive(Debug, Default)]
pub struct Waiters(Mutex<HashMap<String, Start>>);

impl Waiters {
    fn all(&self) -> MutexGuard<'_, HashMap<String, Start>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Somebody of `user` asks for the guest: `for_an_app`, for as long as they wait for it. `was_stopped` says that
    /// nobody had before.
    pub fn asked(&self, user: &str, for_an_app: bool, was_stopped: bool) {
        let mut all = self.all();
        let start = all.entry(user.to_owned()).or_default();
        start.is_for_them = for_an_app && (was_stopped || start.is_for_them);
    }

    /// One more waits.
    pub fn begins(&self, user: &str) {
        self.all().entry(user.to_owned()).or_default().waiters += 1;
    }

    /// One waits no more: `gave_up` when the user did not want its app any more, and `is_up` when there is nothing to
    /// wait for now. Whether the start is to end, as nobody wants it.
    pub fn ends(&self, user: &str, gave_up: bool, is_up: bool) -> bool {
        let mut all = self.all();
        let Some(start) = all.get_mut(user) else {
            return false;
        };
        start.waiters = start.waiters.saturating_sub(1);
        let is_last = start.waiters == 0;
        let stops = is_last && gave_up && !is_up && start.is_for_them;
        if is_last && (is_up || stops) {
            all.remove(user);
        }
        stops
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn x_fr37_a_start_ends_only_when_the_last_who_waits_gives_it_up() {
        let waiters = Waiters::default();
        waiters.asked("ann", true, true);
        waiters.begins("ann");
        waiters.asked("ann", true, false);
        waiters.begins("ann");
        // Another user's is another start.
        waiters.asked("bob", true, true);
        waiters.begins("bob");
        assert!(!waiters.ends("ann", true, false), "another one waits");
        assert!(waiters.ends("ann", true, false));
        assert!(waiters.ends("bob", true, false));
        assert!(!waiters.ends("bob", true, false), "it ended already");
    }

    #[test]
    fn x_fr37_a_guest_that_somebody_asked_for_itself_goes_on_starting() {
        let waiters = Waiters::default();
        for (first_for_app, then_for_app) in [(true, false), (false, true)] {
            waiters.asked("ann", first_for_app, true);
            waiters.asked("ann", then_for_app, false);
            waiters.begins("ann");
            assert!(!waiters.ends("ann", true, false));
        }
        // One that nobody asked for here, such as at sign-in.
        waiters.begins("bob");
        assert!(!waiters.ends("bob", true, false));
        // A program that ended by itself gave nothing up, and whoever comes next still may.
        waiters.asked("eve", true, true);
        waiters.begins("eve");
        assert!(!waiters.ends("eve", false, false));
        waiters.begins("eve");
        assert!(waiters.ends("eve", true, false));
        // One that is up is not ended by who comes late, and is forgotten.
        waiters.asked("eve", true, true);
        waiters.begins("eve");
        assert!(!waiters.ends("eve", true, true));
        waiters.begins("eve");
        assert!(!waiters.ends("eve", true, false));
    }
}
