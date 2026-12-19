//! What crosses between the host's clipboard and the guest's: text, or an image as PNG, and
//! the limits a clip must keep to cross.
//!
//! Every host's clipboard and every desktop's data offers turn what they hold into a [`Clip`],
//! so the limits are checked in one place whichever side copied it.

use std::io::Cursor;
use std::sync::Arc;

/// The longest text that crosses, in bytes of UTF-8.
///
/// The guest hands a new clip to its clipboard service in one transaction of its IPC, whose
/// buffer in a process is 1 MiB, shared by every transaction in flight. The text travels as
/// UTF-16 there, so 256 KiB of UTF-8 takes at most 512 KiB, which leaves room for the rest. A
/// longer clip is dropped, never cut: a paste is either the whole text or nothing.
pub const MAX_CLIPBOARD_BYTES: usize = 256 * 1024;

/// The longest PNG that crosses, in bytes.
///
/// An image never travels through the guest's IPC (the guest's clip holds a URI to its
/// content), so the limit comes from the channels: the local API carries one image in one
/// frame, which must stay under the 16 MiB a frame may have. A screenshot of a 4K screen is a
/// few MiB as PNG. A larger image is dropped, never cut, and the clipboard on the other side
/// stays as it was.
pub const MAX_IMAGE_BYTES: usize = 12 * 1024 * 1024;

/// The most pixels an image may have, so a small PNG that unpacks into gigabytes is refused
/// before it is unpacked. An 8K screen (7680 by 4320) has 33 million.
pub const MAX_IMAGE_PIXELS: u64 = 40_000_000;

const PNG_SIGNATURE: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];

/// What crosses between the clipboards.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Clip {
    /// Text, at most [`MAX_CLIPBOARD_BYTES`] of UTF-8.
    Text(String),
    /// An image as PNG, at most [`MAX_IMAGE_BYTES`]. Shared, so a clip kept in several places
    /// is held once.
    Image(Arc<[u8]>),
}

impl Clip {
    /// Whether the clip may cross, and why not when it may not, for a log line that says which
    /// side it was copied on (`from`).
    pub fn check(&self, from: &str) -> Result<(), String> {
        match self {
            Clip::Text(text) if fits(text) => Ok(()),
            Clip::Text(text) => Err(too_long(text, from)),
            Clip::Image(png) => check_image(png)
                .map_err(|why| format!("clipboard: dropped an image copied on the {from}: {why}")),
        }
    }
}

/// Whether `text` is short enough to cross.
pub fn fits(text: &str) -> bool {
    text.len() <= MAX_CLIPBOARD_BYTES
}

/// Says that a clip was too long to cross, for a log line.
pub fn too_long(text: &str, from: &str) -> String {
    format!(
        "clipboard: dropped text copied on the {from}: {} bytes, longer than the {} that cross",
        text.len(),
        MAX_CLIPBOARD_BYTES
    )
}

/// Whether `png` is an image that may cross: a PNG no longer than [`MAX_IMAGE_BYTES`], whose
/// header can be read and whose size is at most [`MAX_IMAGE_PIXELS`]. Only the header is read.
pub fn check_image(png: &[u8]) -> Result<(), String> {
    if png.len() > MAX_IMAGE_BYTES {
        return Err(format!(
            "{} bytes of PNG, more than the {MAX_IMAGE_BYTES} that cross",
            png.len()
        ));
    }
    if !png.starts_with(&PNG_SIGNATURE) {
        return Err("it is not a PNG".into());
    }
    let reader = png::Decoder::new(Cursor::new(png))
        .read_info()
        .map_err(|error| format!("its PNG header cannot be read ({error})"))?;
    let info = reader.info();
    check_pixels(info.width, info.height)
}

/// Whether an image of `width` by `height` pixels may cross: not empty, and at most
/// [`MAX_IMAGE_PIXELS`].
pub fn check_pixels(width: u32, height: u32) -> Result<(), String> {
    if width == 0 || height == 0 {
        return Err("the image is empty".into());
    }
    if u64::from(width) * u64::from(height) > MAX_IMAGE_PIXELS {
        return Err(format!(
            "{width} by {height} pixels, more than the {MAX_IMAGE_PIXELS} that cross"
        ));
    }
    Ok(())
}
