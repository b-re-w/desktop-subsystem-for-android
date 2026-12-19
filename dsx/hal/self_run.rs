//! What a HAL asks of a child of its own program.
//!
//! Some devices are first looked at in a child process, so their drivers load only into a
//! process that ends: the HAL runs the program it is in again
//! (`dsx_base::child_probe::run_self`) with one of these as the first argument, and reads what
//! the child prints. So every program that serves these HALs answers each of them before it
//! reads its other arguments; one that does not starts a second copy of itself instead, and the
//! device is never offered. Matching on [`SelfRun`] where a program answers makes a new one a
//! compile error there until it is answered.

/// A question a HAL asks of a child of its own program.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SelfRun {
    /// Which video formats this computer decodes ([`crate::video::PROBE_ARGUMENT`]).
    VideoFormats,
    /// The computer's cameras ([`crate::camera::LIST_ARGUMENT`]); the links that follow are
    /// cameras the asker already knows ([`crate::camera::known_links`]).
    Cameras,
}

impl SelfRun {
    /// Every question.
    pub const ALL: [SelfRun; 2] = [SelfRun::VideoFormats, SelfRun::Cameras];

    /// The argument that asks it.
    pub fn argument(self) -> &'static str {
        match self {
            SelfRun::VideoFormats => crate::video::PROBE_ARGUMENT,
            SelfRun::Cameras => crate::camera::LIST_ARGUMENT,
        }
    }

    /// The question a child was started with, from its arguments after the program's name.
    pub fn asked(arguments: &[String]) -> Option<SelfRun> {
        let first = arguments.first()?;
        Self::ALL.into_iter().find(|run| run.argument() == first)
    }
}

#[cfg(test)]
mod tests {
    use super::SelfRun;

    #[test]
    fn fr26_each_question_a_hal_asks_its_own_program_is_known_by_its_argument() {
        for run in SelfRun::ALL {
            let arguments = [run.argument().to_owned(), "known".to_owned()];
            assert_eq!(SelfRun::asked(&arguments), Some(run));
        }
        assert_eq!(SelfRun::asked(&["--memory".to_owned()]), None);
        assert_eq!(SelfRun::asked(&[]), None);
    }
}
