//! The guest's video, decoded with Media Foundation on the host's GPU: the shared device
//! layer's decoders ([`dsx_hal::video::host`]), and where the pictures they decode go in the
//! VM structure: the section the service made for the user's VM ([`vm_picture_region`]).

#[cfg(windows)]
pub use dsx_hal::video::host::*;
pub use dsx_hal::video::{parse_probe, probe_line, ALL_CODECS, PROBE_ARGUMENT};
pub use dsx_hal::video_layout::picture_from_planes;

/// The memory the service shares with this user's VM for decoded pictures (the section
/// [`crate::picture_region`] names), opened in this process when a stream first uses it.
///
/// This stays with the VM: the section is made by the service for the VM's video port, and
/// its name and security are the VM's.
#[cfg(windows)]
pub fn vm_picture_region() -> PictureRegion {
    use std::sync::Arc;

    use dsx_hal::video_slots::SharedRegion;

    Box::new(|| {
        let user = crate::account::current_user_sid()?;
        let name = crate::picture_region::section_name(&user);
        let view: Arc<dyn SharedRegion> =
            crate::picture_region::SectionView::open(&name).map_err(|e| {
                format!("the memory shared with Android ({name}) cannot be opened: {e}")
            })?;
        Ok(view)
    })
}
