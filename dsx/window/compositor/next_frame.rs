//! A program's picture of an app whose window is minimized, the same on every host.
//!
//! A minimized window shows nothing: where the platform shares each frame in a surface of its
//! own, its frames stop and no surface is held for it, and elsewhere its last picture may be from
//! before it was minimized. The app itself goes on, so a picture of it is the next frame the
//! guest draws. The window manager keeps which pictures wait ([`MinimizedPictures`]): the frames
//! of a window are routed while one of them does, and stop again with the last, whether it was
//! answered, taken back, or went with its window. An app at rest draws nothing by itself, so the
//! guest is asked for the task's frame once the window can take it.
//!
//! The window host keeps the pictures its windows owe ([`NextFrames`]), and answers them from the
//! frame that comes next. It hears of a picture before the guest is asked for the frame, so that
//! frame always finds the picture waiting. One the app drew by itself just before answers it as
//! well: it is as much of now.

use std::collections::BTreeMap;

use super::task_windows::WindowChange;
use crate::screenshot::WindowPicture;
use crate::tasks::TaskRequest;

/// The pictures of minimized windows the window manager waits for: each one's task.
#[derive(Debug, Default)]
pub struct MinimizedPictures {
    waiting: BTreeMap<u64, i32>,
}

impl MinimizedPictures {
    pub fn new() -> MinimizedPictures {
        MinimizedPictures::default()
    }

    /// Makes each picture `changes` ask of a window that is `minimized` one of its next frame,
    /// and takes note of the pictures that end. Returns the tasks whose frame the guest is asked
    /// for once their windows were told and their frames have a route.
    pub fn asked(
        &mut self,
        changes: &mut [WindowChange],
        minimized: impl Fn(i32) -> bool,
    ) -> Vec<i32> {
        let mut ask = Vec::new();
        for change in changes {
            let WindowChange::Capture {
                task_id,
                capture_id,
                picture,
            } = change
            else {
                continue;
            };
            match picture {
                WindowPicture::Shown if minimized(*task_id) => {
                    *picture = WindowPicture::Next;
                    self.waiting.insert(*capture_id, *task_id);
                    ask.push(*task_id);
                }
                WindowPicture::Shown | WindowPicture::Next => {}
                WindowPicture::Ended => {
                    self.waiting.remove(capture_id);
                }
            }
        }
        ask
    }

    /// The service is told `request`: a picture it answers waits no longer.
    pub fn told(&mut self, request: &TaskRequest) {
        if let TaskRequest::AnswerCapture(answer) = request {
            self.waiting.remove(&answer.capture_id);
        }
    }

    /// Whether a picture waits for the next frame of task `task_id`: its frames have a route
    /// though its window is minimized.
    pub fn wait_for(&self, task_id: i32) -> bool {
        self.waiting.values().any(|waiting| *waiting == task_id)
    }

    /// Nobody waits for any picture now, as when the service started again: the changes that
    /// tell the windows so.
    pub fn end_all(&mut self) -> Vec<WindowChange> {
        std::mem::take(&mut self.waiting)
            .into_iter()
            .map(|(capture_id, task_id)| WindowChange::Capture {
                task_id,
                capture_id,
                picture: WindowPicture::Ended,
            })
            .collect()
    }
}

/// The pictures a window host answers from the next frame of their window, with what it answers
/// each one through (`T`).
#[derive(Debug)]
pub struct NextFrames<T = ()> {
    waiting: Vec<(i32, u64, T)>,
}

impl<T> Default for NextFrames<T> {
    fn default() -> NextFrames<T> {
        NextFrames {
            waiting: Vec::new(),
        }
    }
}

impl<T> NextFrames<T> {
    /// Picture `capture_id` is of the next frame of window `window`.
    pub fn wait(&mut self, window: i32, capture_id: u64, answer: T) {
        self.waiting.push((window, capture_id, answer));
    }

    /// Whether a picture waits for the next frame of `window`: only then is the frame read.
    pub fn wait_for(&self, window: i32) -> bool {
        self.waiting.iter().any(|(of, _, _)| *of == window)
    }

    /// The next frame of `window` is here, or none ever will be: the pictures it answers.
    pub fn take(&mut self, window: i32) -> Vec<(u64, T)> {
        let mut taken = Vec::new();
        let mut left = Vec::new();
        for (of, capture_id, answer) in std::mem::take(&mut self.waiting) {
            if of == window {
                taken.push((capture_id, answer));
            } else {
                left.push((of, capture_id, answer));
            }
        }
        self.waiting = left;
        taken
    }

    /// Picture `capture_id` is no longer waited for.
    pub fn ended(&mut self, capture_id: u64) {
        self.waiting
            .retain(|(_, waiting, _)| *waiting != capture_id);
    }
}

impl NextFrames {
    /// As [`NextFrames::take`], only the pictures' names.
    pub fn take_ids(&mut self, window: i32) -> Vec<u64> {
        self.take(window)
            .into_iter()
            .map(|(capture_id, ())| capture_id)
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::screenshot::FrameCapture;

    fn capture(task_id: i32, capture_id: u64, picture: WindowPicture) -> WindowChange {
        WindowChange::Capture {
            task_id,
            capture_id,
            picture,
        }
    }

    #[test]
    fn fr45_a_picture_of_a_minimized_window_is_of_its_next_frame() {
        let mut pictures = MinimizedPictures::new();
        let mut changes = [
            capture(7, 1, WindowPicture::Shown),
            capture(8, 2, WindowPicture::Shown),
        ];
        assert_eq!(pictures.asked(&mut changes, |task_id| task_id == 7), [7]);
        assert_eq!(
            changes,
            [
                capture(7, 1, WindowPicture::Next),
                capture(8, 2, WindowPicture::Shown)
            ]
        );
        assert!(pictures.wait_for(7));
        assert!(!pictures.wait_for(8), "a shown window has its frames");
    }

    #[test]
    fn fr45_a_minimized_window_is_used_until_its_last_picture_ends() {
        let mut pictures = MinimizedPictures::new();
        for capture_id in [1, 2] {
            pictures.asked(&mut [capture(7, capture_id, WindowPicture::Shown)], |_| {
                true
            });
        }
        pictures.told(&TaskRequest::AnswerCapture(FrameCapture::no_window(1)));
        assert!(pictures.wait_for(7));
        // The other is taken back: nobody waits for it any more.
        let asked = pictures.asked(&mut [capture(7, 2, WindowPicture::Ended)], |_| true);
        assert!(asked.is_empty());
        assert!(!pictures.wait_for(7));
    }

    #[test]
    fn fr45_no_picture_outlives_the_service_that_asked_for_it() {
        let mut pictures = MinimizedPictures::new();
        pictures.asked(&mut [capture(7, 1, WindowPicture::Shown)], |_| true);
        assert_eq!(pictures.end_all(), [capture(7, 1, WindowPicture::Ended)]);
        assert!(!pictures.wait_for(7));
        assert!(pictures.end_all().is_empty());
    }

    #[test]
    fn fr45_a_window_answers_its_next_frame_to_every_picture_that_waits_for_it() {
        let mut next = NextFrames::default();
        next.wait(7, 1, ());
        next.wait(8, 2, ());
        next.wait(7, 3, ());
        next.wait(7, 4, ());
        next.ended(3);
        assert!(next.wait_for(7));
        assert_eq!(next.take_ids(7), [1, 4]);
        assert!(!next.wait_for(7), "the frame after it is read for nobody");
        assert!(next.take_ids(7).is_empty());
        assert_eq!(next.take_ids(8), [2]);
    }
}
