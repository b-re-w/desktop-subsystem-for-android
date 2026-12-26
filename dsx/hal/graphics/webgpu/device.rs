//! A VkDevice and its one queue: what is submitted runs in its order, each when what it waits
//! for has happened.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::future::Future;
use std::pin::Pin;
use std::rc::Rc;
use std::sync::atomic::Ordering;
use std::task::{Context, Poll};
use std::time::Duration;

use crate::commands::Replay;
use crate::done::{either, Signal};
use crate::gpu::Gpu;
use crate::objects::{Fence, Objects, Semaphore};

pub type Task = Pin<Box<dyn Future<Output = ()>>>;

/// What runs the executor's tasks: a browser's own loop, or a test's.
pub trait Platform {
    fn spawn(&self, task: Task);
    /// Happens once the time is over.
    fn sleep(&self, time: Duration) -> Signal;
    fn log(&self, line: &str);
}

#[cfg(target_arch = "wasm32")]
#[path = "device.wasmJs.rs"]
pub mod page;

pub struct Submit {
    /// The semaphores, and the values of those that count.
    pub waits: Vec<(Rc<Semaphore>, u64)>,
    pub buffers: Vec<u64>,
    pub signals: Vec<(Rc<Semaphore>, u64)>,
}

enum Job {
    Submit(Submit),
    /// Everything before it is with the GPU.
    Fence(Signal),
    Mark(Signal),
    /// The same, for a picture that is shown.
    Show(Signal),
}

pub struct Device {
    pub gpu: Rc<Gpu>,
    pub queue: u64,
    platform: Rc<dyn Platform>,
    objects: Rc<RefCell<Objects>>,
    jobs: RefCell<VecDeque<Job>>,
    running: Cell<bool>,
    /// Happens when something went wrong that a picture would show.
    pub lost: Signal,
    /// Happens when a picture goes to the screen. From then on all it needs must have been
    /// asked for, so a wait for what the app has yet to signal is an app's that never will.
    shown: Signal,
}

/// Runs a future and has the GPU say what of it was wrong. Scopes are a stack that all of the
/// page shares, so one is open only while the future itself runs, never while it waits.
struct Watched<F> {
    inner: Pin<Box<F>>,
    device: Rc<Device>,
}

impl<F: Future> Future for Watched<F> {
    type Output = F::Output;

    fn poll(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<F::Output> {
        let device = self.device.clone();
        device.guarded(|| self.inner.as_mut().poll(context))
    }
}

impl Device {
    pub fn new(
        gpu: Rc<Gpu>,
        platform: Rc<dyn Platform>,
        objects: Rc<RefCell<Objects>>,
        queue: u64,
    ) -> Device {
        Device {
            gpu,
            queue,
            platform,
            objects,
            jobs: RefCell::default(),
            running: Cell::new(false),
            lost: Signal::new(),
            shown: Signal::new(),
        }
    }

    /// Does `what` on the GPU, and loses the device if the GPU objects or has no room.
    pub fn guarded<T>(self: &Rc<Self>, what: impl FnOnce() -> T) -> T {
        let gpu = &self.gpu.device;
        let room = gpu.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
        let right = gpu.push_error_scope(wgpu::ErrorFilter::Validation);
        let out = what();
        let right = right.pop();
        let room = room.pop();
        let told = self.clone();
        self.platform.spawn(Box::pin(async move {
            let wrong = match right.await {
                Some(why) => Some(why),
                None => room.await,
            };
            if let Some(why) = wrong {
                told.lose(&why.to_string());
            }
        }));
        out
    }

    /// Gives up on the device, which the app is told: a frame that cannot be drawn right is
    /// never drawn wrong.
    pub fn lose(&self, why: &str) {
        if !self.lost.is_done() {
            self.platform
                .log(&format!("a Vulkan device is lost: {why}"));
            self.lost.fire();
        }
    }

    /// Its process is gone: whatever still waits waits no more.
    pub fn end(&self) {
        self.lost.fire();
    }

    /// Happens when either the device or the GPU under it is lost.
    pub async fn is_gone(&self) {
        either(self.lost.done(), self.gpu.lost.done()).await;
    }

    pub fn is_lost(&self) -> bool {
        self.lost.is_done() || self.gpu.lost.is_done()
    }

    /// Runs `inner`, which works on this device, and loses the device if the GPU objects.
    pub fn watched<F: Future>(self: &Rc<Self>, inner: F) -> impl Future<Output = F::Output> {
        Watched {
            inner: Box::pin(inner),
            device: self.clone(),
        }
    }

    pub fn submit(self: &Rc<Self>, one: Submit) {
        self.push(Job::Submit(one));
    }

    /// The fence is signalled once the GPU has finished all submitted before.
    pub fn fence(self: &Rc<Self>, fence: &Fence) {
        self.push(Job::Fence(fence.signal()));
    }

    /// The last submission's picture goes to whoever shows it, once this has happened.
    pub fn show(self: &Rc<Self>) -> Signal {
        let ready = Signal::new();
        self.push(Job::Show(ready.clone()));
        self.shown.fire();
        ready
    }

    /// Happens once all that was submitted before is handed to the GPU.
    pub fn handed_over(self: &Rc<Self>) -> Signal {
        let mark = Signal::new();
        if self.jobs.borrow().is_empty() && !self.running.get() {
            mark.fire();
        } else {
            self.push(Job::Mark(mark.clone()));
        }
        mark
    }

    fn push(self: &Rc<Self>, job: Job) {
        self.jobs.borrow_mut().push_back(job);
        if !self.running.replace(true) {
            let device = self.clone();
            self.platform.spawn(Box::pin(async move {
                device.run().await;
            }));
        }
    }

    async fn run(self: Rc<Self>) {
        loop {
            let job = self.jobs.borrow_mut().pop_front();
            let Some(job) = job else { break };
            match job {
                Job::Submit(one) => self.one(one).await,
                Job::Fence(signal) => {
                    self.gpu.queue.on_submitted_work_done(move || signal.fire());
                }
                Job::Mark(mark) | Job::Show(mark) => mark.fire(),
            }
        }
        self.running.set(false);
    }

    /// Waits for what one queue alone cannot bring: an app's own signal.
    async fn signalled(&self, what: impl Future<Output = ()>) {
        let seen = self.shown.count();
        let behind = |job: &Job| matches!(job, Job::Show(_));
        let is_shown = self.jobs.borrow().iter().any(behind);
        let never = async {
            if !is_shown {
                self.shown.past(seen).await;
            }
            false
        };
        let came = async {
            what.await;
            true
        };
        let gone = async {
            self.is_gone().await;
            true
        };
        if !either(came, either(gone, never)).await {
            self.lose("a picture was shown that waits for what was never signalled");
        }
    }

    async fn one(self: &Rc<Self>, submit: Submit) {
        for (semaphore, value) in &submit.waits {
            match &**semaphore {
                Semaphore::Binary(signal) => {
                    let now = signal.borrow().clone();
                    self.signalled(async { now.done().await }).await;
                    *signal.borrow_mut() = Signal::new();
                }
                Semaphore::Timeline(timeline) => {
                    self.signalled(timeline.handed_to(*value)).await;
                }
            }
        }
        if !self.is_lost() && !submit.buffers.is_empty() {
            let buffers = &submit.buffers;
            let work = async {
                let mut replay = Replay::new(self.gpu.clone(), &self.objects);
                for buffer in buffers {
                    replay.run(*buffer).await?;
                }
                replay.work().submit();
                Ok::<(), String>(())
            };
            let gone = async {
                self.is_gone().await;
                Ok(())
            };
            if let Err(why) = either(self.watched(work), gone).await {
                self.lose(&why);
            }
        }
        for (semaphore, value) in &submit.signals {
            match &**semaphore {
                // Whatever waits for it comes behind this on the one queue there is.
                Semaphore::Binary(signal) => signal.borrow().fire(),
                Semaphore::Timeline(timeline) => {
                    timeline.hand(*value);
                    let (finished, seen, value) =
                        (timeline.finished.clone(), timeline.seen.clone(), *value);
                    self.gpu.queue.on_submitted_work_done(move || {
                        finished.fetch_max(value, Ordering::AcqRel);
                        seen.fire();
                    });
                }
            }
        }
    }
}
