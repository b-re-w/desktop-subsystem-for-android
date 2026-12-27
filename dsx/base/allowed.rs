//! What each app of a guest may use of the host: the network, the cameras, the microphones and the
//! devices on USB, each for itself.
//!
//! The guest's kernel decides what its programs may do with each other. This is what the host's user said
//! of an app, and it is asked where the host's own things are opened: when a process of the guest wants a
//! socket of the host's, or a device. Those are opened by a program of the subsystem's for the guest, so
//! the host itself cannot tell one app's from another's, and this can.
//!
//! - An app may use nothing until its user allows it ([`Grants::default`]).
//! - A process has what its app was allowed as the app started, for as long as it runs. What the user
//!   changes meanwhile holds from the app's next start on, and ends nothing that is open.
//! - Every process that one starts has the same as the one that started it.
//! - A process that nobody said anything of may use nothing.
//!
//! A subsystem that has no such switches makes no [`Allowed`], and then nothing is asked anywhere.

use std::collections::HashMap;
use std::io;
use std::sync::{PoisonError, RwLock};

/// Something of the host's that an app may or may not use.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Use {
    Network,
    Camera,
    Microphone,
    Usb,
}

impl Use {
    pub const ALL: [Use; 4] = [Use::Network, Use::Camera, Use::Microphone, Use::Usb];

    /// What it is called in commands and in what is written down.
    pub fn name(self) -> &'static str {
        match self {
            Use::Network => "network",
            Use::Camera => "camera",
            Use::Microphone => "microphone",
            Use::Usb => "usb",
        }
    }

    pub fn named(name: &str) -> Option<Use> {
        Use::ALL.into_iter().find(|one| one.name() == name)
    }
}

/// Which of them an app may use: nothing, unless it was allowed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Grants(u8);

impl Grants {
    /// What the guest's own system has, which is no app.
    pub const EVERYTHING: Grants = Grants(0b1111);

    pub fn has(self, one: Use) -> bool {
        self.0 & 1 << one as u8 != 0
    }

    pub fn set(&mut self, one: Use, on: bool) {
        let bit = 1 << one as u8;
        self.0 = if on { self.0 | bit } else { self.0 & !bit };
    }
}

/// What each process of a guest may use now. A process goes by whichever number its caller has for it.
#[derive(Debug, Default)]
pub struct Allowed(RwLock<HashMap<u64, Grants>>);

impl Allowed {
    pub fn new() -> Allowed {
        Allowed::default()
    }

    fn all(&self) -> std::sync::RwLockWriteGuard<'_, HashMap<u64, Grants>> {
        self.0.write().unwrap_or_else(PoisonError::into_inner)
    }

    /// `process` is the first one of an app that may use `grants`, or of the guest's system.
    pub fn begins(&self, process: u64, grants: Grants) {
        self.all().insert(process, grants);
    }

    /// `process` was started by `maker`, and may use what that one may.
    pub fn born(&self, process: u64, maker: u64) {
        let mut all = self.all();
        let grants = all.get(&maker).copied().unwrap_or_default();
        all.insert(process, grants);
    }

    /// `process` ended: whoever has its number next is another one.
    pub fn ended(&self, process: u64) {
        self.all().remove(&process);
    }

    /// Whether `process` may use `one`. An error of the kind [`io::ErrorKind::PermissionDenied`] when it
    /// may not.
    pub fn check(&self, process: u64, one: Use) -> io::Result<()> {
        let all = self.0.read().unwrap_or_else(PoisonError::into_inner);
        match all.get(&process).is_some_and(|grants| grants.has(one)) {
            true => Ok(()),
            false => Err(io::ErrorKind::PermissionDenied.into()),
        }
    }

    /// Has `open` open something of the host's for `process`, when that may use `one`. Otherwise the
    /// host is asked for nothing.
    pub fn open<T>(
        &self,
        process: u64,
        one: Use,
        open: impl FnOnce() -> io::Result<T>,
    ) -> io::Result<T> {
        self.check(process, one)?;
        open()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn x_fr34_an_app_may_use_nothing_until_it_is_allowed_and_then_that_alone() {
        let allowed = Allowed::new();
        let mut grants = Grants::default();
        allowed.begins(1, grants);
        for one in Use::ALL {
            assert!(allowed.check(1, one).is_err());
            assert_eq!(Use::named(one.name()), Some(one));
        }
        grants.set(Use::Camera, true);
        allowed.begins(2, grants);
        for one in Use::ALL {
            assert_eq!(allowed.check(2, one).is_ok(), one == Use::Camera);
            assert!(Grants::EVERYTHING.has(one));
        }
        grants.set(Use::Camera, false);
        assert_eq!(grants, Grants::default());
        // One that nobody said anything of.
        assert!(allowed.check(3, Use::Camera).is_err());
    }

    #[test]
    fn x_fr34_a_process_has_what_the_one_that_started_it_has() {
        let allowed = Allowed::new();
        let mut grants = Grants::default();
        grants.set(Use::Network, true);
        allowed.begins(1, grants);
        allowed.born(2, 1);
        allowed.born(3, 2);
        // The one between them goes, and the last one keeps what it has.
        allowed.ended(2);
        assert!(allowed.check(3, Use::Network).is_ok());
        assert!(allowed.check(3, Use::Usb).is_err());
        assert!(allowed.check(2, Use::Network).is_err());
        // What the app is allowed at its next start is nothing to those that run.
        allowed.begins(4, Grants::default());
        assert!(allowed.check(1, Use::Network).is_ok());
        allowed.born(5, 9);
        assert!(allowed.check(5, Use::Network).is_err());
    }

    #[test]
    fn x_fr34_the_host_is_asked_for_nothing_that_is_not_allowed() {
        let allowed = Allowed::new();
        allowed.begins(1, Grants::default());
        let refused = allowed.open(1, Use::Microphone, || -> io::Result<()> {
            panic!("the host was asked");
        });
        let why = refused.unwrap_err().kind();
        assert_eq!(why, io::ErrorKind::PermissionDenied);
        allowed.begins(1, Grants::EVERYTHING);
        assert_eq!(allowed.open(1, Use::Microphone, || Ok(7)).unwrap(), 7);
    }
}
