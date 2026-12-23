//! Vulkan's pipelines. WebGPU fixes in a pipeline what Vulkan may leave to each draw, so one of
//! the guest's is as many of WebGPU's as it is drawn with in different ways.

use std::cell::{OnceCell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use wgpu::{ShaderStages, VertexFormat};

use crate::gpu::Gpu;
use crate::objects::{compare, GroupLayout, PipelineLayout, Shader};
use crate::render_pass::Targets;
use crate::shader::{
    self, Access, Dimension, Driver, Element, Request, Scalar, Stage, Translated, UsedKind,
    Varying, DRIVER_BINDING, DRIVER_GROUP, STORED_DRIVER_BINDING,
};
use crate::vk::{self, *};

/// A shader with what the pipeline says of it.
pub struct Source {
    pub shader: Rc<Shader>,
    pub entry: String,
    pub specialized: HashMap<u32, u32>,
}

impl Source {
    pub fn new(info: &VkPipelineShaderStageCreateInfo, shader: Rc<Shader>) -> Source {
        let mut specialized = HashMap::new();
        if let Some(all) = &info.pSpecializationInfo {
            for one in &all.pMapEntries {
                let from = one.offset as usize;
                let bytes = all.pData.get(from..from + one.size as usize).unwrap_or(&[]);
                let mut word = [0; 4];
                let count = bytes.len().min(4);
                word[..count].copy_from_slice(&bytes[..count]);
                specialized.insert(one.constantID, u32::from_le_bytes(word));
            }
        }
        Source {
            shader,
            entry: info.pName.clone(),
            specialized,
        }
    }
}

/// A binding the stages of a pipeline use, one or both.
#[derive(Debug, Clone)]
pub struct Bound {
    pub set: u32,
    pub binding: u32,
    pub element: u32,
    pub plane: u32,
    pub slot: u32,
    pub kind: UsedKind,
    pub visible: ShaderStages,
}

/// A shader in the browser's language, and what the browser makes of it once it is drawn with.
pub struct Written {
    pub about: Translated,
    module: OnceCell<wgpu::ShaderModule>,
}

impl Written {
    fn new(about: Translated) -> Written {
        Written {
            about,
            module: OnceCell::new(),
        }
    }

    pub fn module(&self, gpu: &Gpu) -> &wgpu::ShaderModule {
        self.module.get_or_init(|| {
            gpu.device
                .create_shader_module(wgpu::ShaderModuleDescriptor {
                    label: None,
                    source: wgpu::ShaderSource::Wgsl(self.about.wgsl.as_str().into()),
                })
        })
    }
}

/// Shaders written for one choice of special descriptors.
pub struct Stages {
    pub first: Written,
    pub fragment: Option<Written>,
    pub bound: Vec<Bound>,
    pub pairs: Vec<(Element, Element)>,
    /// Whether anything is stored to.
    pub writes: bool,
    drivers: Vec<(Driver, ShaderStages)>,
}

fn merge(all: &mut Vec<Bound>, one: &Translated, visible: ShaderStages) {
    for used in &one.used {
        let same = all
            .iter_mut()
            .find(|other| other.set == used.set && other.slot == used.slot);
        if let Some(same) = same {
            if let Some(kind) = same.kind.shared(&used.kind) {
                same.kind = kind;
                same.visible |= visible;
                continue;
            }
        }
        all.push(Bound {
            set: used.set,
            binding: used.binding,
            element: used.element,
            plane: used.plane,
            slot: used.slot,
            kind: used.kind.clone(),
            visible,
        });
    }
}

impl Stages {
    fn new(stage: ShaderStages, first: Translated, fragment: Option<Translated>) -> Stages {
        let mut bound = Vec::new();
        let mut pairs = Vec::new();
        let mut drivers = Vec::new();
        let mut writes = false;
        let all = fragment.iter().map(|one| (one, ShaderStages::FRAGMENT));
        for (one, visible) in all.chain([(&first, stage)]) {
            merge(&mut bound, one, visible);
            pairs.extend(one.pairs.iter().copied());
            writes |= one.writes;
            if let Some(driver) = one.driver {
                match drivers.iter_mut().find(|(kind, _)| *kind == driver) {
                    Some((_, seen)) => *seen |= visible,
                    None => drivers.push((driver, visible)),
                }
            }
        }
        bound.sort_by_key(|one: &Bound| (one.set, one.slot));
        Stages {
            first: Written::new(first),
            fragment: fragment.map(Written::new),
            bound,
            pairs,
            writes,
            drivers,
        }
    }

    /// Has the browser read the shaders. The error is what it says of the first it refuses.
    pub async fn check(&self, gpu: &Gpu) -> Result<(), String> {
        for one in std::iter::once(&self.first).chain(&self.fragment) {
            // What is wrong with the text is asked for below, and is this pipeline's alone.
            let scope = gpu.device.push_error_scope(wgpu::ErrorFilter::Validation);
            let module = one.module(gpu);
            drop(scope.pop());
            let said = module.get_compilation_info().await;
            let mut wrong = said.messages.into_iter();
            let is_error = |one: &wgpu::CompilationMessage| {
                one.message_type == wgpu::CompilationMessageType::Error
            };
            if let Some(why) = wrong.find(is_error) {
                return Err(format!("the browser refuses a shader: {}", why.message));
            }
        }
        Ok(())
    }

    pub fn uses_driver(&self) -> bool {
        !self.drivers.is_empty()
    }
}

/// The bindings of a pipeline as WebGPU has them.
pub struct Groups {
    pub all: Vec<Rc<GroupLayout>>,
    /// For each group's bindings in order, which of the stages' they are; the driver's own come
    /// last and are not among them.
    pub bound: Vec<Vec<usize>>,
    pub drivers: Vec<u32>,
    pub driver_moves: bool,
    layout: wgpu::PipelineLayout,
}

fn sample_type(scalar: Scalar) -> wgpu::TextureSampleType {
    match scalar {
        Scalar::Float => wgpu::TextureSampleType::Float { filterable: true },
        Scalar::Int => wgpu::TextureSampleType::Sint,
        Scalar::Uint => wgpu::TextureSampleType::Uint,
    }
}

pub fn view_dimension(dimension: Dimension) -> wgpu::TextureViewDimension {
    match dimension {
        Dimension::Plane => wgpu::TextureViewDimension::D2,
        Dimension::Layers => wgpu::TextureViewDimension::D2Array,
        Dimension::Cube => wgpu::TextureViewDimension::Cube,
        Dimension::Cubes => wgpu::TextureViewDimension::CubeArray,
        Dimension::Volume => wgpu::TextureViewDimension::D3,
    }
}

impl Groups {
    fn new(gpu: &Gpu, stages: &Stages, layout: &PipelineLayout, look: &Seen) -> Groups {
        let mut entries: Vec<Vec<wgpu::BindGroupLayoutEntry>> = Vec::new();
        let mut bound: Vec<Vec<usize>> = Vec::new();
        let last = stages.bound.iter().map(|one| one.set).max();
        let driver = stages.uses_driver().then_some(DRIVER_GROUP);
        let groups = last.max(driver).map_or(0, |last| last as usize + 1);
        entries.resize_with(groups, Vec::new);
        bound.resize_with(groups, Vec::new);
        let mut moving = 0;
        for (at, one) in stages.bound.iter().enumerate() {
            let element = (one.set, one.binding, one.element);
            let moves = layout
                .sets
                .get(one.set as usize)
                .and_then(|set| set.bindings.get(&one.binding))
                .is_some_and(|binding| binding.dynamic.is_some());
            let ty = match &one.kind {
                UsedKind::Uniform { .. } => {
                    moving += moves as u32;
                    wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: moves,
                        min_binding_size: None,
                    }
                }
                UsedKind::Storage { read_only, .. } => wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Storage {
                        read_only: *read_only,
                    },
                    has_dynamic_offset: moves,
                    min_binding_size: None,
                },
                UsedKind::Texture {
                    scalar,
                    depth,
                    dimension,
                    multisampled,
                } => wgpu::BindingType::Texture {
                    sample_type: if *depth {
                        wgpu::TextureSampleType::Depth
                    } else if *scalar == Scalar::Float
                        && (*multisampled || look.unfilterable.contains(&element))
                    {
                        wgpu::TextureSampleType::Float { filterable: false }
                    } else {
                        sample_type(*scalar)
                    },
                    view_dimension: view_dimension(*dimension),
                    multisampled: *multisampled,
                },
                UsedKind::Image {
                    format,
                    access,
                    dimension,
                } => wgpu::BindingType::StorageTexture {
                    access: match access {
                        Access::Read => wgpu::StorageTextureAccess::ReadOnly,
                        Access::Write => wgpu::StorageTextureAccess::WriteOnly,
                        Access::ReadWrite => wgpu::StorageTextureAccess::ReadWrite,
                    },
                    format: crate::formats::from_storage(*format),
                    view_dimension: view_dimension(*dimension),
                },
                UsedKind::Sampler { comparison } => wgpu::BindingType::Sampler(if *comparison {
                    wgpu::SamplerBindingType::Comparison
                } else if is_plain(stages, look, element) {
                    wgpu::SamplerBindingType::NonFiltering
                } else {
                    wgpu::SamplerBindingType::Filtering
                }),
            };
            entries[one.set as usize].push(wgpu::BindGroupLayoutEntry {
                binding: one.slot,
                visibility: one.visible,
                ty,
                count: None,
            });
            bound[one.set as usize].push(at);
        }
        let most = gpu.limits.max_dynamic_uniform_buffers_per_pipeline_layout;
        let driver_moves = moving < most;
        let mut drivers = Vec::new();
        for (kind, visible) in &stages.drivers {
            let (binding, ty) = match kind {
                Driver::Uniform => (DRIVER_BINDING, wgpu::BufferBindingType::Uniform),
                Driver::Storage => (
                    STORED_DRIVER_BINDING,
                    wgpu::BufferBindingType::Storage { read_only: true },
                ),
            };
            drivers.push(binding);
            entries[DRIVER_GROUP as usize].push(wgpu::BindGroupLayoutEntry {
                binding,
                visibility: *visible,
                ty: wgpu::BindingType::Buffer {
                    ty,
                    has_dynamic_offset: driver_moves && *kind == Driver::Uniform,
                    min_binding_size: None,
                },
                count: None,
            });
        }
        let all: Vec<Rc<GroupLayout>> = entries.into_iter().map(|one| gpu.group(one)).collect();
        let layouts: Vec<_> = all.iter().map(|one| Some(&one.layout)).collect();
        let layout = gpu
            .device
            .create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: None,
                bind_group_layouts: &layouts,
                immediate_size: 0,
            });
        Groups {
            all,
            bound,
            drivers,
            driver_moves,
            layout,
        }
    }
}

/// Whether a sampler reads a texture WebGPU does not filter.
pub fn is_plain(stages: &Stages, look: &Seen, sampler: Element) -> bool {
    let mut pairs = stages.pairs.iter();
    pairs.any(|(image, own)| *own == sampler && look.unfilterable.contains(image))
}

/// What the descriptors a pipeline is used with change in it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct Seen {
    pub special: Vec<Element>,
    pub unfilterable: Vec<Element>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Face {
    pub fail: u32,
    pub pass: u32,
    pub depth_fail: u32,
    pub compare: u32,
    pub compare_mask: u32,
    pub write_mask: u32,
    pub reference: u32,
}

impl Face {
    fn new(one: &VkStencilOpState) -> Face {
        Face {
            fail: one.failOp,
            pass: one.passOp,
            depth_fail: one.depthFailOp,
            compare: one.compareOp,
            compare_mask: one.compareMask,
            write_mask: one.writeMask,
            reference: one.reference,
        }
    }

    fn state(&self) -> wgpu::StencilFaceState {
        let op = |op: u32| {
            use wgpu::StencilOperation as S;
            match op {
                0 => S::Keep,
                1 => S::Zero,
                2 => S::Replace,
                3 => S::IncrementClamp,
                4 => S::DecrementClamp,
                5 => S::Invert,
                6 => S::IncrementWrap,
                _ => S::DecrementWrap,
            }
        };
        wgpu::StencilFaceState {
            compare: compare(self.compare),
            fail_op: op(self.fail),
            depth_fail_op: op(self.depth_fail),
            pass_op: op(self.pass),
        }
    }
}

/// The state Vulkan lets change between draws. Binding a pipeline puts its own values here for
/// all it does not call dynamic.
#[derive(Debug, Clone, Default)]
pub struct Moving {
    pub topology: u32,
    pub cull: u32,
    pub front: u32,
    pub depth_test: bool,
    pub depth_write: bool,
    pub depth_compare: u32,
    pub stencil_test: bool,
    pub faces: [Face; 2],
    /// The constant, the clamp and the slope.
    pub bias: [f32; 3],
    pub blend: [f32; 4],
    pub viewport: VkViewport,
    pub scissor: VkRect2D,
}

/// How a buffer of vertices is laid out.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Rows {
    pub stride: u64,
    pub instances: bool,
    /// The format, the offset and the location.
    pub attributes: Vec<(VertexFormat, u64, u32)>,
}

/// All a pipeline of WebGPU's is made from beside the guest's own.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Key {
    pub seen: Seen,
    pub topology: wgpu::PrimitiveTopology,
    pub strip: Option<wgpu::IndexFormat>,
    pub cull: Option<wgpu::Face>,
    pub front: u32,
    /// Whether depth is written, and how it is compared.
    pub depth: (bool, u32),
    /// The two faces without their references, when the stencil is used.
    pub stencil: Option<[Face; 2]>,
    pub bias: [u32; 3],
    pub rows: Vec<Rows>,
}

pub struct Variant {
    pub pipeline: wgpu::RenderPipeline,
    pub stages: Rc<Stages>,
    pub groups: Rc<Groups>,
    /// Whether the depth or the stencil may change.
    pub writes_depth: bool,
}

#[derive(Clone)]
pub struct Blend {
    pub state: Option<wgpu::BlendState>,
    pub mask: wgpu::ColorWrites,
}

/// A binding of vertices as the app declares it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VertexBinding {
    pub binding: u32,
    pub stride: u32,
    pub instances: bool,
    pub attributes: Vec<(VertexFormat, u32, u32)>,
}

pub struct GraphicsPipeline {
    pub layout: Rc<PipelineLayout>,
    vertex: Source,
    fragment: Option<Source>,
    pub bindings: Vec<VertexBinding>,
    pub fixed: Moving,
    pub dynamic: HashSet<u32>,
    pub restart: bool,
    pub bias: bool,
    pub discard: bool,
    clamp: bool,
    pub samples: u32,
    sample_mask: u32,
    every_sample: bool,
    coverage: bool,
    pub targets: Targets,
    blends: Vec<Blend>,
    /// Whether the constant's alpha stands for its colours in the blending.
    pub alpha_constant: bool,
    stages: RefCell<HashMap<Vec<Element>, Rc<Stages>>>,
    groups: RefCell<HashMap<Seen, Rc<Groups>>>,
    variants: RefCell<HashMap<Key, Rc<Variant>>>,
}

fn factor(factor: u32) -> Option<wgpu::BlendFactor> {
    use wgpu::BlendFactor as F;
    Some(match factor {
        0 => F::Zero,
        1 => F::One,
        2 => F::Src,
        3 => F::OneMinusSrc,
        4 => F::Dst,
        5 => F::OneMinusDst,
        6 => F::SrcAlpha,
        7 => F::OneMinusSrcAlpha,
        8 => F::DstAlpha,
        9 => F::OneMinusDstAlpha,
        10 | 12 => F::Constant,
        11 | 13 => F::OneMinusConstant,
        14 => F::SrcAlphaSaturated,
        _ => return None,
    })
}

fn blending(op: u32, from: u32, to: u32) -> Option<wgpu::BlendComponent> {
    use wgpu::{BlendFactor as F, BlendOperation as O};
    let operation = match op {
        0 => O::Add,
        1 => O::Subtract,
        2 => O::ReverseSubtract,
        3 => O::Min,
        4 => O::Max,
        _ => return None,
    };
    // Vulkan looks at no factor for the least and the most; WebGPU wants them to be one.
    let whole = matches!(operation, O::Min | O::Max);
    Some(wgpu::BlendComponent {
        src_factor: if whole { F::One } else { factor(from)? },
        dst_factor: if whole { F::One } else { factor(to)? },
        operation,
    })
}

/// Whether a colour's factors use the constant's colours, and its alpha.
fn constants(all: &[VkPipelineColorBlendAttachmentState]) -> (bool, bool) {
    let used = all
        .iter()
        .filter(|one| one.blendEnable != 0 && one.colorBlendOp < 3);
    let factors = used.flat_map(|one| [one.srcColorBlendFactor, one.dstColorBlendFactor]);
    factors.fold((false, false), |(colour, alpha), one| {
        (
            colour || matches!(one, 10 | 11),
            alpha || matches!(one, 12 | 13),
        )
    })
}

/// What a pipeline is made of beside its create info.
pub struct Parts {
    pub layout: Rc<PipelineLayout>,
    pub shaders: Vec<Option<Rc<Shader>>>,
    pub targets: Targets,
}

impl GraphicsPipeline {
    pub fn new(
        info: &VkGraphicsPipelineCreateInfo,
        parts: Parts,
        features: wgpu::Features,
    ) -> Result<GraphicsPipeline, String> {
        let mut vertex = None;
        let mut fragment = None;
        for (stage, shader) in info.pStages.iter().zip(parts.shaders) {
            let source = Source::new(stage, shader.ok_or("a shader that is not there")?);
            match stage.stage {
                vk::SHADER_STAGE_VERTEX_BIT => vertex = Some(source),
                vk::SHADER_STAGE_FRAGMENT_BIT => fragment = Some(source),
                other => return Err(format!("the shader stage {other}")),
            }
        }
        let dynamic: HashSet<u32> = info
            .pDynamicState
            .iter()
            .flat_map(|one| one.pDynamicStates.iter().copied())
            .collect();
        let mut fixed = Moving::default();
        let mut bindings = Vec::new();
        if let Some(input) = &info.pVertexInputState {
            for one in &input.pVertexBindingDescriptions {
                let attributes = input.pVertexAttributeDescriptions.iter();
                let attributes = attributes
                    .filter(|attribute| attribute.binding == one.binding)
                    .map(|attribute| {
                        let format = crate::formats::vertex(attribute.format)
                            .ok_or(format!("the vertex format {}", attribute.format))?;
                        Ok((format, attribute.offset, attribute.location))
                    })
                    .collect::<Result<Vec<_>, String>>()?;
                bindings.push(VertexBinding {
                    binding: one.binding,
                    stride: one.stride,
                    instances: one.inputRate == vk::VERTEX_INPUT_RATE_INSTANCE,
                    attributes,
                });
            }
        }
        let mut restart = false;
        if let Some(input) = &info.pInputAssemblyState {
            fixed.topology = input.topology;
            if input.topology > vk::PRIMITIVE_TOPOLOGY_TRIANGLE_FAN {
                return Err("primitives with neighbours, or patches".into());
            }
            restart = input.primitiveRestartEnable != 0;
        }
        let raster = info.pRasterizationState.clone().unwrap_or_default();
        if raster.polygonMode != vk::POLYGON_MODE_FILL {
            return Err("polygons that are not filled".into());
        }
        if raster.depthClampEnable != 0 && !features.contains(wgpu::Features::DEPTH_CLIP_CONTROL) {
            return Err("clamping the depth".into());
        }
        fixed.cull = raster.cullMode;
        fixed.front = raster.frontFace;
        fixed.bias = [
            raster.depthBiasConstantFactor,
            raster.depthBiasClamp,
            raster.depthBiasSlopeFactor,
        ];
        if let Some(view) = &info.pViewportState {
            if view.viewportCount > 1 || view.scissorCount > 1 {
                return Err("more viewports than one".into());
            }
            let viewport = view.pViewports.as_ref().and_then(|all| all.first());
            fixed.viewport = viewport.cloned().unwrap_or_default();
            let scissor = view.pScissors.as_ref().and_then(|all| all.first());
            fixed.scissor = scissor.cloned().unwrap_or_default();
        }
        let multi = info.pMultisampleState.clone().unwrap_or_default();
        let samples = multi.rasterizationSamples.max(1);
        if samples != 1 && samples != 4 {
            return Err(format!("{samples} samples"));
        }
        if multi.alphaToOneEnable != 0 {
            return Err("alpha to one".into());
        }
        let mask = multi
            .pSampleMask
            .as_ref()
            .and_then(|all| all.first().copied());
        // Shading that must reach a second sample is done for each.
        let shading = multi.sampleShadingEnable != 0
            && (samples as f32 * multi.minSampleShading).ceil() > 1.0;
        if let Some(depth) = &info.pDepthStencilState {
            if depth.depthBoundsTestEnable != 0 {
                return Err("depth bounds".into());
            }
            fixed.depth_test = depth.depthTestEnable != 0;
            fixed.depth_write = depth.depthWriteEnable != 0;
            fixed.depth_compare = depth.depthCompareOp;
            fixed.stencil_test = depth.stencilTestEnable != 0;
            fixed.faces = [Face::new(&depth.front), Face::new(&depth.back)];
        }
        let mut blends = Vec::new();
        let mut alpha_constant = false;
        if let Some(blend) = &info.pColorBlendState {
            if blend.logicOpEnable != 0 {
                return Err("logic operations".into());
            }
            fixed.blend = blend.blendConstants;
            let (colour, alpha) = constants(&blend.pAttachments);
            if colour && alpha {
                return Err("blending with the constant's colours and its alpha at once".into());
            }
            alpha_constant = alpha;
            for one in &blend.pAttachments {
                let state = if one.blendEnable != 0 {
                    let part = |op, from, to| {
                        blending(op, from, to).ok_or("a way of blending that takes two colours")
                    };
                    Some(wgpu::BlendState {
                        color: part(
                            one.colorBlendOp,
                            one.srcColorBlendFactor,
                            one.dstColorBlendFactor,
                        )?,
                        alpha: part(
                            one.alphaBlendOp,
                            one.srcAlphaBlendFactor,
                            one.dstAlphaBlendFactor,
                        )?,
                    })
                } else {
                    None
                };
                blends.push(Blend {
                    state,
                    mask: wgpu::ColorWrites::from_bits_truncate(one.colorWriteMask),
                });
            }
        }
        Ok(GraphicsPipeline {
            layout: parts.layout,
            vertex: vertex.ok_or("no vertex shader")?,
            fragment,
            bindings,
            fixed,
            dynamic,
            restart,
            bias: raster.depthBiasEnable != 0,
            discard: raster.rasterizerDiscardEnable != 0,
            clamp: raster.depthClampEnable != 0,
            samples,
            sample_mask: mask.unwrap_or(u32::MAX),
            every_sample: shading,
            coverage: multi.alphaToCoverageEnable != 0,
            targets: parts.targets,
            blends,
            alpha_constant,
            stages: RefCell::default(),
            groups: RefCell::default(),
            variants: RefCell::default(),
        })
    }

    /// Whether a colour of any attachment may change.
    pub fn draws_colour(&self) -> bool {
        let there = self.targets.colors.iter().zip(&self.blends);
        self.fragment.is_some()
            && there
                .filter(|(format, _)| format.is_some())
                .any(|(_, blend)| !blend.mask.is_empty())
    }

    pub fn stages(&self, gpu: &Gpu, special: &[Element]) -> Result<Rc<Stages>, String> {
        if let Some(made) = self.stages.borrow().get(special) {
            return Ok(made.clone());
        }
        let set: HashSet<Element> = special.iter().copied().collect();
        let request = |source, stage| Request {
            special: &set,
            every_sample: self.every_sample,
            samples: self.samples,
            ..request(gpu, source, stage, &self.layout)
        };
        let fragment = match &self.fragment {
            Some(source) if !self.discard => {
                Some(shader::translate(&request(source, Stage::Fragment))?)
            }
            _ => None,
        };
        let (wanted, taken): (&[Varying], _) = match &fragment {
            Some(one) => (&one.inputs, &one.used[..]),
            None => (&[], &[][..]),
        };
        let vertex = shader::translate(&Request {
            wanted,
            taken,
            ..request(&self.vertex, Stage::Vertex)
        })?;
        if vertex.writes {
            return Err("a vertex shader that stores".into());
        }
        let made = Rc::new(Stages::new(ShaderStages::VERTEX, vertex, fragment));
        self.stages
            .borrow_mut()
            .insert(special.to_vec(), made.clone());
        Ok(made)
    }

    pub fn variant(&self, gpu: &Gpu, key: Key) -> Result<Rc<Variant>, String> {
        if let Some(made) = self.variants.borrow().get(&key) {
            return Ok(made.clone());
        }
        let stages = self.stages(gpu, &key.seen.special)?;
        let groups = self
            .groups
            .borrow_mut()
            .entry(key.seen.clone())
            .or_insert_with(|| Rc::new(Groups::new(gpu, &stages, &self.layout, &key.seen)))
            .clone();
        let attributes: Vec<Vec<wgpu::VertexAttribute>> = key
            .rows
            .iter()
            .map(|rows| {
                let all = rows.attributes.iter();
                all.map(|(format, offset, location)| wgpu::VertexAttribute {
                    format: *format,
                    offset: *offset,
                    shader_location: *location,
                })
                .collect()
            })
            .collect();
        let buffers: Vec<_> = key
            .rows
            .iter()
            .zip(&attributes)
            .map(|(rows, attributes)| {
                Some(wgpu::VertexBufferLayout {
                    array_stride: rows.stride,
                    step_mode: if rows.instances {
                        wgpu::VertexStepMode::Instance
                    } else {
                        wgpu::VertexStepMode::Vertex
                    },
                    attributes,
                })
            })
            .collect();
        let outputs = stages
            .fragment
            .as_ref()
            .map_or(&[][..], |one| &one.about.outputs);
        let mut colours: Vec<Option<wgpu::ColorTargetState>> = Vec::new();
        for (at, format) in self.targets.colors.iter().enumerate() {
            let blend = self.blends.get(at);
            // A target the shader has no output for keeps what it has.
            let written = outputs.iter().any(|one| one.location == at as u32);
            colours.push(format.map(|format| wgpu::ColorTargetState {
                format,
                blend: blend.and_then(|one| one.state),
                write_mask: match blend {
                    Some(one) if written => one.mask,
                    _ => wgpu::ColorWrites::empty(),
                },
            }));
        }
        if self.targets.depth.is_none() && colours.iter().all(Option::is_none) {
            colours = vec![Some(wgpu::ColorTargetState {
                format: NOTHING,
                blend: None,
                write_mask: wgpu::ColorWrites::empty(),
            })];
        }
        let list = matches!(
            key.topology,
            wgpu::PrimitiveTopology::TriangleList | wgpu::PrimitiveTopology::TriangleStrip
        );
        let depth_stencil = self.targets.depth.map(|format| {
            let faces = key.stencil.filter(|_| format.has_stencil_aspect());
            wgpu::DepthStencilState {
                format,
                depth_write_enabled: Some(key.depth.0 && format.has_depth_aspect()),
                depth_compare: Some(if format.has_depth_aspect() {
                    compare(key.depth.1)
                } else {
                    wgpu::CompareFunction::Always
                }),
                stencil: faces.map_or_else(Default::default, |[front, back]| wgpu::StencilState {
                    front: front.state(),
                    back: back.state(),
                    read_mask: front.compare_mask,
                    write_mask: front.write_mask,
                }),
                bias: wgpu::DepthBiasState {
                    // WebGPU takes a bias for triangles alone, as Vulkan gives it to them alone.
                    constant: if list {
                        f32::from_bits(key.bias[0]).round() as i32
                    } else {
                        0
                    },
                    clamp: if list {
                        f32::from_bits(key.bias[1])
                    } else {
                        0.0
                    },
                    slope_scale: if list {
                        f32::from_bits(key.bias[2])
                    } else {
                        0.0
                    },
                },
            }
        });
        let pipeline = gpu
            .device
            .create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: None,
                layout: Some(&groups.layout),
                vertex: wgpu::VertexState {
                    module: stages.first.module(gpu),
                    entry_point: Some("main"),
                    compilation_options: Default::default(),
                    buffers: &buffers,
                },
                primitive: wgpu::PrimitiveState {
                    topology: key.topology,
                    strip_index_format: key.strip,
                    front_face: if key.front == vk::FRONT_FACE_CLOCKWISE {
                        wgpu::FrontFace::Cw
                    } else {
                        wgpu::FrontFace::Ccw
                    },
                    cull_mode: key.cull,
                    unclipped_depth: self.clamp,
                    polygon_mode: wgpu::PolygonMode::Fill,
                    conservative: false,
                },
                depth_stencil,
                multisample: wgpu::MultisampleState {
                    count: self.samples,
                    mask: self.sample_mask as u64,
                    alpha_to_coverage_enabled: self.coverage && self.samples > 1,
                },
                fragment: stages.fragment.as_ref().map(|one| wgpu::FragmentState {
                    module: one.module(gpu),
                    entry_point: Some("main"),
                    compilation_options: Default::default(),
                    targets: &colours,
                }),
                multiview_mask: None,
                cache: None,
            });
        let made = Rc::new(Variant {
            pipeline,
            stages,
            groups,
            writes_depth: key.depth.0 || key.stencil.is_some(),
        });
        self.variants.borrow_mut().insert(key, made.clone());
        Ok(made)
    }
}

/// The format of the picture a pass without attachments draws nothing on: WebGPU wants one.
pub const NOTHING: wgpu::TextureFormat = wgpu::TextureFormat::R8Unorm;

fn request<'a>(
    gpu: &Gpu,
    source: &'a Source,
    stage: Stage,
    layout: &'a PipelineLayout,
) -> Request<'a> {
    static NONE: std::sync::LazyLock<HashSet<Element>> = std::sync::LazyLock::new(HashSet::new);
    Request {
        code: &source.shader.0,
        entry: &source.entry,
        stage,
        specialized: &source.specialized,
        interface: &layout.interface,
        wanted: &[],
        special: &NONE,
        half: gpu.features.contains(wgpu::Features::SHADER_F16),
        samples: 1,
        every_sample: false,
        base_group: false,
        taken: &[],
        uniforms: gpu.limits.max_uniform_buffers_per_shader_stage,
    }
}

/// The images it reads as something else than a filtered colour, and whether its base group
/// is given.
type ComputeKey = (Vec<Element>, bool);

pub struct ComputePipeline {
    pub layout: Rc<PipelineLayout>,
    source: Source,
    stages: RefCell<HashMap<ComputeKey, Rc<Stages>>>,
    variants: RefCell<HashMap<(Seen, bool), Rc<ComputeVariant>>>,
}

pub struct ComputeVariant {
    pub pipeline: wgpu::ComputePipeline,
    pub stages: Rc<Stages>,
    pub groups: Rc<Groups>,
}

impl ComputePipeline {
    pub fn new(layout: Rc<PipelineLayout>, source: Source) -> ComputePipeline {
        ComputePipeline {
            layout,
            source,
            stages: RefCell::default(),
            variants: RefCell::default(),
        }
    }

    /// `based`: the groups do not start at zero.
    pub fn stages(
        &self,
        gpu: &Gpu,
        special: &[Element],
        based: bool,
    ) -> Result<Rc<Stages>, String> {
        let key = (special.to_vec(), based);
        if let Some(made) = self.stages.borrow().get(&key) {
            return Ok(made.clone());
        }
        let set: HashSet<Element> = special.iter().copied().collect();
        let one = shader::translate(&Request {
            special: &set,
            base_group: based,
            ..request(gpu, &self.source, Stage::Compute, &self.layout)
        })?;
        let made = Rc::new(Stages::new(ShaderStages::COMPUTE, one, None));
        self.stages.borrow_mut().insert(key, made.clone());
        Ok(made)
    }

    pub fn variant(
        &self,
        gpu: &Gpu,
        seen: Seen,
        based: bool,
    ) -> Result<Rc<ComputeVariant>, String> {
        let key = (seen, based);
        if let Some(made) = self.variants.borrow().get(&key) {
            return Ok(made.clone());
        }
        let stages = self.stages(gpu, &key.0.special, based)?;
        let groups = Rc::new(Groups::new(gpu, &stages, &self.layout, &key.0));
        let pipeline = gpu
            .device
            .create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: None,
                layout: Some(&groups.layout),
                module: stages.first.module(gpu),
                entry_point: Some("main"),
                compilation_options: Default::default(),
                cache: None,
            });
        let made = Rc::new(ComputeVariant {
            pipeline,
            stages,
            groups,
        });
        self.variants.borrow_mut().insert(key, made.clone());
        Ok(made)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fr50_the_least_and_the_most_take_no_factors() {
        let least = blending(3, 6, 7).unwrap();
        assert_eq!(least.src_factor, wgpu::BlendFactor::One);
        assert_eq!(least.dst_factor, wgpu::BlendFactor::One);
        // A second colour of the shader's is a feature the device does not have.
        assert!(blending(0, 15, 0).is_none());
    }

    #[test]
    fn fr50_blending_with_both_the_constants_colour_and_its_alpha_is_seen() {
        let one = |from, to| VkPipelineColorBlendAttachmentState {
            blendEnable: 1,
            srcColorBlendFactor: from,
            dstColorBlendFactor: to,
            ..Default::default()
        };
        assert_eq!(constants(&[one(10, 11)]), (true, false));
        assert_eq!(constants(&[one(12, 13)]), (false, true));
        assert_eq!(constants(&[one(10, 1), one(1, 13)]), (true, true));
    }
}
