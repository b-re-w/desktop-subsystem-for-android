//! The guest's sound on the user's speakers, and the user's microphone in the guest, through
//! PulseAudio ([`PulseAudio`], in the shared device layer), with each app's output listed in
//! the desktop's mixer under the names and icons DSA's own desktop entries use
//! ([`mixer_names`]).

pub use dsx_hal::audio::host::*;

/// What the desktop's mixer shows for DSA's streams: the shared output as DSA, with the
/// icon its prompts use, and each app under its own desktop entry and icon.
pub fn mixer_names() -> MixerNames {
    MixerNames {
        subsystem: dsa_host_core::IDENTITY.short,
        shared_label: dsa_host_core::app_audio::SHARED_LABEL,
        shared_id: crate::root_approval::ICON_NAME,
        shared_icon: crate::root_approval::ICON_NAME,
        app_id: crate::shell::desktop_entry::icon_name,
        app_icon: crate::root_approval::icon_name_for,
    }
}
