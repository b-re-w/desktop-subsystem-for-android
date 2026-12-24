//! The local API's picture of one app's window ([`TakeScreenshot`](types::TakeScreenshot)): the
//! window manager reads the frame the task's window shows from the task's own buffer and gives
//! it here, so a window that is covered, minimized or on another monitor gives its app and
//! nothing else. A frame not known to hold no secure layer gives a black picture of the same
//! size instead, as the guest's own screenshots do.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{mpsc, Mutex, MutexGuard};
use std::time::Duration;

use dsx_protocol::host_api::types::{self, response, ErrorCode};
use dsx_transport::local::Peer;
use dsx_window::gestures::View;
use dsx_window::screenshot::{fit, secure_picture, CaptureAsk, FrameCapture, ScreenshotSize, Shot};
use dsx_window::tasks::TaskRequestError;

use crate::dispatch::{ApiService, UserGuest};
use crate::service::error;

/// How long a picture waits for a window manager that is there to read the window's frame,
/// which takes one frame at most: one that hangs holds its caller no longer than this.
pub const CAPTURE_WAIT: Duration = Duration::from_secs(5);

/// One picture that waits: where its answer goes, and how many window managers may still give
/// it.
struct Waiting {
    answer: mpsc::Sender<FrameCapture>,
    managers: usize,
}

/// A user's window managers and the pictures that wait for them.
#[derive(Default)]
struct UserCaptures {
    /// How many window managers of the user watch the tasks.
    managers: usize,
    waiting: HashMap<u64, Waiting>,
}

/// The pictures that wait for the window manager, and how many window managers of each user
/// watch the tasks, so a picture none would give is refused at once. Each picture is asked of
/// every window manager of its user, and the first that shows the task gives it; that no window
/// shows the task is the answer once every one of them said so or went away.
#[derive(Default)]
pub struct Captures {
    users: Mutex<HashMap<String, UserCaptures>>,
    next: AtomicU64,
}

impl Captures {
    fn lock(&self) -> MutexGuard<'_, HashMap<String, UserCaptures>> {
        self.users.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// A window manager of `user` watches the tasks from now on.
    pub(crate) fn join(&self, user: &str) {
        self.lock().entry(user.to_string()).or_default().managers += 1;
    }

    /// A window manager of `user` went away. A picture no other can give ends its wait now: its
    /// sender goes.
    pub(crate) fn leave(&self, user: &str) {
        let mut users = self.lock();
        let Some(captures) = users.get_mut(user) else {
            return;
        };
        captures.managers = captures.managers.saturating_sub(1);
        captures.waiting.retain(|_, waiting| {
            waiting.managers = waiting.managers.saturating_sub(1);
            waiting.managers > 0
        });
        if captures.managers == 0 {
            users.remove(user);
        }
    }

    /// A new picture of `user` and where it comes; `None` while no window manager of the user
    /// watches the tasks.
    fn begin(&self, user: &str) -> Option<(u64, mpsc::Receiver<FrameCapture>)> {
        let mut users = self.lock();
        let captures = users.get_mut(user).filter(|user| user.managers > 0)?;
        let capture_id = self.next.fetch_add(1, Ordering::Relaxed) + 1;
        let (answer, answered) = mpsc::channel();
        captures.waiting.insert(
            capture_id,
            Waiting {
                answer,
                managers: captures.managers,
            },
        );
        Some((capture_id, answered))
    }

    /// The picture `capture_id` of `user` waits for nothing any more.
    fn end(&self, user: &str, capture_id: u64) {
        if let Some(captures) = self.lock().get_mut(user) {
            captures.waiting.remove(&capture_id);
        }
    }

    /// A window manager of `user` answered. That it shows no window counts only once every
    /// window manager asked said so.
    fn answer(&self, user: &str, frame: FrameCapture) {
        let mut users = self.lock();
        let Some(captures) = users.get_mut(user) else {
            return;
        };
        let Some(waiting) = captures.waiting.get_mut(&frame.capture_id) else {
            return;
        };
        if frame.no_window && waiting.managers > 1 {
            waiting.managers -= 1;
            return;
        }
        if let Some(waiting) = captures.waiting.remove(&frame.capture_id) {
            let _ = waiting.answer.send(frame);
        }
    }
}

/// A scale that came as a number, as the ratio of whole pixels a window keeps. Its steps are far
/// below a pixel of any window, so a point near its far edge is still the same point.
fn ratio(scale: f32) -> (u32, u32) {
    const PARTS: u32 = 1 << 20;
    ((scale.max(0.0) * PARTS as f32).round() as u32, PARTS)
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
        let frame = FrameCapture {
            capture_id: answer.capture_id,
            png: answer.png,
            width: answer.width,
            height: answer.height,
            scale: ratio(answer.scale),
            no_secure_layer: answer.no_secure_layer,
            no_window: answer.no_window,
            error: answer.error,
        };
        self.captures().answer(&peer.user, frame);
        response::Body::Done(types::Done {})
    }

    /// Answers TakeScreenshot.
    pub(crate) fn take_screenshot(
        &self,
        peer: &Peer,
        take: &types::TakeScreenshot,
    ) -> response::Body {
        let ask = if take.scale_only {
            CaptureAsk::Scale
        } else {
            CaptureAsk::Frame
        };
        let frame = match self.ask_window(peer, take.task_id, ask) {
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

    /// Asks the window manager for the frame the window of task `task_id` shows (or, as `ask`
    /// says, only the scale it shows the task at) and waits for its answer. The guest is ready
    /// for the program that asks first, so what the window shows is the app as it runs. A
    /// picture that ends without an answer is taken back from the window manager, which then
    /// holds nothing for it.
    fn ask_window(
        &self,
        peer: &Peer,
        task_id: i32,
        ask: CaptureAsk,
    ) -> Result<FrameCapture, Refused> {
        let guest = self
            .guests()
            .guest(&peer.user)
            .map_err(|why| Box::new(error(ErrorCode::Unavailable, why)))?;
        guest.ready_task(task_id);
        let Some((capture_id, answer)) = self.captures().begin(&peer.user) else {
            return Err(Box::new(error(
                ErrorCode::NoWindow,
                "no window manager of yours shows windows; sign in to your desktop".into(),
            )));
        };
        let refused = |code, why| {
            self.captures().end(&peer.user, capture_id);
            Err(Box::new(error(code, why)))
        };
        match guest.capture_frame(task_id, capture_id, ask) {
            Ok(true) => {}
            Ok(false) => {
                return refused(ErrorCode::NoWindow, format!("there is no task {task_id}"));
            }
            Err(TaskRequestError::NotRunning(why)) => return refused(ErrorCode::NotRunning, why),
            Err(TaskRequestError::Failed(why)) => return refused(ErrorCode::Unavailable, why),
        }
        let frame = match answer.recv_timeout(CAPTURE_WAIT) {
            Ok(frame) => frame,
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                return refused(
                    ErrorCode::NoWindow,
                    format!("the window manager went away before it gave task {task_id}'s window"),
                );
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                // A task that went meanwhile took its window and the picture with it.
                let _ = guest.capture_frame(task_id, capture_id, CaptureAsk::Ended);
                return refused(
                    ErrorCode::Unavailable,
                    format!("the window manager did not answer for the window of task {task_id}"),
                );
            }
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
    fn fr45_a_windows_scale_keeps_its_far_edge() {
        for scale in [(1537, 1920), (2, 3), (3839, 3840), (5, 4)] {
            let (width, height) = (7680, 4320);
            let window = View::new(width, height, scale);
            let given = View::new(width, height, ratio(window.scale));
            assert_eq!(given.window_size(), window.window_size(), "{scale:?}");
        }
        assert_eq!(View::new(1, 1, ratio(0.0)).scale, 1.0);
    }

    #[test]
    fn fr45_a_picture_waits_only_for_a_window_manager_that_can_give_it() {
        let captures = Captures::default();
        assert!(captures.begin("a").is_none());
        captures.join("a");
        captures.join("a");
        assert!(captures.begin("b").is_none());
        // One shows no window for the task; the other's answer still counts.
        let (id, answer) = captures.begin("a").unwrap();
        captures.answer("a", FrameCapture::no_window(id));
        assert_eq!(answer.try_recv(), Err(mpsc::TryRecvError::Empty));
        captures.answer("a", FrameCapture::failed(id, "why".into()));
        assert_eq!(answer.recv().unwrap().error, "why");
        // With the last one gone the wait is over at once.
        let (_, answer) = captures.begin("a").unwrap();
        captures.leave("a");
        assert_eq!(answer.try_recv(), Err(mpsc::TryRecvError::Empty));
        captures.leave("a");
        assert_eq!(answer.try_recv(), Err(mpsc::TryRecvError::Disconnected));
        assert!(captures.begin("a").is_none());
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
