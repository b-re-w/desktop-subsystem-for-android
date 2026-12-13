//! Who a subsystem is, in the words people see: the names the shared core shows a user or
//! writes in a log, and the names the host's desktop knows the subsystem by.
//!
//! The shared core serves every guest, so it never names one. A subsystem fills an
//! [`Identity`] once and hands it to the parts of the core that show a name or speak to the
//! host's desktop for it.

/// The names of one subsystem.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Identity {
    /// The guest's name as people call it, which a message puts where it means the guest.
    pub guest: &'static str,
    /// The product's full name, which the host shows where it lists the subsystem as one
    /// program (a mixer's stream, a permission prompt).
    pub product: &'static str,
    /// The product's short name, which a message uses where it means the subsystem itself
    /// ("turned off for <short> in the privacy settings").
    pub short: &'static str,
    /// The name of the subsystem's desktop entry (`<desktop_id>.desktop`), by which a Linux
    /// desktop's portals and agents know it.
    pub desktop_id: &'static str,
}
