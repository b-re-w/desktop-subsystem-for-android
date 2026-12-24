//! The names a screenshot is saved under, the same on every host that names them this way.
//!
//! The file is named as the Snipping Tool names its own: "Screenshot 2026-11-08 143022.png",
//! the date and the local time to the second. A second screenshot in the same second gets
//! " (2)" before the extension, the next " (3)", and so on, so no file is ever written over.
//!
//! The picture itself is cut here too: the app's content of a frame, without the title bar's
//! band or with it ([`Part`]), every pixel opaque. The window menu's Screenshot and the local
//! API's both read the frame in one function of each host and cut it with [`app_content`].

use std::path::{Path, PathBuf};

use crate::gestures::View;

/// A screenshot: `width` by `height` opaque pixels as RGBA rows, top row first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shot {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// The order a frame's four bytes a pixel are in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PixelOrder {
    /// Blue, green, red, then a byte that is not alpha (`XRGB8888` or `BGRA` in memory).
    Bgra,
    /// Red, green, blue, then a byte that is not alpha.
    Rgba,
}

/// The app's content of a frame: of `pixels` (`stride` bytes a row, in `order`), the top-left
/// `content` region (width, height) less its top `band` rows, every pixel opaque, because the
/// window shows a frame without its alpha and the picture is what the user saw. `None` when
/// nothing is left under the band or the pixels are fewer than the region needs.
pub fn app_content(
    pixels: &[u8],
    stride: usize,
    content: (u32, u32),
    band: u32,
    order: PixelOrder,
) -> Option<Shot> {
    let (width, height) = content;
    let row = width as usize * 4;
    let band = band.min(height);
    let rows = height - band;
    if width == 0 || rows == 0 || stride < row {
        return None;
    }
    let needed = (height as usize - 1) * stride + row;
    if pixels.len() < needed {
        return None;
    }
    let mut rgba = Vec::with_capacity(row * rows as usize);
    for y in band as usize..height as usize {
        let start = y * stride;
        for pixel in pixels[start..start + row].chunks_exact(4) {
            match order {
                PixelOrder::Bgra => rgba.extend_from_slice(&[pixel[2], pixel[1], pixel[0], 0xFF]),
                PixelOrder::Rgba => rgba.extend_from_slice(&[pixel[0], pixel[1], pixel[2], 0xFF]),
            }
        }
    }
    Some(Shot {
        width,
        height: rows,
        rgba,
    })
}

/// Which rows of a frame a picture has.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Part {
    /// The app's content as the user sees it: the rows under the title bar's band. What the
    /// window menu's Screenshot takes.
    UnderTitleBar,
    /// Every row, those under the title bar too, so a point of the picture is the same point of
    /// the task: what a program that also sends the app input is given.
    Whole,
}

impl Part {
    /// How many rows are cut off the top of a frame whose top `band` rows the title bar covers.
    pub fn rows_cut(self, band: u32) -> u32 {
        match self {
            Part::UnderTitleBar => band,
            Part::Whole => 0,
        }
    }
}

/// The size a picture of an app comes in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ScreenshotSize {
    /// The guest's pixels as they are.
    #[default]
    Android,
    /// Fitted to the size of the app's content in its window.
    Window,
}

/// `shot`, in the guest's pixels, in the size `size` asks for in `view`.
pub fn fit(shot: Shot, size: ScreenshotSize, view: &View) -> Shot {
    match size {
        ScreenshotSize::Android => shot,
        ScreenshotSize::Window => {
            let (width, height) = view.window_size();
            scale_shot(&shot, width, height)
        }
    }
}

/// `shot` resized to `width` by `height`, each pixel the area it covers averaged, or the pixel
/// under it when the picture grows.
pub fn scale_shot(shot: &Shot, width: u32, height: u32) -> Shot {
    if (shot.width, shot.height) == (width, height) || shot.width == 0 || shot.height == 0 {
        return shot.clone();
    }
    let (sw, sh) = (shot.width as usize, shot.height as usize);
    let (dw, dh) = (width.max(1) as usize, height.max(1) as usize);
    let mut rgba = vec![0u8; dw * dh * 4];
    for y in 0..dh {
        let y0 = y * sh / dh;
        let y1 = ((y + 1) * sh / dh).max(y0 + 1).min(sh);
        for x in 0..dw {
            let x0 = x * sw / dw;
            let x1 = ((x + 1) * sw / dw).max(x0 + 1).min(sw);
            let mut sum = [0u32; 4];
            for sy in y0..y1 {
                for sx in x0..x1 {
                    let at = (sy * sw + sx) * 4;
                    for (channel, total) in sum.iter_mut().enumerate() {
                        *total += u32::from(shot.rgba[at + channel]);
                    }
                }
            }
            let count = ((y1 - y0) * (x1 - x0)) as u32;
            let at = (y * dw + x) * 4;
            for channel in 0..4 {
                rgba[at + channel] = (sum[channel] / count) as u8;
            }
        }
    }
    Shot {
        width: dw as u32,
        height: dh as u32,
        rgba,
    }
}

/// The picture a window that shows a secure screen gives: black, opaque, its size, as the
/// guest's own screenshots give it.
pub fn secure_picture(width: u32, height: u32) -> Shot {
    let mut rgba = vec![0u8; width as usize * height as usize * 4];
    for pixel in rgba.chunks_exact_mut(4) {
        pixel[3] = 0xff;
    }
    Shot {
        width,
        height,
        rgba,
    }
}

/// The frame a task's window showed, read for a picture of the app, as the window manager gives
/// it to the service: a PNG of the whole frame in the task's pixels and the scale the window
/// shows it at; or that no window shows the task, or why the frame could not be read. A frame
/// not known to hold no secure layer comes as its size alone, without the picture.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FrameCapture {
    pub capture_id: u64,
    pub png: Vec<u8>,
    pub width: u32,
    pub height: u32,
    /// Window pixels per task pixels, as a ratio.
    pub scale: (u32, u32),
    /// Whether the frame is known to hold no secure layer.
    pub no_secure_layer: bool,
    pub no_window: bool,
    pub error: String,
}

impl FrameCapture {
    /// The answer for a task no window shows.
    pub fn no_window(capture_id: u64) -> FrameCapture {
        FrameCapture {
            capture_id,
            no_window: true,
            ..FrameCapture::default()
        }
    }

    /// The answer for a frame of `size` that was read: `encode` makes its PNG. A frame not known
    /// to hold no secure layer never leaves as a picture: it is answered as its size and scale
    /// alone, and `encode` is not called.
    pub fn of(
        capture_id: u64,
        size: (u32, u32),
        scale: (u32, u32),
        no_secure_layer: bool,
        encode: impl FnOnce() -> Result<Vec<u8>, String>,
    ) -> FrameCapture {
        let png = match no_secure_layer.then(encode).transpose() {
            Ok(png) => png.unwrap_or_default(),
            Err(why) => return FrameCapture::failed(capture_id, why),
        };
        FrameCapture {
            capture_id,
            png,
            width: size.0,
            height: size.1,
            scale,
            no_secure_layer,
            ..FrameCapture::default()
        }
    }

    /// The answer for a frame that could not be read, and why.
    pub fn failed(capture_id: u64, why: String) -> FrameCapture {
        FrameCapture {
            capture_id,
            error: why,
            ..FrameCapture::default()
        }
    }

    /// The same answer for each of `capture_ids`, the pictures that waited for one frame, to
    /// `answer`.
    pub fn answer_all(self, capture_ids: &[u64], answer: impl Fn(FrameCapture)) {
        let Some((last, rest)) = capture_ids.split_last() else {
            return;
        };
        for capture_id in rest {
            answer(FrameCapture {
                capture_id: *capture_id,
                ..self.clone()
            });
        }
        answer(FrameCapture {
            capture_id: *last,
            ..self
        });
    }

    /// The scale as one number: window pixels per task pixel, 1 when the ratio is no scale.
    pub fn scale_factor(&self) -> f32 {
        View::new(self.width, self.height, self.scale).scale
    }
}

/// What a program's picture of an app asks of the window manager.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptureAsk {
    /// The app's whole frame.
    Frame,
    /// No frame: only the scale the window shows the task at.
    Scale,
    /// Nothing more: the picture asked for before is no longer waited for.
    Ended,
}

/// What a picture of an app asks of the window that shows it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowPicture {
    /// The frame the window shows.
    Shown,
    /// The next frame that comes for the window, which shows none now: it is minimized.
    Next,
    /// Nothing more: the picture is no longer waited for.
    Ended,
}

/// A local date and time, to the second.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LocalTime {
    pub year: i32,
    pub month: u32,
    pub day: u32,
    pub hour: u32,
    pub minute: u32,
    pub second: u32,
}

/// The file name of the `copy`th screenshot taken at `time` (1 for the first), starting with
/// `prefix`: "Screenshot 2026-11-08 143022.png", then "Screenshot 2026-11-08 143022 (2).png".
pub fn file_name(prefix: &str, time: &LocalTime, copy: u32) -> String {
    let stem = format!(
        "{prefix} {:04}-{:02}-{:02} {:02}{:02}{:02}",
        time.year, time.month, time.day, time.hour, time.minute, time.second
    );
    if copy <= 1 {
        format!("{stem}.png")
    } else {
        format!("{stem} ({copy}).png")
    }
}

/// The first path in `folder` named for a screenshot at `time` that `exists` says is free.
pub fn free_path(
    folder: &Path,
    prefix: &str,
    time: &LocalTime,
    exists: impl Fn(&Path) -> bool,
) -> PathBuf {
    let mut copy = 1;
    loop {
        let path = folder.join(file_name(prefix, time, copy));
        if !exists(&path) || copy >= 10_000 {
            return path;
        }
        copy += 1;
    }
}

/// Writes `png` into `folder` (which exists) under the first name for a screenshot at `time`
/// that no file has, and returns the path.
///
/// A file made between the look and the write is never written over: the write makes a new
/// file or fails, and the next name is tried.
pub fn save_new(
    folder: &Path,
    prefix: &str,
    time: &LocalTime,
    png: &[u8],
) -> Result<PathBuf, String> {
    use std::io::Write;
    for _ in 0..3 {
        let path = free_path(folder, prefix, time, Path::exists);
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(mut file) => {
                return file
                    .write_all(png)
                    .map(|()| path.clone())
                    .map_err(|e| format!("could not write {}: {e}", path.display()));
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(format!("could not make {}: {e}", path.display())),
        }
    }
    Err(format!(
        "every screenshot name in {} is taken",
        folder.display()
    ))
}

#[cfg(test)]
mod save_tests {
    use super::*;

    #[test]
    fn d9_two_screenshots_in_one_second_are_saved_under_two_names() {
        let folder = std::env::temp_dir().join(format!("screenshot-names-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let time = LocalTime {
            year: 2026,
            month: 11,
            day: 8,
            hour: 14,
            minute: 30,
            second: 22,
        };
        let first = save_new(&folder, "Screenshot", &time, b"one").unwrap();
        let second = save_new(&folder, "Screenshot", &time, b"two").unwrap();
        assert_eq!(first, folder.join("Screenshot 2026-11-08 143022.png"));
        assert_eq!(second, folder.join("Screenshot 2026-11-08 143022 (2).png"));
        assert_eq!(std::fs::read(&first).unwrap(), b"one");
        assert_eq!(std::fs::read(&second).unwrap(), b"two");
        let _ = std::fs::remove_dir_all(&folder);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fr45_a_point_of_the_picture_is_the_point_the_app_gets() {
        use crate::gestures::{Gesture, Space};
        // A 6x8 frame with one mark at (4, 5), whose top 2 rows the title bar covers, in a
        // window that shows it at twice its size.
        let (size, band, mark) = ((6u32, 8u32), 2, (4usize, 5usize));
        let mut pixels = vec![0u8; 6 * 8 * 4];
        pixels[(mark.1 * 6 + mark.0) * 4] = 0xff;
        let cut = Part::Whole.rows_cut(band);
        let shot = app_content(&pixels, 6 * 4, size, cut, PixelOrder::Rgba).unwrap();
        let view = View::new(shot.width, shot.height, (2, 1));
        for (wanted, space) in [
            (ScreenshotSize::Android, Space::Android),
            (ScreenshotSize::Window, Space::Window),
        ] {
            let picture = fit(shot.clone(), wanted, &view);
            let marked = picture
                .rgba
                .chunks_exact(4)
                .position(|pixel| pixel[0] == 0xff)
                .unwrap();
            let width = picture.width as usize;
            let at = ((marked % width) as f32, (marked / width) as f32);
            let press = Gesture::Touch { at, hold_ms: 1 };
            press.check(space, &view).unwrap();
            let event = &press.steps(3, space, &view)[0].event;
            assert_eq!((event.x, event.y), (4.0, 5.0), "{space:?}");
        }
        // The window menu's Screenshot still leaves the title bar's rows out.
        let cut = Part::UnderTitleBar.rows_cut(band);
        let shot = app_content(&pixels, 6 * 4, size, cut, PixelOrder::Rgba).unwrap();
        assert_eq!(shot.height, 6);
    }

    #[test]
    fn fr45_a_secure_window_gives_a_black_picture_of_its_size() {
        let shot = secure_picture(3, 2);
        assert_eq!((shot.width, shot.height), (3, 2));
        assert!(shot
            .rgba
            .chunks_exact(4)
            .all(|pixel| pixel == [0, 0, 0, 0xff]));
    }

    #[test]
    fn fr45_a_picture_fits_the_window_size_when_asked() {
        let shot = Shot {
            width: 4,
            height: 2,
            rgba: [[10u8, 20, 30, 255]; 8].concat(),
        };
        let view = View::new(4, 2, (1, 2));
        let fitted = fit(shot.clone(), ScreenshotSize::Window, &view);
        assert_eq!((fitted.width, fitted.height), (2, 1));
        assert_eq!(&fitted.rgba[..4], &[10, 20, 30, 255]);
        assert_eq!(fit(shot.clone(), ScreenshotSize::Android, &view), shot);
    }
}
