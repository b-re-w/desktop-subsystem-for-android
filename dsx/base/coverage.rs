//! Drawn text before it has a color.

/// Text as one coverage byte (0 to 255) per pixel, rows from the top.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Coverage {
    pub width: u32,
    pub height: u32,
    pub alpha: Vec<u8>,
}
