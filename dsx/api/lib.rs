//! The shared core's local API layer: what a subsystem's programs ask its service, what a
//! user chose in the settings, and what the computer installs next.
//!
//! - [`client`]: the client end of the local API, through which a subsystem's programs reach
//!   its service.
//! - [`settings`]: the settings store: the settings every guest has, the keys and sections a
//!   guest adds of its own, kept as the store finds them without knowing what they hold.
//! - [`update`]: the signed lists every update reads, checked before anything in them is
//!   used, and the program list that names the subsystem's newest release.
//!
//! This layer names no guest and no subsystem. What a guest has of its own (the list of its
//! images, the words its messages say) stays in that subsystem, which builds on what is here.

pub mod client;
pub mod settings;
pub mod update;
