//! A user's window settings for each app, as far as the window code takes them: what a task's
//! window does on a monitor of another scale. The settings themselves, their defaults and how
//! they are kept are the subsystem's.

/// What a task's window does on a monitor of another scale, once the user's choice and the
/// app's own say are taken together.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScalingMode {
    /// The task takes each monitor's density.
    App,
    /// The task keeps its density and the window is scaled.
    System,
}
