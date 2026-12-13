//! Small tools every layer of the shared core uses and that belong to none of them.
//!
//! Nothing here knows which guest runs, and nothing here depends on another package of the
//! core. The plain files are the same on every host; a file with a host's suffix is that
//! host's own.
//!
//! - [`color`]: colors as the hosts draw them.
//! - [`hex`]: bytes as lower-case hexadecimal text.
//! - [`percent`]: percent-encoded text.
//! - `user` (Windows): the host's users, their tokens and the sessions they are signed in to.

pub mod color;
pub mod hex;
pub mod percent;
#[cfg(windows)]
#[path = "user.mingw.rs"]
pub mod user;
