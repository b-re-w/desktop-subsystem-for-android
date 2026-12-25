//! What keeps this computer's hypervisor from running ([`dsx_setup::virtualization`]), as the
//! reason of a failed start carries it.
//!
//! The host reads each cause when a start fails because no hypervisor runs
//! ([`crate::session::GuestLauncher::host_virtualization`]), and the reading travels with the
//! start failure's reason ([`with_reading`]). Each surface then names only the causes the reading
//! found ([`crate::start_failure::virtualization_text`]). In #1065 the user had the firmware and
//! the feature on already, turned on an unrelated feature, and only the boot configuration
//! (`hypervisorlaunchtype Off`) was the cause.

pub use dsx_setup::virtualization::{
    with_reading, HostVirtualization, HypervisorLaunch, Reading, VirtualizationCause,
};

/// The causes a surface names for a status's last reason: `None` when the reason is not that
/// virtualization is off; otherwise the causes its reading found, or all three when it carries
/// no reading or the reading found none.
pub fn causes_in_reason(reason: &str) -> Option<Vec<VirtualizationCause>> {
    if !crate::start_failure::virtualization_off(reason) {
        return None;
    }
    Some(
        HostVirtualization::from_reason(reason)
            .map(|reading| reading.causes_to_name())
            .unwrap_or_else(|| VirtualizationCause::ALL.to_vec()),
    )
}
