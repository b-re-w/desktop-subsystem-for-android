//! What the guest's connections talk to: its processes, and the ColorBuffers they share.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;

use wgpu::TextureUsages as U;

use crate::advertise::Advertised;
use crate::compose::{Composer, Fills, Request};
use crate::device::Platform;
use crate::done::Signal;
use crate::formats;
use crate::gpu::Gpu;
use crate::link::Link;
use crate::objects::{ColorBuffer, Objects, Owned};
use crate::present::Screens;
use crate::render_control::{self, Control, Region};
use crate::stream::{Order, Packet, ProcessPipe, Stream};
use crate::vk::Call;

#[derive(Default)]
pub struct Process {
    pub objects: Rc<RefCell<Objects>>,
    order: RefCell<Order>,
    /// Happens when a call lets the one after it go.
    moved: Signal,
    /// The ColorBuffers it opened, and how often.
    opened: RefCell<BTreeMap<u32, u32>>,
}

struct Shared {
    color: Rc<ColorBuffer>,
    uses: u32,
}

pub struct Executor {
    pub gpu: Rc<Gpu>,
    pub platform: Rc<dyn Platform>,
    pub advertised: Advertised,
    screens: Rc<dyn Screens>,
    composer: Composer,
    colors: RefCell<HashMap<u32, Shared>>,
    processes: RefCell<HashMap<u64, Rc<Process>>>,
    last_process: Cell<u64>,
    last_color: Cell<u32>,
}

/// The numbers the host gives ColorBuffers of its own choosing; the guest's own begin with
/// the highest bit.
const FIRST_COLOR: u32 = 1;

impl Executor {
    pub fn new(gpu: Rc<Gpu>, platform: Rc<dyn Platform>, screens: Rc<dyn Screens>) -> Rc<Executor> {
        Rc::new(Executor {
            advertised: Advertised {
                features: gpu.features,
                limits: gpu.limits.clone(),
                name: gpu.name.clone(),
            },
            gpu,
            platform,
            screens,
            composer: Composer::default(),
            colors: RefCell::default(),
            processes: RefCell::default(),
            last_process: Cell::new(0),
            last_color: Cell::new(FIRST_COLOR),
        })
    }

    pub fn color(&self, handle: u32) -> Option<Rc<ColorBuffer>> {
        Some(self.colors.borrow().get(&handle)?.color.clone())
    }

    /// Serves the pipe whose life is a process'. When it closes, all the process had goes.
    pub async fn serve_process(self: Rc<Self>, mut link: impl Link) {
        let mut pipe = ProcessPipe::new();
        let mut own = None;
        while let Some(bytes) = link.read().await {
            match pipe.push(&bytes) {
                Ok(false) => {}
                Ok(true) => {
                    let number = self.last_process.get() + 1;
                    self.last_process.set(number);
                    let process = Rc::new(Process::default());
                    self.processes.borrow_mut().insert(number, process);
                    own = Some(number);
                    link.write(number.to_le_bytes().to_vec());
                }
                Err(why) => {
                    self.platform.log(&why.to_string());
                    break;
                }
            }
        }
        let gone = own.and_then(|number| self.processes.borrow_mut().remove(&number));
        if let Some(process) = gone {
            for device in process.objects.borrow().devices() {
                device.end();
            }
            let opened = std::mem::take(&mut *process.opened.borrow_mut());
            for (handle, count) in opened {
                for _ in 0..count {
                    self.close_color(handle);
                }
            }
        }
    }

    /// Serves one of a process' connections until the guest closes it or sends what cannot
    /// be read, which ends that connection alone.
    pub async fn serve(self: Rc<Self>, mut link: impl Link) {
        let mut stream = Stream::new();
        // Until it says whose it is, a connection is a process of its own.
        let mut process = Rc::new(Process::default());
        while let Some(bytes) = link.read().await {
            stream.push(&bytes);
            loop {
                let packet = match stream.packet() {
                    Ok(Some(packet)) => packet,
                    Ok(None) => break,
                    Err(why) => {
                        self.platform.log(&why.to_string());
                        return;
                    }
                };
                let answer = match packet {
                    Packet::Control(Control::SetPuid(number)) => {
                        let known = self.processes.borrow().get(&number).cloned();
                        match known {
                            Some(known) => process = known,
                            None => self
                                .platform
                                .log(&format!("a connection of a process {number} there is not")),
                        }
                        None
                    }
                    Packet::Control(control) => self.control(&process, control).await,
                    Packet::Vulkan {
                        number,
                        call,
                        carried,
                    } => {
                        loop {
                            let seen = process.moved.count();
                            if process.order.borrow().is_next(number) {
                                break;
                            }
                            process.moved.past(seen).await;
                        }
                        let done = || {
                            process.order.borrow_mut().done(number);
                            process.moved.fire();
                        };
                        // A call that waits lets the others go first, or what it waits for
                        // might never come.
                        let early = call.lets_others_pass();
                        if early {
                            done();
                        }
                        let answer = match *call {
                            Call::vkInvalidateMappedMemoryRanges(call) => {
                                Some(self.invalidate(&process, &call).await)
                            }
                            call => self.vulkan(&process, call, carried).await,
                        };
                        if !early {
                            done();
                        }
                        answer
                    }
                };
                if let Some(answer) = answer {
                    link.write(answer);
                }
            }
        }
    }

    async fn control(&self, process: &Rc<Process>, control: Control) -> Option<Vec<u8>> {
        let number = |value: i32| Some(render_control::number(value));
        match control {
            Control::RendererVersion => number(1),
            // EGL 1.4, as its two numbers and then whether it is there.
            Control::EglVersion => {
                let words = [1, 4, 1].into_iter().flat_map(i32::to_le_bytes);
                Some(words.collect())
            }
            Control::Text(question) => Some(render_control::text(question, &self.gpu.name)),
            Control::ConfigCount => {
                let words = [0, 0].into_iter().flat_map(i32::to_le_bytes);
                Some(words.collect())
            }
            Control::ScreenParam(_) => number(0),
            Control::CreateColorBuffer {
                width,
                height,
                format,
                handle,
            } => {
                let made = handle.unwrap_or_else(|| {
                    self.last_color.set(self.last_color.get() + 1);
                    self.last_color.get()
                });
                self.create_color(made, width, height, format);
                if handle.is_none() {
                    let there = self.color(made).is_some();
                    return number(if there { made as i32 } else { 0 });
                }
                None
            }
            Control::OpenColorBuffer { handle, answers } => {
                let there = match self.colors.borrow_mut().get_mut(&handle) {
                    Some(shared) => {
                        shared.uses += 1;
                        *process.opened.borrow_mut().entry(handle).or_default() += 1;
                        true
                    }
                    None => false,
                };
                // Zero is well: anything else has the guest make the picture first.
                answers.then(|| render_control::number(if there { 0 } else { -1 }))
            }
            Control::CloseColorBuffer(handle) => {
                if let Some(count) = process.opened.borrow_mut().get_mut(&handle) {
                    *count = count.saturating_sub(1);
                }
                self.close_color(handle);
                None
            }
            Control::FlushColorBuffer => number(0),
            Control::ReadColorBuffer {
                handle,
                region,
                format,
                kind,
                room,
            } => {
                let mut pixels = match self.color(handle) {
                    Some(color) => {
                        color.is_ready().done().await;
                        self.read_color(&color, region, format, kind).await
                    }
                    None => Vec::new(),
                };
                pixels.resize(room as usize, 0);
                Some(pixels)
            }
            Control::UpdateColorBuffer {
                handle,
                region,
                format,
                kind,
                pixels,
            } => {
                let written = match self.color(handle) {
                    Some(color) => {
                        color.is_ready().done().await;
                        self.write_color(&color, region, format, kind, &pixels)
                    }
                    None => false,
                };
                number(if written { 0 } else { -1 })
            }
            Control::Compose { request, answers } => {
                let composed = self.compose(&request).await;
                answers.then(|| render_control::number(composed as i32))
            }
            // The guest chose the number, and its first frame brings the display.
            Control::CreateDisplay(_) => number(0),
            Control::DestroyDisplay(display) => {
                self.screens.close(display);
                number(0)
            }
            Control::ShowColorBuffer { display, handle } => {
                let color = self.color(handle);
                let shown = color.is_some();
                if let Some(color) = color {
                    color.is_ready().done().await;
                    let damage = color.changed.take();
                    self.screens.show(display, color, damage);
                }
                number(if shown { 0 } else { -1 })
            }
            Control::PlaceDisplay {
                display,
                width,
                height,
            } => {
                self.screens.place(display, (width, height));
                number(0)
            }
            Control::SetVulkanMode => number(0),
            // Memory two processes share is a picture here; plain buffers are not offered.
            Control::CreateBuffer(_) => number(0),
            Control::CloseBuffer(_) | Control::Told | Control::SetPuid(_) => None,
        }
    }

    fn create_color(&self, handle: u32, width: u32, height: u32, gl: u32) {
        let most = self.gpu.limits.max_texture_dimension_2d;
        if width == 0 || height == 0 || width > most || height > most {
            self.platform
                .log(&format!("a picture of {width} x {height} cannot be made"));
            return;
        }
        let vk = formats::color_buffer(gl);
        let Some(format) = formats::format(vk, self.gpu.features) else {
            return;
        };
        let mut usage = U::TEXTURE_BINDING | U::COPY_SRC | U::COPY_DST | U::RENDER_ATTACHMENT;
        let can = format
            .texture
            .guaranteed_format_features(self.gpu.features)
            .allowed_usages;
        if can.contains(U::STORAGE_BINDING) {
            usage |= U::STORAGE_BINDING;
        }
        let twin: Vec<_> = formats::twin(format.texture).into_iter().collect();
        let texture = self.gpu.device.create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: format.texture,
            usage,
            view_formats: &twin,
        });
        let color = Rc::new(ColorBuffer {
            handle,
            width,
            height,
            format: vk,
            // RGB, RGB565 and BGR have no alpha, whatever the texture keeps beside them.
            opaque: matches!(gl, 0x1907 | 0x8d62),
            texture: Owned(texture),
            ready: RefCell::new(Signal::happened()),
            changed: Cell::new(None),
        });
        self.colors
            .borrow_mut()
            .insert(handle, Shared { color, uses: 0 });
    }

    fn close_color(&self, handle: u32) {
        let mut colors = self.colors.borrow_mut();
        if let Some(shared) = colors.get_mut(&handle) {
            shared.uses = shared.uses.saturating_sub(1);
            // What still draws on it or shows it holds the picture itself.
            if shared.uses == 0 {
                colors.remove(&handle);
            }
        }
    }

    async fn compose(&self, bytes: &[u8]) -> bool {
        let request = match Request::read(bytes) {
            Ok(request) => request,
            Err(why) => {
                self.platform.log(&format!("a composition: {why}"));
                return false;
            }
        };
        let Some(target) = self.color(request.target) else {
            return false;
        };
        let mut pictures = Vec::with_capacity(request.layers.len());
        for layer in &request.layers {
            let picture = self.color(layer.picture);
            if let Some(picture) = &picture {
                picture.is_ready().done().await;
            }
            pictures.push(picture);
        }
        // A frame that lacks one of its pictures is not that frame.
        let whole = request
            .layers
            .iter()
            .zip(&pictures)
            .all(|(layer, picture)| {
                let is_target = picture.as_ref().is_some_and(|one| Rc::ptr_eq(one, &target));
                layer.fills == Fills::Colour || picture.is_some() && !is_target
            });
        if !whole {
            return false;
        }
        self.composer
            .compose(&self.gpu, &target, &request, &pictures);
        if let Some(why) = self.gpu.take_wrong() {
            self.platform.log(&format!("a composition: {why}"));
            return false;
        }
        target.changed.set(request.damage);
        true
    }

    fn write_color(
        &self,
        color: &ColorBuffer,
        region: Region,
        format: u32,
        kind: u32,
        pixels: &[u8],
    ) -> bool {
        let Some(area) = inside(region, color) else {
            return false;
        };
        let Some(own) = into_own(color.format, format, kind, pixels) else {
            self.platform.log(&format!(
                "pixels of the kind {format:#x} {kind:#x} are not known"
            ));
            return false;
        };
        let texel = color.texture.format().block_copy_size(None).unwrap_or(4);
        let [x, y, width, height] = area;
        if own.len() < (width * height * texel) as usize {
            return false;
        }
        self.gpu.queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &color.texture,
                mip_level: 0,
                origin: wgpu::Origin3d { x, y, z: 0 },
                aspect: wgpu::TextureAspect::All,
            },
            &own,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(width * texel),
                rows_per_image: Some(height),
            },
            wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );
        true
    }

    async fn read_color(
        &self,
        color: &ColorBuffer,
        region: Region,
        format: u32,
        kind: u32,
    ) -> Vec<u8> {
        let Some([x, y, width, height]) = inside(region, color) else {
            return Vec::new();
        };
        let texel = color.texture.format().block_copy_size(None).unwrap_or(4);
        let line = width * texel;
        let row = line.next_multiple_of(256);
        let usage = wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ;
        let staging = Owned(self.gpu.buffer(row as u64 * height as u64, usage));
        let mut encoder = self.gpu.encoder();
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: &color.texture,
                mip_level: 0,
                origin: wgpu::Origin3d { x, y, z: 0 },
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &staging,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(row),
                    rows_per_image: Some(height),
                },
            },
            wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );
        self.gpu.submit(encoder);
        let read = self.gpu.map(&staging).await.unwrap_or_default();
        let mut own = Vec::with_capacity((line * height) as usize);
        for one in read.chunks_exact(row as usize) {
            own.extend_from_slice(&one[..line as usize]);
        }
        out_of_own(color.format, format, kind, &own).unwrap_or_default()
    }
}

fn inside(region: Region, color: &ColorBuffer) -> Option<[u32; 4]> {
    let x = u32::try_from(region.x).ok()?;
    let y = u32::try_from(region.y).ok()?;
    let width = u32::try_from(region.width).ok()?;
    let height = u32::try_from(region.height).ok()?;
    let fits = x.checked_add(width)? <= color.width && y.checked_add(height)? <= color.height;
    (fits && width > 0 && height > 0).then_some([x, y, width, height])
}

const GL_RGB: u32 = 0x1907;
const GL_RGBA: u32 = 0x1908;
const GL_BGRA: u32 = 0x80e1;
const GL_RED: u32 = 0x1903;
const GL_UNSIGNED_BYTE: u32 = 0x1401;
const GL_HALF_FLOAT: u32 = 0x140b;
const GL_UNSIGNED_SHORT_5_6_5: u32 = 0x8363;
const GL_UNSIGNED_INT_2_10_10_10_REV: u32 = 0x8368;
const BGRA8: u32 = 44;
const RGBA8: u32 = 37;

/// The guest's pixels as a ColorBuffer of the Vulkan format `own` keeps them.
fn into_own(own: u32, format: u32, kind: u32, pixels: &[u8]) -> Option<Vec<u8>> {
    let turned = |pixels: &[u8]| {
        let mut out = pixels.to_vec();
        for one in out.chunks_exact_mut(4) {
            one.swap(0, 2);
        }
        out
    };
    let rgba: Vec<u8> = match (own, format, kind) {
        (RGBA8, GL_RGBA, GL_UNSIGNED_BYTE)
        | (BGRA8, GL_BGRA, GL_UNSIGNED_BYTE)
        | (97, GL_RGBA, GL_HALF_FLOAT)
        | (64, GL_RGBA, GL_UNSIGNED_INT_2_10_10_10_REV)
        | (9, GL_RED, GL_UNSIGNED_BYTE) => return Some(pixels.to_vec()),
        (RGBA8, GL_BGRA, GL_UNSIGNED_BYTE) | (BGRA8, GL_RGBA, GL_UNSIGNED_BYTE) => {
            return Some(turned(pixels))
        }
        (RGBA8 | BGRA8, GL_RGB, GL_UNSIGNED_BYTE) => pixels
            .chunks_exact(3)
            .flat_map(|one| [one[0], one[1], one[2], 255])
            .collect(),
        (RGBA8 | BGRA8, GL_RGB, GL_UNSIGNED_SHORT_5_6_5) => pixels
            .chunks_exact(2)
            .flat_map(|one| {
                let word = u32::from(u16::from_le_bytes([one[0], one[1]]));
                let wide = |value: u32, bits: u32| {
                    let most = (1 << bits) - 1;
                    ((value & most) * 255 + most / 2).div_euclid(most) as u8
                };
                [wide(word >> 11, 5), wide(word >> 5, 6), wide(word, 5), 255]
            })
            .collect(),
        _ => return None,
    };
    Some(if own == BGRA8 { turned(&rgba) } else { rgba })
}

/// The other way round.
fn out_of_own(own: u32, format: u32, kind: u32, pixels: &[u8]) -> Option<Vec<u8>> {
    let turned = own == BGRA8;
    let rgb = |one: &[u8]| {
        if turned {
            [one[2], one[1], one[0]]
        } else {
            [one[0], one[1], one[2]]
        }
    };
    match (own, format, kind) {
        (RGBA8 | BGRA8, GL_RGB, GL_UNSIGNED_BYTE) => {
            Some(pixels.chunks_exact(4).flat_map(rgb).collect())
        }
        (RGBA8 | BGRA8, GL_RGB, GL_UNSIGNED_SHORT_5_6_5) => {
            let words = pixels.chunks_exact(4).flat_map(|one| {
                let [r, g, b] = rgb(one).map(u32::from);
                let narrow = |value: u32, most: u32| (value * most + 127) / 255;
                let word = narrow(r, 31) << 11 | narrow(g, 63) << 5 | narrow(b, 31);
                (word as u16).to_le_bytes()
            });
            Some(words.collect())
        }
        // The rest are the same both ways.
        _ => into_own(own, format, kind, pixels),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fr50_pixels_without_alpha_go_in_and_come_out_as_they_were() {
        let red = 0xf800u16.to_le_bytes();
        let own = into_own(RGBA8, GL_RGB, GL_UNSIGNED_SHORT_5_6_5, &red).unwrap();
        assert_eq!(own, [255, 0, 0, 255]);
        let back = out_of_own(RGBA8, GL_RGB, GL_UNSIGNED_SHORT_5_6_5, &own).unwrap();
        assert_eq!(back, red);
        let own = into_own(BGRA8, GL_RGB, GL_UNSIGNED_BYTE, &[1, 2, 3]).unwrap();
        assert_eq!(own, [3, 2, 1, 255]);
        let back = out_of_own(BGRA8, GL_RGB, GL_UNSIGNED_BYTE, &own).unwrap();
        assert_eq!(back, [1, 2, 3]);
        assert!(into_own(RGBA8, 0x1234, GL_UNSIGNED_BYTE, &[]).is_none());
    }

    #[test]
    fn fr50_every_565_colour_survives_being_kept_with_8_bits() {
        for word in 0..=u16::MAX {
            let bytes = word.to_le_bytes();
            let own = into_own(RGBA8, GL_RGB, GL_UNSIGNED_SHORT_5_6_5, &bytes).unwrap();
            let back = out_of_own(RGBA8, GL_RGB, GL_UNSIGNED_SHORT_5_6_5, &own).unwrap();
            assert_eq!(back, bytes);
        }
    }
}
