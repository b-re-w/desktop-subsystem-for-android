//! The browser's GPU, and what Vulkan does with it that WebGPU has no command for.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::fmt::Write;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use wgpu::util::DeviceExt;
use wgpu::{BufferUsages as B, CommandEncoder, Features, TextureFormat as T};

use crate::done::Signal;
use crate::objects::GroupLayout;
use crate::shader::Scalar;

/// A buffer every use of guest memory may touch.
pub const MEMORY: B = B::COPY_SRC
    .union(B::COPY_DST)
    .union(B::INDEX)
    .union(B::VERTEX)
    .union(B::UNIFORM)
    .union(B::STORAGE)
    .union(B::INDIRECT);

/// The features that are used when the browser has them.
pub const WANTED: Features = Features::DEPTH_CLIP_CONTROL
    .union(Features::DEPTH32FLOAT_STENCIL8)
    .union(Features::TEXTURE_COMPRESSION_BC)
    .union(Features::TEXTURE_COMPRESSION_BC_SLICED_3D)
    .union(Features::TEXTURE_COMPRESSION_ETC2)
    .union(Features::TEXTURE_COMPRESSION_ASTC)
    .union(Features::TIMESTAMP_QUERY)
    .union(Features::INDIRECT_FIRST_INSTANCE)
    .union(Features::SHADER_F16)
    .union(Features::RG11B10UFLOAT_RENDERABLE)
    .union(Features::BGRA8UNORM_STORAGE)
    .union(Features::FLOAT32_FILTERABLE);

/// Rows of bytes in a buffer, and how they are to lie in another.
#[derive(Debug, Clone, Copy)]
pub struct Rows {
    pub from_row: u32,
    pub from_layer: u32,
    pub to_row: u32,
    pub to_layer: u32,
    pub bytes: u32,
    pub rows: u32,
    pub layers: u32,
}

impl Rows {
    /// How many bytes they reach over once they lie as asked.
    pub fn reach(&self) -> u64 {
        (self.layers.max(1) as u64 - 1) * self.to_layer as u64
            + (self.rows.max(1) as u64 - 1) * self.to_row as u64
            + self.bytes as u64
    }
}

/// What of a picture is drawn onto another.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Part {
    Colour(Scalar),
    Depth,
    /// One bit of the stencil, which a shader writes by drawing only where it is set.
    Stencil(u32),
}

/// Which samples of a picture make a pixel of the other.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Samples {
    /// There is one of each.
    One,
    /// Each goes to the same of the other.
    Each,
    First,
    Average,
}

/// How a buffer holds a depth or a stencil.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Plane {
    Float,
    Unorm16,
    /// One bit of the stencil's bytes.
    Stencil(u32),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Draw {
    /// From a picture (`volume`: of three dimensions), at any size.
    Scale {
        scalar: Scalar,
        volume: bool,
        linear: bool,
    },
    /// Texel by texel.
    Take { part: Part, samples: Samples },
    /// A depth or a stencil from a buffer.
    Bytes(Plane),
    /// One colour, or none, into this one of the targets.
    Fill { scalar: Scalar, target: u32 },
}

/// The draw, the targets, the depth, the samples, whether the depth is written and which bits of
/// the stencil are.
type DrawKey = (Draw, Vec<Option<T>>, Option<T>, u32, bool, u32);

/// A picture drawn at another size.
pub struct Scaled<'a> {
    pub picture: &'a wgpu::TextureView,
    pub scalar: Scalar,
    /// How deep in a picture of three dimensions, in texels.
    pub volume: Option<f32>,
    pub source: [f32; 4],
    pub target: wgpu::RenderPassColorAttachment<'a>,
    pub format: T,
    pub to: [f32; 4],
    pub linear: bool,
}

pub enum Onto<'a> {
    Colour(wgpu::RenderPassColorAttachment<'a>),
    Depth(&'a wgpu::TextureView),
}

const KEEP_DEPTH: wgpu::Operations<f32> = wgpu::Operations {
    load: wgpu::LoadOp::Load,
    store: wgpu::StoreOp::Store,
};
const KEEP_STENCIL: wgpu::Operations<u32> = wgpu::Operations {
    load: wgpu::LoadOp::Load,
    store: wgpu::StoreOp::Store,
};

fn draw_over(
    pass: &mut wgpu::RenderPass<'_>,
    pipeline: &wgpu::RenderPipeline,
    group: &wgpu::BindGroup,
    [x, y, width, height]: [u32; 4],
) {
    pass.set_scissor_rect(x, y, width, height);
    pass.set_pipeline(pipeline);
    pass.set_bind_group(0, group, &[]);
    pass.draw(0..3, 0..1);
}

/// The vertices of a fan's or a strip's triangle, the one Vulkan takes flat values from first.
pub fn triangle(nth: u32, fan: bool) -> [u32; 3] {
    match (fan, nth % 2) {
        (true, _) => [nth + 1, nth + 2, 0],
        (false, 0) => [nth, nth + 1, nth + 2],
        (false, _) => [nth, nth + 2, nth + 1],
    }
}

pub struct Gpu {
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    pub name: String,
    pub features: Features,
    pub limits: wgpu::Limits,
    /// Fires when the browser takes the GPU away.
    pub lost: Signal,
    /// The first thing the GPU found wrong that nobody was asking about.
    wrong: Arc<Mutex<Option<String>>>,
    any_wrong: Arc<AtomicBool>,
    compute: RefCell<HashMap<&'static str, wgpu::ComputePipeline>>,
    draws: RefCell<HashMap<DrawKey, wgpu::RenderPipeline>>,
    groups: RefCell<HashMap<Vec<wgpu::BindGroupLayoutEntry>, Rc<GroupLayout>>>,
    /// Counts what is handed to the queue, so a wait can say up to where.
    pub submitted: Cell<u64>,
}

impl Gpu {
    pub fn new(device: wgpu::Device, queue: wgpu::Queue, name: String) -> Gpu {
        let lost = Signal::new();
        let told = lost.clone();
        device.set_device_lost_callback(move |_, _| told.fire());
        let wrong = Arc::new(Mutex::new(None));
        let any_wrong = Arc::new(AtomicBool::new(false));
        let (place, flag) = (wrong.clone(), any_wrong.clone());
        device.on_uncaptured_error(Arc::new(move |error: wgpu::Error| {
            flag.store(true, Ordering::Release);
            if let Ok(mut place) = place.lock() {
                place.get_or_insert_with(|| error.to_string());
            }
        }));
        Gpu {
            features: device.features(),
            limits: device.limits(),
            device,
            queue,
            name,
            lost,
            wrong,
            any_wrong,
            compute: RefCell::default(),
            draws: RefCell::default(),
            groups: RefCell::default(),
            submitted: Cell::new(0),
        }
    }

    /// What the GPU found wrong since this was last asked.
    pub fn take_wrong(&self) -> Option<String> {
        if !self.any_wrong.swap(false, Ordering::AcqRel) {
            return None;
        }
        self.wrong.lock().ok()?.take()
    }

    pub fn submit(&self, encoder: CommandEncoder) {
        self.queue.submit([encoder.finish()]);
        self.submitted.set(self.submitted.get() + 1);
    }

    /// Fires once the GPU has finished all it was handed so far.
    pub fn finished(&self) -> Signal {
        let signal = Signal::new();
        let fired = signal.clone();
        self.queue.on_submitted_work_done(move || fired.fire());
        signal
    }

    /// The layout of these bindings, one for all who ask for the same.
    pub fn group(&self, entries: Vec<wgpu::BindGroupLayoutEntry>) -> Rc<GroupLayout> {
        let mut all = self.groups.borrow_mut();
        if let Some(made) = all.get(&entries) {
            return made.clone();
        }
        let layout = self
            .device
            .create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: None,
                entries: &entries,
            });
        let made = Rc::new(GroupLayout {
            entries: entries.clone(),
            layout,
        });
        all.insert(entries, made.clone());
        made
    }

    pub fn encoder(&self) -> CommandEncoder {
        self.device.create_command_encoder(&Default::default())
    }

    pub fn buffer(&self, size: u64, usage: B) -> wgpu::Buffer {
        self.device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: size.next_multiple_of(4).max(4),
            usage,
            mapped_at_creation: false,
        })
    }

    pub fn filled(&self, bytes: &[u8], usage: B) -> wgpu::Buffer {
        self.device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: None,
                contents: bytes,
                usage,
            })
    }

    /// Reads part of a buffer back, once everything handed over so far is done. `None` when
    /// the GPU went away.
    pub async fn read(&self, buffer: &wgpu::Buffer, offset: u64, size: u64) -> Option<Vec<u8>> {
        if size == 0 {
            return Some(Vec::new());
        }
        let start = offset & !3;
        let end = (offset + size).next_multiple_of(4).min(buffer.size());
        let staging = self.buffer(end - start, B::MAP_READ | B::COPY_DST);
        let mut encoder = self.encoder();
        encoder.copy_buffer_to_buffer(buffer, start, &staging, 0, end - start);
        self.submit(encoder);
        let bytes = self.map(&staging).await?;
        let from = (offset - start) as usize;
        bytes.get(from..from + size as usize).map(<[u8]>::to_vec)
    }

    /// The bytes of a buffer made to be mapped.
    pub async fn map(&self, staging: &wgpu::Buffer) -> Option<Vec<u8>> {
        let mapped = Signal::new();
        let failed = Arc::new(AtomicBool::new(false));
        let (fired, flag) = (mapped.clone(), failed.clone());
        staging
            .slice(..)
            .map_async(wgpu::MapMode::Read, move |result| {
                flag.store(result.is_err(), Ordering::Release);
                fired.fire();
            });
        mapped.done().await;
        if failed.load(Ordering::Acquire) {
            return None;
        }
        let bytes = staging.slice(..).get_mapped_range().ok()?.to_vec();
        staging.unmap();
        Some(bytes)
    }

    fn compute(&self, name: &'static str) -> wgpu::ComputePipeline {
        let mut all = self.compute.borrow_mut();
        let made = all.entry(name).or_insert_with(|| {
            let source = include_str!("gpu/compute.wgsl");
            let module = self
                .device
                .create_shader_module(wgpu::ShaderModuleDescriptor {
                    label: Some(name),
                    source: wgpu::ShaderSource::Wgsl(source.into()),
                });
            self.device
                .create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                    label: Some(name),
                    layout: None,
                    module: &module,
                    entry_point: Some(name),
                    compilation_options: Default::default(),
                    cache: None,
                })
        });
        made.clone()
    }

    /// Runs one of the compute shaders over buffers, each from an offset of 256 bytes' steps.
    fn run(
        &self,
        encoder: &mut CommandEncoder,
        name: &'static str,
        params: [u32; 12],
        buffers: &[(u32, &wgpu::Buffer, u64)],
        groups: (u32, u32),
    ) {
        let pipeline = self.compute(name);
        let bytes: Vec<u8> = params.iter().flat_map(|word| word.to_le_bytes()).collect();
        let params = self.filled(&bytes, B::UNIFORM);
        let mut entries = vec![wgpu::BindGroupEntry {
            binding: 0,
            resource: params.as_entire_binding(),
        }];
        for (binding, buffer, offset) in buffers {
            entries.push(wgpu::BindGroupEntry {
                binding: *binding,
                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                    buffer,
                    offset: *offset,
                    size: self.within(buffer, *offset),
                }),
            });
        }
        let group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some(name),
            layout: &pipeline.get_bind_group_layout(0),
            entries: &entries,
        });
        let mut pass = encoder.begin_compute_pass(&Default::default());
        pass.set_pipeline(&pipeline);
        pass.set_bind_group(0, &group, &[]);
        pass.dispatch_workgroups(groups.0, groups.1, 1);
    }

    /// As much of a buffer from there as a shader may be given.
    fn within(&self, buffer: &wgpu::Buffer, offset: u64) -> Option<std::num::NonZeroU64> {
        let most = self.limits.max_storage_buffer_binding_size;
        std::num::NonZeroU64::new((buffer.size() - offset).min(most) & !3)
    }

    /// Copies rows between spacings WebGPU's own copies do not take.
    pub fn restride(
        &self,
        encoder: &mut CommandEncoder,
        from: (&wgpu::Buffer, u64),
        to: (&wgpu::Buffer, u64),
        rows: Rows,
    ) {
        let (from_base, to_base) = (from.1 & !255, to.1 & !255);
        let (start, end) = (to.1 - to_base, to.1 - to_base + rows.reach());
        let first = start / 4;
        let words = end.div_ceil(4) - first;
        let across = 64 * 1024;
        let params = [
            (from.1 - from_base) as u32,
            rows.from_row,
            rows.from_layer,
            rows.bytes,
            start as u32,
            rows.to_row,
            rows.to_layer,
            rows.rows,
            rows.layers,
            first as u32,
            words as u32,
            across as u32,
        ];
        let groups = (
            words.min(across).div_ceil(64) as u32,
            words.div_ceil(across) as u32,
        );
        let buffers = [(1, from.0, from_base), (2, to.0, to_base)];
        self.run(encoder, "restride", params, &buffers, groups);
    }

    /// The indices of a list that draws what `count` indices of a fan or a strip do, how many,
    /// and the buffer they are in.
    pub fn triangles(
        &self,
        encoder: &mut CommandEncoder,
        indices: (&wgpu::Buffer, u64),
        (first, count): (u32, u32),
        size: u32,
        (restart, fan): (bool, bool),
    ) -> (wgpu::Buffer, u32) {
        let out = count.saturating_sub(2) * 3;
        let buffer = self.buffer(out as u64 * 4, B::STORAGE | B::INDEX | B::COPY_SRC);
        let base = indices.1 & !255;
        let start = (indices.1 - base) as u32 / size + first;
        let mut params = [0; 12];
        params[..6].copy_from_slice(&[start, count, size, restart as u32, out, fan as u32]);
        let buffers = [(1, indices.0, base), (2, &buffer, 0)];
        self.run(encoder, "triangles", params, &buffers, (1, 1));
        (buffer, out)
    }

    /// The same for vertices that are drawn in their order.
    pub fn counted_triangles(&self, count: u32, fan: bool) -> (wgpu::Buffer, u32) {
        let mut bytes = Vec::with_capacity(count.saturating_sub(2) as usize * 12);
        for i in 0..count.saturating_sub(2) {
            for index in triangle(i, fan) {
                bytes.extend_from_slice(&index.to_le_bytes());
            }
        }
        let made = bytes.len() as u32 / 4;
        (self.filled(&bytes, B::INDEX), made)
    }

    /// Fills words of a buffer.
    pub fn fill(
        &self,
        encoder: &mut CommandEncoder,
        buffer: &wgpu::Buffer,
        offset: u64,
        size: u64,
        word: u32,
    ) {
        if word == 0 {
            encoder.clear_buffer(buffer, offset, Some(size));
            return;
        }
        let base = offset & !255;
        let words = size / 4;
        let across = 64 * 1024;
        let mut params = [0; 12];
        params[..4].copy_from_slice(&[
            (offset - base) as u32 / 4,
            words as u32,
            across as u32,
            word,
        ]);
        let groups = (
            words.min(across).div_ceil(64) as u32,
            words.div_ceil(across) as u32,
        );
        self.run(encoder, "fill", params, &[(2, buffer, base)], groups);
    }

    /// The arguments of at most `most` draws, those past the count in `count` drawing nothing.
    pub fn counted(
        &self,
        encoder: &mut CommandEncoder,
        arguments: (&wgpu::Buffer, u64),
        count: (&wgpu::Buffer, u64),
        (stride, words, most): (u32, u32, u32),
    ) -> wgpu::Buffer {
        let buffer = self.buffer(most as u64 * words as u64 * 4, B::STORAGE | B::INDIRECT);
        let (base, count_base) = (arguments.1 & !255, count.1 & !255);
        let mut params = [0; 12];
        params[..5].copy_from_slice(&[
            (arguments.1 - base) as u32 / 4,
            stride / 4,
            words,
            most,
            (count.1 - count_base) as u32 / 4,
        ]);
        let buffers = [
            (1, arguments.0, base),
            (2, &buffer, 0),
            (3, count.0, count_base),
        ];
        self.run(encoder, "counted", params, &buffers, (1, 1));
        buffer
    }

    /// Adds what queries counted in parts to their results. Each part names its query, with
    /// the highest bit set for a time.
    pub fn gather(
        &self,
        encoder: &mut CommandEncoder,
        parts: &wgpu::Buffer,
        queries: &[u32],
        results: &wgpu::Buffer,
    ) {
        let bytes: Vec<u8> = queries.iter().flat_map(|one| one.to_le_bytes()).collect();
        let which = self.filled(&bytes, B::STORAGE);
        let mut params = [0; 12];
        params[0] = queries.len() as u32;
        let buffers = [(1, parts, 0), (2, results, 0), (3, &which, 0)];
        self.run(encoder, "gather", params, &buffers, (1, 1));
    }

    /// Writes results of queries into a buffer the way Vulkan's flags ask.
    pub fn answer(
        &self,
        encoder: &mut CommandEncoder,
        results: &wgpu::Buffer,
        (first, count): (u32, u32),
        to: (&wgpu::Buffer, u64),
        stride: u32,
        flags: u32,
    ) {
        let base = to.1 & !255;
        let mut params = [0; 12];
        params[..5].copy_from_slice(&[first, count, (to.1 - base) as u32 / 4, stride / 4, flags]);
        let buffers = [(1, results, 0), (2, to.0, base)];
        self.run(encoder, "answer", params, &buffers, (1, 1));
    }

    fn draw(&self, key: DrawKey) -> wgpu::RenderPipeline {
        if let Some(made) = self.draws.borrow().get(&key) {
            return made.clone();
        }
        let (draw, targets, depth, samples, writes_depth, stencil_bits) = &key;
        let mut source = include_str!("gpu/draw.wgsl").to_string();
        let number = |scalar: &Scalar| match scalar {
            Scalar::Float => "f32",
            Scalar::Int => "i32",
            Scalar::Uint => "u32",
        };
        let entry = match draw {
            Draw::Scale {
                scalar,
                volume,
                linear,
            } => {
                let one = number(scalar);
                let kind = if *volume { "3d" } else { "2d" };
                let _ = writeln!(
                    source,
                    "@group(0) @binding(1) var picture: texture_{kind}<{one}>;"
                );
                let at = if *volume {
                    "vec3<f32>(c, p.more.x)"
                } else {
                    "c"
                };
                let count = if *volume { 3 } else { 2 };
                let read = if *linear {
                    source.push_str("@group(0) @binding(2) var filtered: sampler;\n");
                    format!(
                        "textureSampleLevel(picture, filtered, {at} / vec{count}<f32>(textureDimensions(picture)), 0.0)"
                    )
                } else {
                    format!(
                        "textureLoad(picture, clamp(vec{count}<i32>(floor({at})), vec{count}<i32>(0), vec{count}<i32>(textureDimensions(picture)) - 1), 0)"
                    )
                };
                let _ = writeln!(
                    source,
                    "@fragment fn draw(@builtin(position) at: vec4<f32>) -> @location(0) vec4<{one}> {{\n    \
                     let c = read_at(at.xy);\n    return {read};\n}}"
                );
                Some("draw")
            }
            Draw::Take { part, samples } => {
                let several = *samples != Samples::One;
                let multi = if several { "_multisampled" } else { "" };
                let (kind, all) = match part {
                    Part::Colour(scalar) => {
                        let one = number(scalar);
                        (format!("texture{multi}_2d<{one}>"), format!("vec4<{one}>"))
                    }
                    Part::Depth => (format!("texture_depth{multi}_2d"), "f32".to_string()),
                    Part::Stencil(_) => (format!("texture{multi}_2d<u32>"), "vec4<u32>".into()),
                };
                let _ = writeln!(source, "@group(0) @binding(1) var picture: {kind};");
                let read = match samples {
                    Samples::One | Samples::First => "    let v = textureLoad(picture, c, 0);\n",
                    Samples::Each => "    let v = textureLoad(picture, c, i32(which));\n",
                    Samples::Average => {
                        "    let v = (textureLoad(picture, c, 0) + textureLoad(picture, c, 1) \
                         + textureLoad(picture, c, 2) + textureLoad(picture, c, 3)) / 4.0;\n"
                    }
                };
                let which = if *samples == Samples::Each {
                    ", @builtin(sample_index) which: u32"
                } else {
                    ""
                };
                let (gives, end) = match part {
                    Part::Colour(_) => {
                        (format!(" -> @location(0) {all}"), "    return v;\n".into())
                    }
                    Part::Depth => (
                        " -> @builtin(frag_depth) f32".into(),
                        "    return v;\n".into(),
                    ),
                    Part::Stencil(bit) => (
                        String::new(),
                        format!("    if (v.r & {}u) == 0u {{ discard; }}\n", 1 << bit),
                    ),
                };
                let _ = writeln!(
                    source,
                    "@fragment fn draw(@builtin(position) at: vec4<f32>{which}){gives} {{\n    \
                     let c = vec2<i32>(floor(at.xy - p.target_rect.xy + p.source.xy));\n{read}{end}}}"
                );
                Some("draw")
            }
            Draw::Bytes(plane) => {
                source.push_str("@group(0) @binding(1) var<storage, read> rows: array<u32>;\n");
                let (size, gives, end) = match plane {
                    Plane::Float => (
                        4,
                        " -> @builtin(frag_depth) f32",
                        "    return bitcast<f32>(rows[b / 4u]);\n".to_string(),
                    ),
                    Plane::Unorm16 => (
                        2,
                        " -> @builtin(frag_depth) f32",
                        "    return f32((rows[b / 4u] >> (b % 4u * 8u)) & 0xffffu) / 65535.0;\n"
                            .into(),
                    ),
                    Plane::Stencil(bit) => (
                        1,
                        "",
                        format!(
                            "    if ((rows[b / 4u] >> (b % 4u * 8u)) & {}u) == 0u {{ discard; }}\n",
                            1 << bit
                        ),
                    ),
                };
                let _ = writeln!(
                    source,
                    "@fragment fn draw(@builtin(position) at: vec4<f32>){gives} {{\n    \
                     let c = vec2<u32>(at.xy - p.target_rect.xy);\n    \
                     let b = p.colour.x + c.y * p.colour.y + c.x * {size}u;\n{end}}}"
                );
                Some("draw")
            }
            Draw::Fill { scalar, target } => {
                let one = number(scalar);
                let _ = writeln!(
                    source,
                    "@fragment fn draw() -> @location({target}) vec4<{one}> {{ return bitcast<vec4<{one}>>(p.colour); }}"
                );
                (!targets.is_empty()).then_some("draw")
            }
        };
        let module = self
            .device
            .create_shader_module(wgpu::ShaderModuleDescriptor {
                label: None,
                source: wgpu::ShaderSource::Wgsl(source.into()),
            });
        let written = match draw {
            Draw::Fill { target, .. } => *target as usize,
            _ => 0,
        };
        let colours: Vec<_> = targets
            .iter()
            .enumerate()
            .map(|(at, format)| {
                format.map(|format| wgpu::ColorTargetState {
                    format,
                    blend: None,
                    write_mask: if at == written && !*writes_depth && *stencil_bits == 0 {
                        wgpu::ColorWrites::ALL
                    } else {
                        wgpu::ColorWrites::empty()
                    },
                })
            })
            .collect();
        let face = wgpu::StencilFaceState {
            compare: wgpu::CompareFunction::Always,
            fail_op: wgpu::StencilOperation::Keep,
            depth_fail_op: wgpu::StencilOperation::Replace,
            pass_op: wgpu::StencilOperation::Replace,
        };
        let made = self
            .device
            .create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: None,
                layout: None,
                vertex: wgpu::VertexState {
                    module: &module,
                    entry_point: Some("whole"),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                primitive: Default::default(),
                depth_stencil: depth.map(|format| wgpu::DepthStencilState {
                    format,
                    depth_write_enabled: Some(*writes_depth),
                    depth_compare: Some(wgpu::CompareFunction::Always),
                    stencil: if *stencil_bits != 0 {
                        wgpu::StencilState {
                            front: face,
                            back: face,
                            read_mask: 0xff,
                            write_mask: *stencil_bits,
                        }
                    } else {
                        Default::default()
                    },
                    bias: Default::default(),
                }),
                multisample: wgpu::MultisampleState {
                    count: *samples,
                    ..Default::default()
                },
                fragment: entry.map(|entry| wgpu::FragmentState {
                    module: &module,
                    entry_point: Some(entry),
                    compilation_options: Default::default(),
                    targets: &colours,
                }),
                multiview_mask: None,
                cache: None,
            });
        self.draws.borrow_mut().insert(key, made.clone());
        made
    }

    fn draw_params(
        &self,
        source: [f32; 4],
        to: [f32; 4],
        more: [f32; 4],
        colour: [u32; 4],
    ) -> wgpu::Buffer {
        let words = source.into_iter().chain(to).chain(more).map(f32::to_bits);
        let bytes: Vec<u8> = words.chain(colour).flat_map(u32::to_le_bytes).collect();
        self.filled(&bytes, B::UNIFORM)
    }

    fn draw_group(
        &self,
        pipeline: &wgpu::RenderPipeline,
        params: &wgpu::Buffer,
        rest: &[wgpu::BindingResource<'_>],
    ) -> wgpu::BindGroup {
        let mut entries = vec![wgpu::BindGroupEntry {
            binding: 0,
            resource: params.as_entire_binding(),
        }];
        for (at, resource) in rest.iter().enumerate() {
            entries.push(wgpu::BindGroupEntry {
                binding: at as u32 + 1,
                resource: resource.clone(),
            });
        }
        self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &pipeline.get_bind_group_layout(0),
            entries: &entries,
        })
    }

    /// Draws `source`, a rectangle of `picture` in texels, over the rectangle `to` of a target.
    pub fn scale(&self, encoder: &mut CommandEncoder, scaled: Scaled<'_>) {
        let Scaled {
            picture,
            scalar,
            volume,
            source,
            target,
            format,
            to,
            linear,
        } = scaled;
        let draw = Draw::Scale {
            scalar,
            volume: volume.is_some(),
            linear,
        };
        let pipeline = self.draw((draw, vec![Some(format)], None, 1, false, 0));
        // A target turned over is a source turned over.
        let (mut source, mut to) = (source, to);
        for (low, high) in [(0, 2), (1, 3)] {
            if to[low] > to[high] {
                to.swap(low, high);
                source.swap(low, high);
            }
        }
        let area = [to[0], to[1], to[2] - to[0], to[3] - to[1]].map(|one| one.max(0.0) as u32);
        if area[2] == 0 || area[3] == 0 {
            return;
        }
        let more = [volume.unwrap_or(0.0), 0.0, 0.0, 0.0];
        let params = self.draw_params(source, to, more, [0; 4]);
        let mut rest = vec![wgpu::BindingResource::TextureView(picture)];
        let sampler;
        if linear {
            sampler = self.device.create_sampler(&wgpu::SamplerDescriptor {
                mag_filter: wgpu::FilterMode::Linear,
                min_filter: wgpu::FilterMode::Linear,
                ..Default::default()
            });
            rest.push(wgpu::BindingResource::Sampler(&sampler));
        }
        let group = self.draw_group(&pipeline, &params, &rest);
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            color_attachments: &[Some(target)],
            ..Default::default()
        });
        draw_over(&mut pass, &pipeline, &group, area);
    }

    /// Draws a rectangle of `from`, texel by texel, at `area` of a target of the same kind.
    /// `target` is a colour's; `depth` the view of a depth or a stencil.
    #[allow(clippy::too_many_arguments)]
    pub fn take(
        &self,
        encoder: &mut CommandEncoder,
        from: &wgpu::TextureView,
        source: [u32; 2],
        (part, samples): (Part, Samples),
        onto: Onto<'_>,
        (format, count): (T, u32),
        area: [u32; 4],
    ) {
        let to = [area[0] as f32, area[1] as f32, 0.0, 0.0];
        let from_texel = [source[0] as f32, source[1] as f32, 0.0, 0.0];
        let params = self.draw_params(from_texel, to, [0.0; 4], [0; 4]);
        let rest = [wgpu::BindingResource::TextureView(from)];
        match onto {
            Onto::Colour(target) => {
                let draw = Draw::Take { part, samples };
                let pipeline = self.draw((draw, vec![Some(format)], None, count, false, 0));
                let group = self.draw_group(&pipeline, &params, &rest);
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    color_attachments: &[Some(target)],
                    ..Default::default()
                });
                draw_over(&mut pass, &pipeline, &group, area);
            }
            Onto::Depth(view) => {
                let mut pass = self.depth_pass(encoder, view, format, part == Part::Depth);
                if part == Part::Depth {
                    let draw = Draw::Take { part, samples };
                    let pipeline = self.draw((draw, Vec::new(), Some(format), count, true, 0));
                    let group = self.draw_group(&pipeline, &params, &rest);
                    draw_over(&mut pass, &pipeline, &group, area);
                    return;
                }
                self.empty_stencil(&mut pass, format, count, area);
                for bit in 0..8 {
                    let part = Part::Stencil(bit);
                    let draw = Draw::Take { part, samples };
                    let key = (draw, Vec::new(), Some(format), count, false, 1 << bit);
                    let pipeline = self.draw(key);
                    let group = self.draw_group(&pipeline, &params, &rest);
                    pass.set_stencil_reference(0xff);
                    draw_over(&mut pass, &pipeline, &group, area);
                }
            }
        }
    }

    fn depth_pass<'a>(
        &self,
        encoder: &'a mut CommandEncoder,
        view: &wgpu::TextureView,
        format: T,
        depth: bool,
    ) -> wgpu::RenderPass<'a> {
        // The part that is not drawn is only read, so it stays as it is.
        encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view,
                depth_ops: (depth && format.has_depth_aspect()).then_some(KEEP_DEPTH),
                stencil_ops: (!depth && format.has_stencil_aspect()).then_some(KEEP_STENCIL),
            }),
            ..Default::default()
        })
    }

    fn empty_stencil(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        format: T,
        samples: u32,
        area: [u32; 4],
    ) {
        let (pipeline, group) = self.fill_depth(&[], format, samples, None, true);
        pass.set_stencil_reference(0);
        draw_over(pass, &pipeline, &group, area);
    }

    /// Writes a depth or a stencil that lies in a buffer onto a rectangle: WebGPU copies only
    /// whole ones, and none into a depth of 32 bits.
    pub fn write_depth(
        &self,
        encoder: &mut CommandEncoder,
        (buffer, offset, row): (&wgpu::Buffer, u64, u32),
        view: &wgpu::TextureView,
        (format, stencil): (T, bool),
        area: [u32; 4],
    ) {
        let base = offset & !255;
        let to = [area[0] as f32, area[1] as f32, 0.0, 0.0];
        let first = (offset - base) as u32;
        let params = self.draw_params([0.0; 4], to, [0.0; 4], [first, row, 0, 0]);
        let rows = [wgpu::BindingResource::Buffer(wgpu::BufferBinding {
            buffer,
            offset: base,
            size: self.within(buffer, base),
        })];
        let mut pass = self.depth_pass(encoder, view, format, !stencil);
        if !stencil {
            let plane = if format == T::Depth16Unorm {
                Plane::Unorm16
            } else {
                Plane::Float
            };
            let pipeline = self.draw((Draw::Bytes(plane), Vec::new(), Some(format), 1, true, 0));
            let group = self.draw_group(&pipeline, &params, &rows);
            draw_over(&mut pass, &pipeline, &group, area);
            return;
        }
        self.empty_stencil(&mut pass, format, 1, area);
        for bit in 0..8 {
            let draw = Draw::Bytes(Plane::Stencil(bit));
            let pipeline = self.draw((draw, Vec::new(), Some(format), 1, false, 1 << bit));
            let group = self.draw_group(&pipeline, &params, &rows);
            pass.set_stencil_reference(0xff);
            draw_over(&mut pass, &pipeline, &group, area);
        }
    }

    /// The pipeline and the group that fill one target of a pass, for vkCmdClearAttachments.
    pub fn fill_colour(
        &self,
        targets: &[Option<T>],
        depth: Option<T>,
        samples: u32,
        (target, scalar, colour): (u32, Scalar, [u32; 4]),
    ) -> (wgpu::RenderPipeline, wgpu::BindGroup) {
        let draw = Draw::Fill { scalar, target };
        let pipeline = self.draw((draw, targets.to_vec(), depth, samples, false, 0));
        let params = self.draw_params([0.0; 4], [0.0; 4], [0.0; 4], colour);
        let group = self.draw_group(&pipeline, &params, &[]);
        (pipeline, group)
    }

    /// The same for the depth, the stencil or both.
    pub fn fill_depth(
        &self,
        targets: &[Option<T>],
        depth: T,
        samples: u32,
        value: Option<f32>,
        stencil: bool,
    ) -> (wgpu::RenderPipeline, wgpu::BindGroup) {
        let draw = Draw::Fill {
            scalar: Scalar::Float,
            target: 0,
        };
        // The targets are named only to agree with the pass, and nothing is written to them.
        let targets = if targets.iter().any(Option::is_some) {
            targets.to_vec()
        } else {
            Vec::new()
        };
        let bits = if stencil { 0xff } else { 0 };
        let key = (draw, targets, Some(depth), samples, value.is_some(), bits);
        let pipeline = self.draw(key);
        let more = [0.0, value.unwrap_or(0.0), 0.0, 0.0];
        let params = self.draw_params([0.0; 4], [0.0; 4], more, [0; 4]);
        let group = self.draw_group(&pipeline, &params, &[]);
        (pipeline, group)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fr50_the_triangles_of_a_fan_and_a_strip_keep_their_side_and_their_first_vertex() {
        assert_eq!(triangle(0, true), [1, 2, 0]);
        assert_eq!(triangle(2, true), [3, 4, 0]);
        assert_eq!(triangle(0, false), [0, 1, 2]);
        assert_eq!(triangle(1, false), [1, 3, 2]);
    }

    #[test]
    fn fr50_rows_reach_as_far_as_their_last_byte() {
        let rows = Rows {
            from_row: 10,
            from_layer: 20,
            to_row: 256,
            to_layer: 512,
            bytes: 10,
            rows: 2,
            layers: 3,
        };
        assert_eq!(rows.reach(), 2 * 512 + 256 + 10);
    }
}
