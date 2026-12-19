//! Waking a window manager's loop for something its looks read, once however often it rings.
//!
//! A window manager's loop sleeps until an event comes or one of its timers is due. Some
//! things that change outside its events (a GPU device lost or made, a watched window's frames,
//! the desktop's windows, the monitors) can change many times a second, and the loop needs to
//! hear only that something changed since it last looked. [`ManagerWake`] sends one message for
//! every ring until the loop takes it ([`ManagerWake::taken`]); the next ring sends another.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::Arc;

use super::window_manager::ManagerEvent;

/// Sends the loop one `E` while the loop has not taken the last one.
pub struct ManagerWake<E> {
    events: Sender<E>,
    pending: Arc<AtomicBool>,
    event: fn() -> E,
}

impl<E> Clone for ManagerWake<E> {
    fn clone(&self) -> ManagerWake<E> {
        ManagerWake {
            events: self.events.clone(),
            pending: Arc::clone(&self.pending),
            event: self.event,
        }
    }
}

impl<E: Send + 'static> ManagerWake<E> {
    /// A wake that sends what `event` makes on `events`.
    pub fn new(events: &Sender<E>, event: fn() -> E) -> ManagerWake<E> {
        ManagerWake {
            events: events.clone(),
            pending: Arc::default(),
            event,
        }
    }

    /// Wakes the loop, unless it has a wake of this kind not yet taken.
    pub fn ring(&self) {
        if !self.pending.swap(true, Ordering::SeqCst) {
            let _ = self.events.send((self.event)());
        }
    }

    /// The loop took the wake: the next ring sends another.
    pub fn taken(&self) {
        self.pending.store(false, Ordering::SeqCst);
    }

    /// The ring as a callback, for those that tell through one.
    pub fn callback(&self) -> Arc<dyn Fn() + Send + Sync> {
        let wake = self.clone();
        Arc::new(move || wake.ring())
    }
}

impl<L: Send + 'static, A: Send + 'static, R: Send + 'static> ManagerWake<ManagerEvent<L, A, R>> {
    /// A wake that sends [`ManagerEvent::Look`].
    pub fn look(events: &Sender<ManagerEvent<L, A, R>>) -> ManagerWake<ManagerEvent<L, A, R>> {
        ManagerWake::new(events, || ManagerEvent::Look)
    }

    /// A wake that sends [`ManagerEvent::CoversChanged`].
    pub fn covers(events: &Sender<ManagerEvent<L, A, R>>) -> ManagerWake<ManagerEvent<L, A, R>> {
        ManagerWake::new(events, || ManagerEvent::CoversChanged)
    }

    /// A wake that sends [`ManagerEvent::MonitorsChanged`].
    pub fn monitors(events: &Sender<ManagerEvent<L, A, R>>) -> ManagerWake<ManagerEvent<L, A, R>> {
        ManagerWake::new(events, || ManagerEvent::MonitorsChanged)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nfr3_rings_before_the_loop_takes_its_wake_send_one_event() {
        let (tx, rx) = std::sync::mpsc::channel::<ManagerEvent<(), (), ()>>();
        let wake = ManagerWake::look(&tx);
        wake.ring();
        wake.ring();
        (wake.callback())();
        assert!(matches!(rx.try_recv(), Ok(ManagerEvent::Look)));
        assert!(
            rx.try_recv().is_err(),
            "one event for every ring before it is taken"
        );
        wake.taken();
        wake.ring();
        assert!(matches!(rx.try_recv(), Ok(ManagerEvent::Look)));
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn nfr3_each_kind_of_wake_is_taken_on_its_own() {
        let (tx, rx) = std::sync::mpsc::channel::<ManagerEvent<(), (), ()>>();
        let covers = ManagerWake::covers(&tx);
        let monitors = ManagerWake::monitors(&tx);
        covers.ring();
        monitors.ring();
        covers.ring();
        assert!(matches!(rx.try_recv(), Ok(ManagerEvent::CoversChanged)));
        assert!(matches!(rx.try_recv(), Ok(ManagerEvent::MonitorsChanged)));
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn nfr3_a_wake_may_send_a_loops_own_message() {
        #[derive(Debug, PartialEq)]
        enum Loop {
            Frames,
        }
        let (tx, rx) = std::sync::mpsc::channel::<Loop>();
        let wake = ManagerWake::new(&tx, || Loop::Frames);
        wake.ring();
        wake.ring();
        assert_eq!(rx.try_recv(), Ok(Loop::Frames));
        assert!(rx.try_recv().is_err());
    }
}
