//! The requests on their way to the guest, as the sizes of a live resize need them: folded
//! together, and paced to the rate the app draws.
//!
//! A window asks for a new size every few milliseconds while the user drags its edge, and each
//! request is a round trip to the guest. Sent one after the other they queue up: the guest
//! worked through every size the user had dragged past, and the size the drag ended on was
//! drawn seconds after the mouse went up. So only the latest size of a task is kept, and it
//! goes once a frame of the size before has been drawn (or after a short patience).

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use dsx_protocol::queue::Receiver;

use super::resize_pacing::ResizePacer;
use crate::tasks::{coalesce, TaskRequest};

/// A task id and the size, in pixels, one of its frames was drawn at.
type DrawnSize = (i32, (u32, u32));

/// Wakes the thread that sends the requests ([`Receiver::waker`]).
type Wake = Arc<dyn Fn() + Send + Sync>;

/// What the request thread is told of the frames the apps drew.
#[derive(Default)]
struct Drawn {
    /// The latest frame of each task since the request thread last looked.
    latest: Vec<DrawnSize>,
    /// The frames among them that a size in the guest waited for, whatever came after them.
    answers: Vec<DrawnSize>,
    /// The sizes sent to the guest that no frame has come of.
    waited: Vec<DrawnSize>,
    /// The tasks a newer size is held back of, for which the thread is woken.
    held: BTreeSet<i32>,
    wake: Option<Wake>,
}

impl fmt::Debug for Drawn {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Drawn")
            .field("latest", &self.latest)
            .field("waited", &self.waited)
            .field("held", &self.held)
            .finish_non_exhaustive()
    }
}

/// The frames the apps drew since the request thread last looked: task and size.
///
/// The frame that a held size waits for wakes that thread as it is reported; no other frame
/// does, and the thread looks at nothing on a timer.
///
/// Clones share one list: the thread that receives the frames keeps a clone and reports each
/// one, and the [`ResizeQueue`] made from another clone sees them. Two lists never mix.
#[derive(Clone, Default, Debug)]
pub struct DrawnFrames {
    drawn: Arc<Mutex<Drawn>>,
    /// What the window manager is told, apart from the sizes the request thread takes.
    arrived: Arc<Mutex<Arrived>>,
}

/// What the window manager is told of the frames that reached a window.
#[derive(Default)]
struct Arrived {
    /// The size of the latest frame of each task since the window manager last looked
    /// ([`DrawnFrames::take_arrived`]).
    latest: BTreeMap<i32, (u32, u32)>,
    /// The frames it waited for that came since, whatever came after them.
    answers: BTreeMap<i32, (u32, u32)>,
    /// The frame it waits for of each task ([`DrawnFrames::wake_for`]).
    awaited: BTreeMap<i32, (u32, u32)>,
    wake: Option<Wake>,
}

impl fmt::Debug for Arrived {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Arrived")
            .field("latest", &self.latest)
            .field("answers", &self.answers)
            .field("awaited", &self.awaited)
            .finish_non_exhaustive()
    }
}

impl DrawnFrames {
    pub fn new() -> DrawnFrames {
        DrawnFrames::default()
    }

    /// The app of `task_id` drew a frame of `size`: a size held back for it may go. Only the
    /// latest frame of a task is kept.
    pub fn frame_drawn(&self, task_id: i32, size: (u32, u32)) {
        let mut drawn = self.lock();
        match drawn.latest.iter_mut().find(|(id, _)| *id == task_id) {
            Some(entry) => entry.1 = size,
            None => drawn.latest.push((task_id, size)),
        }
        let waited = drawn.waited.len();
        drawn.waited.retain(|waited| *waited != (task_id, size));
        let mut wake = None;
        if drawn.waited.len() != waited {
            drawn.answers.push((task_id, size));
            if drawn.held.contains(&task_id) {
                wake = drawn.wake.clone();
            }
        }
        drop(drawn);
        if let Some(wake) = wake {
            wake();
        }
        self.frame_arrived(task_id, size);
    }

    /// A frame of `task_id`, of `size`, reached its window, or is kept to be shown the moment
    /// the window is ready: the window has a frame, and need not ask the guest for one. The
    /// frame the window manager waits for wakes it.
    pub fn frame_arrived(&self, task_id: i32, size: (u32, u32)) {
        let mut arrived = self.arrivals();
        arrived.latest.insert(task_id, size);
        if arrived.awaited.get(&task_id) != Some(&size) {
            return;
        }
        arrived.awaited.remove(&task_id);
        arrived.answers.insert(task_id, size);
        let wake = arrived.wake.clone();
        drop(arrived);
        if let Some(wake) = wake {
            wake();
        }
    }

    /// The tasks a frame arrived for since the last call, each with the size of its latest one,
    /// after the one waited for ([`await_frames`](Self::await_frames)) when that came before.
    pub fn take_arrived(&self) -> Vec<(i32, (u32, u32))> {
        let mut arrived = self.arrivals();
        let mut taken: Vec<_> = std::mem::take(&mut arrived.answers).into_iter().collect();
        taken.extend(std::mem::take(&mut arrived.latest));
        taken
    }

    /// `wake` wakes the window manager when a frame it waits for comes.
    pub fn wake_for(&self, wake: impl Fn() + Send + Sync + 'static) {
        self.arrivals().wake = Some(Arc::new(wake));
    }

    /// The window manager waits for a frame of each of `awaited`, and for no other. True when
    /// one of them came since the last [`take_arrived`](Self::take_arrived): the caller looks
    /// again instead of waiting to be woken for it.
    pub fn await_frames(&self, awaited: BTreeMap<i32, (u32, u32)>) -> bool {
        let mut arrived = self.arrivals();
        let came = awaited.iter().any(|(task_id, size)| {
            [&arrived.latest, &arrived.answers]
                .iter()
                .any(|came| came.get(task_id) == Some(size))
        });
        arrived.awaited = awaited;
        came
    }

    fn arrivals(&self) -> MutexGuard<'_, Arrived> {
        self.arrived.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn lock(&self) -> MutexGuard<'_, Drawn> {
        self.drawn.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn take(&self) -> Vec<DrawnSize> {
        let mut drawn = self.lock();
        let mut taken = std::mem::take(&mut drawn.answers);
        taken.append(&mut drawn.latest);
        taken
    }

    /// The guest has the sizes `waited`, and newer ones of the tasks `held` wait for a frame of
    /// them. True when such a frame came since the last [`take`](Self::take): the caller looks
    /// again instead of waiting to be woken for it.
    fn wait_for(&self, waited: Vec<DrawnSize>, held: BTreeSet<i32>) -> bool {
        let mut drawn = self.lock();
        let came = waited.iter().any(|size| {
            held.contains(&size.0) && (drawn.latest.contains(size) || drawn.answers.contains(size))
        });
        drawn.waited = waited;
        drawn.held = held;
        came
    }
}

/// Folds and paces requests.
pub struct ResizeQueue {
    drawn: DrawnFrames,
    pacer: ResizePacer,
    held: Vec<TaskRequest>,
}

/// The task whose size `request` asks for.
fn resized_task(request: &TaskRequest) -> Option<i32> {
    match request {
        TaskRequest::Resize { task_id, .. } => Some(*task_id),
        _ => None,
    }
}

impl ResizeQueue {
    /// A queue that learns which frames were drawn from `drawn`.
    pub fn new(drawn: DrawnFrames) -> ResizeQueue {
        ResizeQueue {
            drawn,
            pacer: ResizePacer::new(),
            held: Vec::new(),
        }
    }

    /// The frame a held size waits for ends the wait of `requests`
    /// ([`Receiver::recv_or_woken`]), the queue this one's requests come from.
    pub fn woken_through<T: Send + 'static>(self, requests: &Receiver<T>) -> ResizeQueue {
        self.drawn.lock().wake = Some(requests.waker());
        self
    }

    /// How long the thread may wait for a request or for the frame a held size waits for,
    /// before a held size goes without it; `None` while nothing is held.
    pub fn patience_left(&self, now: Instant) -> Option<Duration> {
        self.held
            .iter()
            .filter_map(resized_task)
            .map(|task_id| self.pacer.wait_left(task_id, now).unwrap_or(Duration::ZERO))
            .min()
    }

    /// Whether sizes are held back for a frame.
    pub fn waiting(&self) -> bool {
        !self.held.is_empty()
    }

    /// The requests held back for a frame.
    pub fn held(&self) -> &[TaskRequest] {
        &self.held
    }

    /// `incoming` joins what is held: returns what goes to the guest now, in order. Held sizes
    /// come first, so a newer size of the same task replaces them. A size that ends a drag
    /// (not live) always goes.
    pub fn step(&mut self, incoming: Vec<TaskRequest>, now: Instant) -> Vec<TaskRequest> {
        let mut waiting = std::mem::take(&mut self.held);
        waiting.extend(incoming);
        let mut gone = Vec::new();
        loop {
            for (task_id, size) in self.drawn.take() {
                self.pacer.frame_drawn(task_id, size);
            }
            let (go, held) = self.pacer.pace(coalesce(waiting), now);
            gone.extend(go);
            let tasks = held.iter().filter_map(resized_task).collect();
            if !self
                .drawn
                .wait_for(self.pacer.waited_for().collect(), tasks)
            {
                self.held = held;
                return gone;
            }
            // The frame came while the sizes were looked at: nobody is woken for it.
            waiting = held;
        }
    }
}

/// Waits for the next requests: one, and whatever else is queued by then. With sizes held for
/// a frame, `patience` is how long they still wait for it
/// ([`ResizeQueue::patience_left`]): the frame wakes the thread, and the batch may be empty then
/// or once that time is over. Without, it waits until a request comes. `None` when the senders are gone.
pub fn next_batch<T>(requests: &Receiver<T>, patience: Option<Duration>) -> Option<Vec<T>> {
    let mut batch = Vec::new();
    match patience {
        Some(patience) => batch.extend(requests.recv_or_woken(patience).ok()?),
        None => batch.push(requests.recv().ok()?),
    }
    batch.extend(requests.try_iter());
    Some(batch)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fr7_requests_are_waited_for_together_and_a_closed_queue_ends_the_wait() {
        let (sender, receiver) = dsx_protocol::queue::channel();
        sender.send(1).unwrap();
        sender.send(2).unwrap();
        assert_eq!(next_batch(&receiver, None), Some(vec![1, 2]));
        // With sizes held, the frame they wait for ends the wait with an empty batch, and so
        // does the end of their patience.
        let long = Some(Duration::from_secs(60));
        receiver.waker()();
        assert_eq!(next_batch(&receiver, long), Some(vec![]));
        assert_eq!(next_batch(&receiver, Some(Duration::ZERO)), Some(vec![]));
        drop(sender);
        assert_eq!(next_batch(&receiver, long), None);
        assert_eq!(next_batch(&receiver, None), None);
    }

    fn live_of(task_id: i32, width: u32) -> TaskRequest {
        TaskRequest::Resize {
            task_id,
            width,
            height: 600,
            live: true,
        }
    }

    fn live(width: u32) -> TaskRequest {
        live_of(7, width)
    }

    #[test]
    fn fr4_a_drag_of_a_hundred_sizes_sends_one_and_then_the_latest() {
        let start = Instant::now();
        let drawn = DrawnFrames::new();
        let mut queue = ResizeQueue::new(drawn.clone());
        let first = queue.step(vec![live(601)], start);
        assert_eq!(first, vec![live(601)]);
        // The user drags on while the app draws the first size: nothing more goes.
        for (n, width) in (602..700).enumerate() {
            let later = start + Duration::from_millis(n as u64);
            assert!(queue.step(vec![live(width)], later).is_empty());
        }
        assert!(queue.waiting());
        assert_eq!(queue.held(), &[live(699)]);
        // The app drew the first size: only the latest of the rest goes.
        drawn.frame_drawn(7, (601, 600));
        let next = queue.step(Vec::new(), start + Duration::from_millis(120));
        assert_eq!(next, vec![live(699)]);
        assert!(!queue.waiting());
    }

    #[test]
    fn fr4_the_size_that_ends_a_drag_goes_at_once() {
        let start = Instant::now();
        let mut queue = ResizeQueue::new(DrawnFrames::new());
        queue.step(vec![live(601)], start);
        let end = TaskRequest::Resize {
            task_id: 7,
            width: 900,
            height: 600,
            live: false,
        };
        assert_eq!(
            queue.step(
                vec![live(650), end.clone()],
                start + Duration::from_millis(5)
            ),
            vec![end]
        );
    }

    #[test]
    fn fr4_a_held_size_goes_after_the_patience_without_a_drawn_frame() {
        let start = Instant::now();
        let mut queue = ResizeQueue::new(DrawnFrames::new());
        queue.step(vec![live(601)], start);
        assert!(queue
            .step(vec![live(650)], start + Duration::from_millis(5))
            .is_empty());
        let later = start + super::super::resize_pacing::PATIENCE;
        assert_eq!(queue.step(Vec::new(), later), vec![live(650)]);
    }

    #[test]
    fn fr4_only_the_frame_a_held_size_waits_for_wakes_the_request_thread() {
        let start = Instant::now();
        let drawn = DrawnFrames::new();
        let mut queue = ResizeQueue::new(drawn.clone());
        let wakes = Arc::new(Mutex::new(0));
        let counted = Arc::clone(&wakes);
        drawn.lock().wake = Some(Arc::new(move || *counted.lock().unwrap() += 1));
        let wakes = || *wakes.lock().unwrap();
        assert_eq!(queue.patience_left(start), None);

        // Nothing is held: the frame of the size sent wakes nobody.
        queue.step(vec![live(601)], start);
        drawn.frame_drawn(7, (601, 600));
        assert_eq!(wakes(), 0);

        // A newer size is held: only a frame of the size before wakes the thread, once.
        queue.step(vec![live(610)], start);
        assert!(queue.step(vec![live(620)], start).is_empty());
        drawn.frame_drawn(7, (601, 600));
        drawn.frame_drawn(8, (610, 600));
        assert_eq!(wakes(), 0);
        drawn.frame_drawn(7, (610, 600));
        drawn.frame_drawn(7, (610, 600));
        assert_eq!(wakes(), 1);
        // A later frame of another size does not take that answer away.
        drawn.frame_drawn(7, (601, 600));
        assert_eq!(queue.step(Vec::new(), start), vec![live(620)]);
        assert_eq!(queue.patience_left(start), None);
    }

    #[test]
    fn fr4_a_held_size_is_waited_for_no_longer_than_the_patience_left() {
        let start = Instant::now();
        let mut queue = ResizeQueue::new(DrawnFrames::new());
        queue.step(vec![live_of(1, 601)], start);
        let later = start + Duration::from_millis(60);
        queue.step(vec![live_of(2, 601)], later);
        queue.step(vec![live_of(1, 650), live_of(2, 650)], later);
        assert_eq!(
            queue.patience_left(later),
            Some(super::super::resize_pacing::PATIENCE - Duration::from_millis(60))
        );
    }

    #[test]
    fn fr4_the_awaited_frame_ends_the_request_threads_wait() {
        let start = Instant::now();
        let (_requests, received) = dsx_protocol::queue::channel::<TaskRequest>();
        let drawn = DrawnFrames::new();
        let mut queue = ResizeQueue::new(drawn.clone()).woken_through(&received);
        queue.step(vec![live(601)], start);
        queue.step(vec![live(650)], start);
        let frames = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(20));
            drawn.frame_drawn(7, (601, 600));
        });
        assert_eq!(received.recv_or_woken(Duration::from_secs(60)), Ok(None));
        assert!(start.elapsed() < Duration::from_secs(30));
        assert_eq!(queue.step(Vec::new(), start), vec![live(650)]);
        frames.join().unwrap();
    }

    #[test]
    fn fr4_drawn_frames_of_two_queues_do_not_mix() {
        let start = Instant::now();
        let first_drawn = DrawnFrames::new();
        let mut first = ResizeQueue::new(first_drawn.clone());
        let mut second = ResizeQueue::new(DrawnFrames::new());
        for queue in [&mut first, &mut second] {
            queue.step(vec![live(601)], start);
            queue.step(vec![live(650)], start + Duration::from_millis(5));
        }
        // Only the first queue's frames were reported: the second still waits.
        first_drawn.frame_drawn(7, (601, 600));
        let soon = start + Duration::from_millis(10);
        assert_eq!(first.step(Vec::new(), soon), vec![live(650)]);
        assert!(second.step(Vec::new(), soon).is_empty());
        assert!(second.waiting());
    }

    #[test]
    fn fr4_tasks_are_paced_on_their_own() {
        let start = Instant::now();
        let drawn = DrawnFrames::new();
        let mut queue = ResizeQueue::new(drawn.clone());
        queue.step(vec![live_of(1, 601)], start);
        let soon = start + Duration::from_millis(5);
        // Another task's drag is not held back by the first one's wait.
        assert_eq!(
            queue.step(vec![live_of(2, 700), live_of(1, 650)], soon),
            vec![live_of(2, 700)]
        );
        // A frame of another size than the one waited for does not release it.
        drawn.frame_drawn(1, (999, 600));
        assert!(queue.step(Vec::new(), soon).is_empty());
    }
}
