//! The worker that draws for a page: its GPU, its loop, and what the page asks of it.

use std::rc::Rc;
use std::time::Duration;

use wasm_bindgen::prelude::*;
use web_sys::{DedicatedWorkerGlobalScope, MessagePort, OffscreenCanvas};

use super::{Platform, Task};
use crate::done::Signal;
use crate::executor::Executor;
use crate::gpu::{Gpu, WANTED};
use crate::link::page::PortLink;
use crate::present::page::PageCanvas;
use crate::present::Displays;

pub(crate) fn worker() -> DedicatedWorkerGlobalScope {
    js_sys::global().unchecked_into()
}

/// The browser's own loop.
pub struct Page;

impl Platform for Page {
    fn spawn(&self, task: Task) {
        wasm_bindgen_futures::spawn_local(task);
    }

    fn sleep(&self, time: Duration) -> Signal {
        let signal = Signal::new();
        let over = signal.clone();
        let wake = Closure::once_into_js(move || over.fire());
        // Rounded up: a wait may be longer than asked, never shorter. A timer holds 31 bits,
        // and one of 24 days is as good as none.
        let time = time.as_nanos().div_ceil(1_000_000).min(i32::MAX as u128) as i32;
        let started = worker()
            .set_timeout_with_callback_and_timeout_and_arguments_0(wake.unchecked_ref(), time);
        if started.is_err() {
            signal.fire();
        }
        signal
    }

    fn log(&self, line: &str) {
        web_sys::console::warn_1(&line.into());
    }
}

/// What a page's worker draws the guest's apps with.
#[wasm_bindgen]
pub struct Graphics {
    instance: wgpu::Instance,
    executor: Rc<Executor>,
    displays: Rc<Displays>,
}

#[wasm_bindgen]
impl Graphics {
    /// Opens the browser's GPU. The error says why there is none.
    pub async fn open() -> Result<Graphics, JsError> {
        let mut descriptor = wgpu::InstanceDescriptor::new_without_display_handle();
        descriptor.backends = wgpu::Backends::BROWSER_WEBGPU;
        let instance = wgpu::Instance::new(descriptor);
        let adapter = instance
            .request_adapter(&wgpu::RequestAdapterOptions::default())
            .await?;
        let (device, queue) = adapter
            .request_device(&wgpu::DeviceDescriptor {
                required_features: adapter.features() & WANTED,
                required_limits: adapter.limits(),
                ..Default::default()
            })
            .await?;
        let gpu = Rc::new(Gpu::new(device, queue, adapter.get_info().name));
        let platform = Rc::new(Page);
        let displays = Rc::new(Displays::new(gpu.clone(), platform.clone()));
        Ok(Graphics {
            instance,
            executor: Executor::new(gpu, platform, displays.clone()),
            displays,
        })
    }

    /// Serves one of the guest's connections until it closes.
    pub fn serve(&self, port: MessagePort) {
        let executor = self.executor.clone();
        wasm_bindgen_futures::spawn_local(executor.serve(PortLink::new(port)));
    }

    /// Serves the connection whose end is a guest process' end.
    #[wasm_bindgen(js_name = serveProcess)]
    pub fn serve_process(&self, port: MessagePort) {
        let executor = self.executor.clone();
        wasm_bindgen_futures::spawn_local(executor.serve_process(PortLink::new(port)));
    }

    /// Shows a guest display's frames on a canvas. `sized` is called with the display, the
    /// width and the height whenever its frames take another size, so that the page gives the
    /// canvas as many of the screen's own pixels.
    pub fn attach(
        &self,
        display: u32,
        canvas: OffscreenCanvas,
        sized: js_sys::Function,
    ) -> Result<(), JsError> {
        let surface = self
            .instance
            .create_surface(wgpu::SurfaceTarget::OffscreenCanvas(canvas))?;
        let gpu = self.executor.gpu.clone();
        let sized = move |width: u32, height: u32| {
            let _ = sized.call3(
                &JsValue::NULL,
                &display.into(),
                &width.into(),
                &height.into(),
            );
        };
        let canvas = PageCanvas::new(gpu, surface, Box::new(sized));
        self.displays.attach(display, Rc::new(canvas));
        Ok(())
    }

    /// The display's window is not seen: its canvas keeps no pixels until it is again.
    pub fn hide(&self, display: u32) {
        self.displays.hide(display);
    }

    pub fn unhide(&self, display: u32) {
        self.displays.unhide(display);
    }
}
