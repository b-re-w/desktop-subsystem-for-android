//! Small tools every layer of the shared core uses and that belong to none of them.
//!
//! Nothing here knows which guest runs or which host it runs on, and nothing here depends on
//! another package of the core.
//!
//! - [`color`]: colors as the hosts draw them.
//! - [`hex`]: bytes as lower-case hexadecimal text.
//! - [`percent`]: percent-encoded text.

pub mod color;
pub mod hex;
pub mod percent;
