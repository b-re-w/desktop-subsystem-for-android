//! The display a frame comes on says which task drew it, and whether it may be read.
//!
//! The guest's hwcomposer posts each frame of a task to the task's display. A frame that is
//! known to hold no secure layer goes to that display with [`NO_SECURE_LAYER`] added, any
//! other frame to the plain one, so the word travels with the frame and nothing beside it can
//! come too early or too late. The window shows both alike; a picture of the window that is
//! not its user's own (an AI agent's) is black unless the word is there.
//!
//! A texture, a surface or a GPU image a window's frames go into never holds frames of both
//! kinds: a window whose word changes gets new ones. What a texture says is so true of
//! whatever it holds, however late it is read.

/// Added to a task's display for a frame that holds no secure layer.
pub const NO_SECURE_LAYER: u32 = 64;

/// The task's display in `display_id`, the display a frame came on.
pub fn task_display(display_id: u32) -> u32 {
    display_id & !NO_SECURE_LAYER
}

/// Whether the frame that came on `display_id` is known to hold no secure layer.
pub fn holds_no_secure_layer(display_id: u32) -> bool {
    display_id & NO_SECURE_LAYER != 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fr45_a_frame_nobody_spoke_for_counts_as_secure() {
        assert_eq!((task_display(7), holds_no_secure_layer(7)), (7, false));
        let open = 7 | NO_SECURE_LAYER;
        assert_eq!((task_display(open), holds_no_secure_layer(open)), (7, true));
    }

    #[test]
    fn fr45_the_renderer_and_the_guest_use_the_same_display_word() {
        let header = include_str!("../../hal/graphics/include/dsx_display_id.h");
        assert!(header.contains(&format!(
            "#define DSX_DISPLAY_NO_SECURE_LAYER {NO_SECURE_LAYER}u"
        )));
        assert!(header.contains(&format!(
            "#define DSX_MAX_TASK_DISPLAYS {}u",
            NO_SECURE_LAYER - 1
        )));
    }
}
