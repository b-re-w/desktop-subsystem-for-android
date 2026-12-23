//! The local API's picture of one app's window ([`TakeScreenshot`](types::TakeScreenshot)): the
//! window manager reads the frame the task's window shows from the task's own buffer and gives
//! it here, so a window that is covered, minimized or on another monitor gives its app and
//! nothing else. A frame not known to hold no secure layer gives a black picture of the same
//! size instead, as the guest's own screenshots do.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{mpsc, Mutex};
use std::time::Duration;

use dsx_protocol::host_api::types::{self, response, ErrorCode};
use dsx_transport::local::Peer;
use dsx_window::gestures::View;
use dsx_window::screenshot::{fit, secure_picture, FrameCapture, ScreenshotSize, Shot};
use dsx_window::tasks::TaskRequestError;

use crate::dispatch::{ApiService, UserGuest};
use crate::service::error;

/// How long a picture waits for the window manager to read the window's frame. Reading takes
/// one frame at most; a window manager that has gone answers at once.
pub const CAPTURE_WAIT: Duration = Duration::from_secs(5);

/// The pictures that wait for the window manager.
#[derive(Default)]
pub struct Captures {
    /// By user and picture.
    waiting: Mutex<HashMap<(String, u64), mpsc::Sender<FrameCapture>>>,
    next: AtomicU64,
}

/// The answer that says why there is no picture. Boxed: an answer is large.
type Refused = Box<response::Body>;

/// `shot` as a PNG.
fn png_of(shot: Shot) -> Vec<u8> {
    dsx_base::png::encode(
        &dsx_base::png::Rgba {
            width: shot.width,
            height: shot.height,
            pixels: shot.rgba,
        },
        false,
    )
}

/// The picture of `frame` in `size`.
fn picture(frame: FrameCapture, size: types::ScreenshotSize) -> Result<types::Screenshot, String> {
    // The guest's rule: a secure screen never shows in a screenshot. The frame itself says it
    // holds none; one that says nothing came without its pixels.
    let secure = !frame.no_secure_layer;
    let shot = if secure {
        secure_picture(frame.width, frame.height)
    } else {
        let image = dsx_base::png::decode(&frame.png)
            .map_err(|why| format!("the window manager's picture could not be read: {why}"))?;
        Shot {
            width: image.width,
            height: image.height,
            rgba: image.pixels,
        }
    };
    let view = View::new(shot.width, shot.height, frame.scale);
    let size = match size {
        types::ScreenshotSize::Android => ScreenshotSize::Android,
        types::ScreenshotSize::Window => ScreenshotSize::Window,
    };
    let shot = fit(shot, size, &view);
    Ok(types::Screenshot {
        width: shot.width,
        height: shot.height,
        png: png_of(shot),
        android_width: view.width,
        android_height: view.height,
        scale: view.scale,
        secure,
    })
}

impl<U: ?Sized + UserGuest + 'static> ApiService<U> {
    /// Answers AnswerCaptureFrame: the window manager gives the frame a window showed to the
    /// picture that waits for it.
    pub(crate) fn answer_capture_frame(
        &self,
        peer: &Peer,
        answer: types::AnswerCaptureFrame,
    ) -> response::Body {
        let waiting = self
            .captures()
            .waiting
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&(peer.user.clone(), answer.capture_id));
        if let Some(waiting) = waiting {
            // The scale comes as a number; the window keeps it as a ratio of whole pixels.
            let scale = ((answer.scale.max(0.0) * 1000.0).round() as u32, 1000);
            let _ = waiting.send(FrameCapture {
                capture_id: answer.capture_id,
                png: answer.png,
                width: answer.width,
                height: answer.height,
                scale,
                no_secure_layer: answer.no_secure_layer,
                no_window: answer.no_window,
                error: answer.error,
            });
        }
        response::Body::Done(types::Done {})
    }

    /// Answers TakeScreenshot.
    pub(crate) fn take_screenshot(
        &self,
        peer: &Peer,
        take: &types::TakeScreenshot,
    ) -> response::Body {
        let frame = match self.ask_window(peer, take.task_id, take.scale_only) {
            Ok(frame) => frame,
            Err(refused) => return *refused,
        };
        if take.scale_only {
            return response::Body::Screenshot(types::Screenshot {
                scale: frame.scale_factor(),
                ..types::Screenshot::default()
            });
        }
        match picture(frame, take.size()) {
            Ok(picture) => response::Body::Screenshot(picture),
            Err(why) => error(ErrorCode::Unavailable, why),
        }
    }

    /// Asks the window manager for the frame the window of task `task_id` shows (`scale_only`:
    /// only the scale it shows the task at) and waits for its answer.
    fn ask_window(
        &self,
        peer: &Peer,
        task_id: i32,
        scale_only: bool,
    ) -> Result<FrameCapture, Refused> {
        let guest = self
            .guests()
            .guest(&peer.user)
            .map_err(|why| Box::new(error(ErrorCode::Unavailable, why)))?;
        let capture_id = self.captures().next.fetch_add(1, Ordering::SeqCst) + 1;
        let key = (peer.user.clone(), capture_id);
        let (tx, rx) = mpsc::channel();
        self.captures()
            .waiting
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(key.clone(), tx);
        let refused = |code, why| {
            self.captures()
                .waiting
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&key);
            Err(Box::new(error(code, why)))
        };
        match guest.capture_frame(task_id, capture_id, scale_only) {
            Ok(true) => {}
            Ok(false) => {
                return refused(ErrorCode::NoWindow, format!("there is no task {task_id}"));
            }
            Err(TaskRequestError::NotRunning(why)) => return refused(ErrorCode::NotRunning, why),
            Err(TaskRequestError::Failed(why)) => return refused(ErrorCode::Unavailable, why),
        }
        let Ok(frame) = rx.recv_timeout(CAPTURE_WAIT) else {
            return refused(
                ErrorCode::NoWindow,
                format!(
                    "no window manager of yours answered for the window of task {task_id}; sign \
                     in to your desktop"
                ),
            );
        };
        if frame.no_window {
            return refused(
                ErrorCode::NoWindow,
                format!("the window manager shows no window for task {task_id}"),
            );
        }
        if !frame.error.is_empty() {
            return refused(ErrorCode::Unavailable, frame.error);
        }
        Ok(frame)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fr45_a_frame_nobody_spoke_for_is_a_black_picture_of_its_size() {
        let frame = FrameCapture::of(1, (4, 2), (1, 2), false, || panic!("no picture is made"));
        let shown = picture(frame, types::ScreenshotSize::Android).unwrap();
        assert!(shown.secure);
        assert_eq!((shown.width, shown.height, shown.scale), (4, 2, 0.5));
        let image = dsx_base::png::decode(&shown.png).unwrap();
        assert!(image.pixels.chunks_exact(4).all(|p| p == [0, 0, 0, 0xff]));
    }

    #[test]
    fn fr45_a_picture_comes_in_the_guests_pixels_or_the_windows() {
        let frame = FrameCapture::of(1, (4, 2), (1, 2), true, || {
            Ok(png_of(Shot {
                width: 4,
                height: 2,
                rgba: [[10u8, 20, 30, 255]; 8].concat(),
            }))
        });
        let android = picture(frame.clone(), types::ScreenshotSize::Android).unwrap();
        assert_eq!((android.width, android.height), (4, 2));
        let window = picture(frame, types::ScreenshotSize::Window).unwrap();
        assert_eq!((window.width, window.height), (2, 1));
        assert_eq!((window.android_width, window.android_height), (4, 2));
        assert!(!window.secure);
    }
}
