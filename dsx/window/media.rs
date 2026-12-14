//! What a window's media buttons show of an app's media session, and what they ask of it.
//!
//! The session itself is the subsystem's ([`MediaLook`]): the window layer reads only where its
//! playback is and which of its actions it allows.

use dsx_protocol::control;

/// Where a media session's playback is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Playback {
    #[default]
    Stopped,
    Playing,
    Paused,
}

/// A command for a media session, as a media key sends it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaCommand {
    Play,
    Pause,
    Next,
    Previous,
    Stop,
}

impl MediaCommand {
    /// The command as the control channel carries it.
    pub fn to_control(self) -> control::MediaCommand {
        match self {
            MediaCommand::Play => control::MediaCommand::Play,
            MediaCommand::Pause => control::MediaCommand::Pause,
            MediaCommand::Next => control::MediaCommand::Next,
            MediaCommand::Previous => control::MediaCommand::Previous,
            MediaCommand::Stop => control::MediaCommand::Stop,
        }
    }
}

/// What a window's media buttons read of an app's media session.
pub trait MediaLook {
    /// Where the session's playback is.
    fn playback(&self) -> Playback;
    /// Whether the session says it can play now.
    fn can_play(&self) -> bool;
    /// Whether the session says it can pause now.
    fn can_pause(&self) -> bool;
    /// Whether the session says it can go to the next item.
    fn can_next(&self) -> bool;
    /// Whether the session says it can go to the previous item.
    fn can_previous(&self) -> bool;
}
