//! When a task's frame goes to its canvas, and which.
//!
//! The rules are the window layer's: a frame goes when the canvas can take one, the newest
//! wins over any that wait, one that changed nothing is not shown, and a hidden canvas holds
//! no pixels. The picture stays on the GPU all the way.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use wgpu::TextureFormat;

use crate::device::Platform;
use crate::done::Signal;
use crate::frame_buffers::{content_region, HiddenBuffers, HiddenFrame};
use crate::frame_damage::FrameDamage;
use crate::frame_gate::FrameGate;
use crate::gpu::{Gpu, Scaled};
use crate::objects::ColorBuffer;
use crate::shader::Scalar;

/// What the guest's displays are shown on.
pub trait Screens {
    /// The ColorBuffer is the display's next frame. `damage`: what of it changed, if known.
    fn show(&self, display: u32, color: Rc<ColorBuffer>, damage: Option<[i32; 4]>);
    /// The display's frames fill this much of their ColorBuffers, from the top left.
    fn place(&self, display: u32, size: (u32, u32));
    fn close(&self, display: u32);
}

/// Where one display is seen: a page's canvas, or a test's texture.
pub trait Canvas {
    /// Happens when the next frame may be drawn.
    fn next_frame(&self) -> Signal;
    /// Whether it takes pixels of this format as they are.
    fn takes(&self, format: TextureFormat) -> bool;
    /// What to put a frame of this size in, to be seen after `end`. Its old pixels are gone.
    fn begin(&self, size: (u32, u32), format: TextureFormat) -> Option<wgpu::Texture>;
    fn end(&self);
    /// It is not seen now: its pixels go.
    fn let_go(&self);
}

#[cfg(target_arch = "wasm32")]
#[path = "present.wasmJs.rs"]
pub mod page;

struct Display {
    canvas: Option<Rc<dyn Canvas>>,
    size: (u32, u32),
    /// The newest frame, to be shown again when the canvas is seen again or comes late.
    newest: Option<Rc<ColorBuffer>>,
    gate: FrameGate<Rc<ColorBuffer>>,
    damage: FrameDamage,
    hidden: HiddenBuffers,
}

impl Default for Display {
    fn default() -> Display {
        Display {
            canvas: None,
            size: (0, 0),
            newest: None,
            gate: FrameGate::new(),
            damage: FrameDamage::default(),
            hidden: HiddenBuffers::default(),
        }
    }
}

pub struct Displays {
    gpu: Rc<Gpu>,
    platform: Rc<dyn Platform>,
    all: Rc<RefCell<HashMap<u32, Display>>>,
}

impl Displays {
    pub fn new(gpu: Rc<Gpu>, platform: Rc<dyn Platform>) -> Displays {
        Displays {
            gpu,
            platform,
            all: Rc::default(),
        }
    }

    /// The display is seen on this canvas from now on.
    pub fn attach(&self, display: u32, canvas: Rc<dyn Canvas>) {
        let frame = {
            let mut all = self.all.borrow_mut();
            let one = all.entry(display).or_default();
            one.canvas = Some(canvas);
            one.gate.reset();
            one.damage.forget();
            one.newest.clone().and_then(|color| one.gate.offer(color))
        };
        self.go(display, frame);
    }

    pub fn hide(&self, display: u32) {
        let mut all = self.all.borrow_mut();
        let one = all.entry(display).or_default();
        if one.hidden.hide() {
            if let Some(canvas) = &one.canvas {
                canvas.let_go();
            }
        }
    }

    pub fn unhide(&self, display: u32) {
        let frame = {
            let mut all = self.all.borrow_mut();
            let one = all.entry(display).or_default();
            if !one.hidden.show() {
                return;
            }
            one.damage.forget();
            one.newest.clone().and_then(|color| one.gate.offer(color))
        };
        self.go(display, frame);
    }

    fn go(&self, display: u32, frame: Option<(u64, Rc<ColorBuffer>)>) {
        let Some(mut frame) = frame else { return };
        let (gpu, all) = (self.gpu.clone(), self.all.clone());
        let platform = self.platform.clone();
        self.platform.spawn(Box::pin(async move {
            loop {
                let canvas = all
                    .borrow()
                    .get(&display)
                    .and_then(|one| one.canvas.clone());
                let Some(canvas) = canvas else { return };
                canvas.next_frame().done().await;
                let mut all = all.borrow_mut();
                let Some(one) = all.get_mut(&display) else {
                    return;
                };
                if !one.hidden.hidden() {
                    one.present(&gpu, &*canvas, &frame.1);
                    if let Some(why) = gpu.take_wrong() {
                        platform.log(&format!("display {display}: {why}"));
                    }
                }
                match one.gate.presented(frame.0) {
                    Some(next) => frame = next,
                    None => return,
                }
            }
        }));
    }
}

impl Display {
    fn present(&mut self, gpu: &Gpu, canvas: &dyn Canvas, color: &ColorBuffer) {
        let size = content_region(self.size, (color.width, color.height));
        // A canvas forgets its pixels after each frame it shows, so one that changed at all is
        // copied whole.
        if let Some([left, top, right, bottom]) = self.damage.take(size) {
            if right <= left || bottom <= top {
                return;
            }
        }
        let own = color.texture.format();
        let copied = canvas.takes(own);
        let format = if copied {
            own
        } else {
            TextureFormat::Rgba8Unorm
        };
        let Some(target) = canvas.begin(size, format) else {
            // The canvas had no room for it: the next frame is shown whole.
            self.damage.forget();
            return;
        };
        let mut encoder = gpu.encoder();
        if copied {
            encoder.copy_texture_to_texture(
                color.texture.as_image_copy(),
                target.as_image_copy(),
                wgpu::Extent3d {
                    width: size.0,
                    height: size.1,
                    depth_or_array_layers: 1,
                },
            );
        } else {
            let (width, height) = (size.0 as f32, size.1 as f32);
            gpu.scale(
                &mut encoder,
                Scaled {
                    picture: &color.texture.create_view(&Default::default()),
                    scalar: Scalar::Float,
                    volume: None,
                    source: [0.0, 0.0, width, height],
                    target: wgpu::RenderPassColorAttachment {
                        view: &target.create_view(&Default::default()),
                        depth_slice: None,
                        resolve_target: None,
                        ops: Default::default(),
                    },
                    format,
                    to: [0.0, 0.0, width, height],
                    linear: false,
                },
            );
        }
        gpu.submit(encoder);
        canvas.end();
    }
}

impl Screens for Displays {
    fn show(&self, display: u32, color: Rc<ColorBuffer>, damage: Option<[i32; 4]>) {
        let frame = {
            let mut all = self.all.borrow_mut();
            let one = all.entry(display).or_default();
            one.damage.add(damage);
            one.newest = Some(color.clone());
            if one.canvas.is_none() || !matches!(one.hidden.frame(), HiddenFrame::Present) {
                return;
            }
            one.gate.offer(color)
        };
        self.go(display, frame);
    }

    fn place(&self, display: u32, size: (u32, u32)) {
        let mut all = self.all.borrow_mut();
        let one = all.entry(display).or_default();
        if one.size != size {
            one.size = size;
            one.damage.forget();
        }
    }

    fn close(&self, display: u32) {
        self.all.borrow_mut().remove(&display);
    }
}
