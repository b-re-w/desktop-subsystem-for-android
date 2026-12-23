//! Draws the layers of a task's frame over each other into one ColorBuffer.

use std::cell::{OnceCell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use wgpu::{BufferUsages as B, TextureFormat};

use crate::gpu::Gpu;
use crate::objects::{ColorBuffer, Owned};
use crate::wire::{Reader, WireError};

/// Stands before the part of the frame that changed, behind the layers.
const DAMAGE: u32 = 0x4d44_5344;
/// How a layer's bytes begin a new one in the buffer that tells the shader of them all.
const STRIDE: usize = 256;
const LAYER: usize = 80;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fills {
    Picture,
    Colour,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Layer {
    /// The ColorBuffer it shows, when it shows one.
    pub picture: u32,
    pub fills: Fills,
    /// Left, top, right and bottom on the target.
    pub frame: [i32; 4],
    /// The same in the picture's own pixels.
    pub crop: [f32; 4],
    pub blend: u32,
    pub alpha: f32,
    pub colour: [u8; 4],
    pub transform: u32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Request {
    pub target: u32,
    /// The lowest first.
    pub layers: Vec<Layer>,
    /// Where the frame differs from the one before; `None` when nobody says.
    pub damage: Option<[i32; 4]>,
}

fn four<T>(mut one: impl FnMut() -> Result<T, WireError>) -> Result<[T; 4], WireError> {
    Ok([one()?, one()?, one()?, one()?])
}

impl Request {
    pub fn read(bytes: &[u8]) -> Result<Request, WireError> {
        let mut r = Reader::new(bytes);
        let (_version, _display) = (r.u32()?, r.u32()?);
        let (target, count) = (r.u32()?, r.u32()?);
        let mut layers = Vec::new();
        for _ in 0..count {
            layers.push(Layer {
                picture: r.u32()?,
                fills: if r.u32()? == 3 {
                    Fills::Colour
                } else {
                    Fills::Picture
                },
                frame: four(|| r.i32())?,
                crop: four(|| r.f32())?,
                blend: r.u32()?,
                alpha: r.f32()?,
                colour: four(|| r.u8())?,
                transform: r.u32()?,
            });
        }
        let damage = if r.left() >= 20 && r.u32()? == DAMAGE {
            Some(four(|| r.i32())?)
        } else {
            None
        };
        Ok(Request {
            target,
            layers,
            damage,
        })
    }
}

impl Layer {
    /// What the shader is told: see `gpu/compose.wgsl`.
    fn words(&self, target: (u32, u32), picture: (u32, u32)) -> [u8; LAYER] {
        let (width, height) = (target.0 as f32, target.1 as f32);
        let [left, top, right, bottom] = self.frame.map(|one| one as f32);
        let across = |x: f32| x / width * 2.0 - 1.0;
        let down = |y: f32| 1.0 - y / height * 2.0;
        let size = (picture.0 as f32, picture.1 as f32);
        let within = |[l, t, r, b]: [f32; 4]| [l / size.0, t / size.1, r / size.0, b / size.1];
        let [l, t, r, b] = self.crop;
        // A crop thinner than a texel is that texel.
        let middle = |from: f32, to: f32| {
            if to - from > 1.0 {
                (from + 0.5, to - 0.5)
            } else {
                ((from + to) / 2.0, (from + to) / 2.0)
            }
        };
        let ((el, er), (et, eb)) = (middle(l, r), middle(t, b));
        let numbers = [across(left), down(top), across(right), down(bottom)]
            .into_iter()
            .chain(within(self.crop))
            .chain(within([el, et, er, eb]))
            .chain(self.colour.map(|one| one as f32 / 255.0));
        let mut out = [0; LAYER];
        let last = [
            self.transform,
            self.blend,
            (self.fills == Fills::Picture) as u32,
            self.alpha.to_bits(),
        ];
        let words = numbers.map(f32::to_bits).chain(last);
        for (place, word) in out.chunks_exact_mut(4).zip(words) {
            place.copy_from_slice(&word.to_le_bytes());
        }
        out
    }
}

/// What composing needs on the GPU, made with the first frame.
#[derive(Default)]
pub struct Composer {
    shared: OnceCell<Shared>,
    pipelines: RefCell<HashMap<TextureFormat, wgpu::RenderPipeline>>,
}

struct Shared {
    module: wgpu::ShaderModule,
    group: wgpu::BindGroupLayout,
    layout: wgpu::PipelineLayout,
    sampler: wgpu::Sampler,
}

impl Shared {
    fn new(gpu: &Gpu) -> Shared {
        let entry = |binding, visibility, ty| wgpu::BindGroupLayoutEntry {
            binding,
            visibility,
            ty,
            count: None,
        };
        let fragment = wgpu::ShaderStages::FRAGMENT;
        let group = gpu
            .device
            .create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: None,
                entries: &[
                    entry(
                        0,
                        wgpu::ShaderStages::VERTEX_FRAGMENT,
                        wgpu::BindingType::Buffer {
                            ty: wgpu::BufferBindingType::Uniform,
                            has_dynamic_offset: true,
                            min_binding_size: None,
                        },
                    ),
                    entry(
                        1,
                        fragment,
                        wgpu::BindingType::Texture {
                            sample_type: wgpu::TextureSampleType::Float { filterable: true },
                            view_dimension: wgpu::TextureViewDimension::D2,
                            multisampled: false,
                        },
                    ),
                    entry(
                        2,
                        fragment,
                        wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    ),
                ],
            });
        let layout = gpu
            .device
            .create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: None,
                bind_group_layouts: &[Some(&group)],
                immediate_size: 0,
            });
        Shared {
            module: gpu
                .device
                .create_shader_module(wgpu::ShaderModuleDescriptor {
                    label: None,
                    source: wgpu::ShaderSource::Wgsl(include_str!("gpu/compose.wgsl").into()),
                }),
            layout,
            group,
            sampler: gpu.device.create_sampler(&wgpu::SamplerDescriptor {
                mag_filter: wgpu::FilterMode::Linear,
                min_filter: wgpu::FilterMode::Linear,
                ..Default::default()
            }),
        }
    }
}

impl Composer {
    fn pipeline(&self, gpu: &Gpu, format: TextureFormat) -> wgpu::RenderPipeline {
        if let Some(made) = self.pipelines.borrow().get(&format) {
            return made.clone();
        }
        let shared = self.shared.get_or_init(|| Shared::new(gpu));
        let made = gpu
            .device
            .create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: None,
                layout: Some(&shared.layout),
                vertex: wgpu::VertexState {
                    module: &shared.module,
                    entry_point: Some("corner"),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                primitive: wgpu::PrimitiveState {
                    topology: wgpu::PrimitiveTopology::TriangleStrip,
                    ..Default::default()
                },
                depth_stencil: None,
                multisample: Default::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &shared.module,
                    entry_point: Some("colour"),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format,
                        blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                multiview_mask: None,
                cache: None,
            });
        self.pipelines.borrow_mut().insert(format, made.clone());
        made
    }

    /// Draws the request. `pictures` are its layers' own, in their order. The target may not
    /// be one of them.
    pub fn compose(
        &self,
        gpu: &Gpu,
        target: &ColorBuffer,
        request: &Request,
        pictures: &[Option<Rc<ColorBuffer>>],
    ) {
        let pipeline = self.pipeline(gpu, target.texture.format());
        let shared = self.shared.get_or_init(|| Shared::new(gpu));
        let mut bytes = Vec::with_capacity(request.layers.len() * STRIDE);
        let mut groups = Vec::with_capacity(request.layers.len());
        let blank = Owned(gpu.device.create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: Default::default(),
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        }));
        for (layer, picture) in request.layers.iter().zip(pictures) {
            let size = picture
                .as_ref()
                .map_or((1, 1), |one| (one.width, one.height));
            let mut layer = layer.clone();
            if picture.as_ref().is_some_and(|one| one.opaque) {
                layer.blend = 1;
            }
            let at = bytes.len();
            bytes.extend_from_slice(&layer.words((target.width, target.height), size));
            bytes.resize(at + STRIDE, 0);
        }
        if bytes.is_empty() {
            bytes.resize(STRIDE, 0);
        }
        let told = Owned(gpu.filled(&bytes, B::UNIFORM));
        for picture in pictures {
            let texture = picture.as_ref().map_or(&blank.0, |one| &one.texture.0);
            groups.push(gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: None,
                layout: &shared.group,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                            buffer: &told,
                            offset: 0,
                            size: wgpu::BufferSize::new(LAYER as u64),
                        }),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::TextureView(
                            &texture.create_view(&Default::default()),
                        ),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: wgpu::BindingResource::Sampler(&shared.sampler),
                    },
                ],
            }));
        }
        let mut encoder = gpu.encoder();
        let view = target.texture.create_view(&Default::default());
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: None,
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                    store: wgpu::StoreOp::Store,
                },
            })],
            ..Default::default()
        });
        pass.set_pipeline(&pipeline);
        for (nth, group) in groups.iter().enumerate() {
            pass.set_bind_group(0, group, &[(nth * STRIDE) as u32]);
            pass.draw(0..4, 0..1);
        }
        drop(pass);
        gpu.submit(encoder);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire::Writer;

    fn request(damage: bool) -> Vec<u8> {
        let mut w = Writer::new();
        for word in [2, 7, 40, 1] {
            w.u32(word);
        }
        w.u32(41);
        w.u32(2);
        for one in [0, 10, 100, 60] {
            w.i32(one);
        }
        for one in [0.0, 0.0, 50.0, 25.0] {
            w.f32(one);
        }
        w.u32(2);
        w.f32(0.5);
        w.bytes(&[1, 2, 3, 4]);
        w.u32(4);
        if damage {
            w.u32(DAMAGE);
            for one in [1, 2, 3, 4] {
                w.i32(one);
            }
        }
        w.into_bytes()
    }

    #[test]
    fn fr50_a_composition_is_read_with_what_changed() {
        let read = Request::read(&request(true)).unwrap();
        assert_eq!((read.target, read.layers.len()), (40, 1));
        assert_eq!(read.layers[0].picture, 41);
        assert_eq!(read.layers[0].frame, [0, 10, 100, 60]);
        assert_eq!(read.layers[0].transform, 4);
        assert_eq!(read.damage, Some([1, 2, 3, 4]));
        assert_eq!(Request::read(&request(false)).unwrap().damage, None);
        assert!(Request::read(&request(false)[..40]).is_err());
    }

    #[test]
    fn fr50_a_layer_is_placed_from_the_top_left() {
        let read = Request::read(&request(false)).unwrap();
        let words = read.layers[0].words((200, 120), (100, 50));
        let word = |at: usize| f32::from_le_bytes(words[at * 4..at * 4 + 4].try_into().unwrap());
        assert_eq!([word(0), word(2)], [-1.0, 0.0]);
        assert_eq!(word(3), 0.0);
        assert_eq!([word(6), word(7)], [0.5, 0.5]);
        assert_eq!(word(8), 0.005);
        assert_eq!(word(19), 0.5);
    }
}
