//! How the host treats the kernel's process and each guest process beside its other programs.
//!
//! Two things decide it. The guest's own manager says what each process is to the user
//! ([`State`]), and the subsystem says how fast the guest as a whole is to work ([`Speed`]). Each
//! process has the [`Level`] that follows from both ([`Level::of`]), and the host is asked for it
//! once, when it changes: nothing looks at it again meanwhile.
//!
//! The kernel's process works for all of them, so it goes as a process in front does.

pub use dsx_kernel::spaces::State;

// A Linux host runs guest processes on x86_64 only, so elsewhere it has no process to ask for.
#[cfg(any(not(target_os = "linux"), target_arch = "x86_64"))]
#[cfg_attr(windows, path = "priority.mingw.rs")]
#[cfg_attr(target_os = "linux", path = "priority.linux.rs")]
#[cfg_attr(target_os = "macos", path = "priority.macos.rs")]
mod host;

#[cfg(windows)]
pub(crate) use host::Ahead;
#[cfg(any(not(target_os = "linux"), target_arch = "x86_64"))]
pub(crate) use host::{give, own};

/// How fast the guest as a whole is to work.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Speed {
    /// The user waits for something: the processors run at once as fast as they can.
    Full,
    /// As any program: the host chooses the processors and how fast they run.
    #[default]
    Usual,
    /// Nobody waits for it: it uses as little power as it can.
    Frugal,
}

impl Speed {
    pub const fn name(self) -> &'static str {
        match self {
            Speed::Full => "full",
            Speed::Usual => "usual",
            Speed::Frugal => "frugal",
        }
    }

    /// The speed called `name` ([`Speed::name`]).
    pub fn parse(name: &str) -> Option<Speed> {
        [Speed::Full, Speed::Usual, Speed::Frugal]
            .into_iter()
            .find(|speed| speed.name() == name)
    }
}

/// How the host treats one process.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    /// Before the user's other programs, and never slowed to save power.
    Raised,
    /// As any program of the user's.
    Usual,
    /// Behind the user's other programs, on the processors and at the speed that save power.
    Low,
    /// After everything else, and where the host lets a program say so, the first whose memory it
    /// takes back.
    Lowest,
}

impl Level {
    /// What a process that is `state` to the user has while the guest works at `speed`. One the
    /// user does not notice is never faster for what they wait for.
    pub fn of(state: State, speed: Speed) -> Level {
        match (state, speed) {
            (State::Cached, _) => Level::Lowest,
            (State::Background, _) | (State::Front, Speed::Frugal) => Level::Low,
            (State::Front, Speed::Usual) => Level::Usual,
            (State::Front, Speed::Full) => Level::Raised,
        }
    }

    /// What a new process has before the host is asked for anything, if that is known: it begins
    /// with what the process that starts it has, which is this.
    #[cfg(any(not(target_os = "linux"), target_arch = "x86_64"))]
    pub(crate) fn begins(self) -> Option<Level> {
        // A host passes on a part of the others only.
        (self == Level::Usual).then_some(Level::Usual)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fr44_a_process_has_the_priority_of_what_it_is_to_the_user() {
        // A process in front is as any program, one behind it saves power, and one that is only
        // kept comes last.
        assert_eq!(Level::of(State::Front, Speed::Usual), Level::Usual);
        assert_eq!(Level::of(State::Background, Speed::Usual), Level::Low);
        assert_eq!(Level::of(State::Cached, Speed::Usual), Level::Lowest);
    }

    #[test]
    fn nfr10_only_a_process_in_front_is_faster_while_the_user_waits() {
        assert_eq!(Level::of(State::Front, Speed::Full), Level::Raised);
        assert_eq!(Level::of(State::Background, Speed::Full), Level::Low);
        assert_eq!(Level::of(State::Cached, Speed::Full), Level::Lowest);
        // With no window and nobody waiting, none is tied to a fast processor.
        assert_eq!(Level::of(State::Front, Speed::Frugal), Level::Low);
    }

    #[test]
    fn nfr10_a_speed_is_known_by_its_name() {
        for speed in [Speed::Full, Speed::Usual, Speed::Frugal] {
            assert_eq!(Speed::parse(speed.name()), Some(speed));
        }
        assert_eq!(Speed::parse("fast"), None);
    }
}
