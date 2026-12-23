//! A display on a page's canvas, which a worker draws on.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use wasm_bindgen::prelude::*;
use wgpu::{CurrentSurfaceTexture, TextureFormat, TextureUsages as U};

use super::Canvas;
use crate::device::page::worker;
use crate::done::Signal;
use crate::gpu::Gpu;

pub struct PageCanvas {
    gpu: Rc<Gpu>,
    surface: wgpu::Surface<'static>,
    /// Told the size when it changes.
    sized: Box<dyn Fn(u32, u32)>,
    is: Cell<Option<((u32, u32), TextureFormat)>>,
    drawn: RefCell<Option<wgpu::SurfaceTexture>>,
}

impl PageCanvas {
    pub fn new(
        gpu: Rc<Gpu>,
        surface: wgpu::Surface<'static>,
        sized: Box<dyn Fn(u32, u32)>,
    ) -> PageCanvas {
        PageCanvas {
            gpu,
            surface,
            sized,
            is: Cell::new(None),
            drawn: RefCell::default(),
        }
    }

    fn configure(&self, (width, height): (u32, u32), format: TextureFormat) {
        self.surface.configure(
            &self.gpu.device,
            &wgpu::SurfaceConfiguration {
                usage: U::RENDER_ATTACHMENT | U::COPY_DST,
                format,
                color_space: Default::default(),
                width,
                height,
                present_mode: wgpu::PresentMode::Fifo,
                desired_maximum_frame_latency: 1,
                // A window's frame covers all of it.
                alpha_mode: wgpu::CompositeAlphaMode::Opaque,
                view_formats: Vec::new(),
            },
        );
    }
}

impl Canvas for PageCanvas {
    fn next_frame(&self) -> Signal {
        let signal = Signal::new();
        let came = signal.clone();
        let wake = Closure::once_into_js(move || came.fire());
        if worker()
            .request_animation_frame(wake.unchecked_ref())
            .is_err()
        {
            // Only a worker without a page has no frames, and nothing of it is ever seen.
            signal.fire();
        }
        signal
    }

    fn takes(&self, format: TextureFormat) -> bool {
        matches!(
            format,
            TextureFormat::Rgba8Unorm | TextureFormat::Bgra8Unorm
        )
    }

    fn begin(&self, size: (u32, u32), format: TextureFormat) -> Option<wgpu::Texture> {
        let before = self.is.replace(Some((size, format)));
        if before != Some((size, format)) {
            self.configure(size, format);
        }
        let frame = match self.surface.get_current_texture() {
            CurrentSurfaceTexture::Success(frame) | CurrentSurfaceTexture::Suboptimal(frame) => {
                frame
            }
            _ => {
                self.is.set(None);
                return None;
            }
        };
        if before.is_none_or(|one| one.0 != size) {
            (self.sized)(size.0, size.1);
        }
        let texture = frame.texture.clone();
        *self.drawn.borrow_mut() = Some(frame);
        Some(texture)
    }

    fn end(&self) {
        if let Some(frame) = self.drawn.borrow_mut().take() {
            self.gpu.queue.present(frame);
        }
    }

    fn let_go(&self) {
        if let Some((_, format)) = self.is.take() {
            self.configure((1, 1), format);
        }
    }
}
