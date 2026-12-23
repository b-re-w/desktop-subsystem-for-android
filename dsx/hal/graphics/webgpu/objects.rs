//! What the guest's Vulkan handles stand for.

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use wgpu::{TextureDimension, TextureUsages as U, TextureViewDimension};

use crate::done::Signal;
use crate::formats::{self, Format};
use crate::gpu::{Gpu, MEMORY};
use crate::pipeline::{ComputePipeline, GraphicsPipeline};
use crate::render_pass::RenderPass;
use crate::shader::{Conversion, Interface, Place, INFO_WORDS};
use crate::vk::{self, *};

/// A buffer or a texture of the GPU's that goes back to it as soon as nothing here holds it,
/// not whenever the page's garbage is collected.
#[derive(Debug)]
pub struct Owned<T: Destroy>(pub T);

pub trait Destroy {
    fn destroy(&self);
}

impl Destroy for wgpu::Buffer {
    fn destroy(&self) {
        wgpu::Buffer::destroy(self);
    }
}

impl Destroy for wgpu::Texture {
    fn destroy(&self) {
        wgpu::Texture::destroy(self);
    }
}

impl<T: Destroy> Drop for Owned<T> {
    fn drop(&mut self) {
        self.0.destroy();
    }
}

impl<T: Destroy> std::ops::Deref for Owned<T> {
    type Target = T;
    fn deref(&self) -> &T {
        &self.0
    }
}

/// Ranges of bytes, kept apart and in order.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Ranges(BTreeMap<u64, u64>);

impl Ranges {
    pub fn add(&mut self, start: u64, end: u64) {
        if start >= end {
            return;
        }
        let (mut low, mut high) = (start, end);
        let touching = self.0.range(..=end).filter(|(_, to)| **to >= start);
        for from in touching.map(|(from, _)| *from).collect::<Vec<_>>() {
            let to = self.0.remove(&from).unwrap_or(high);
            low = low.min(from);
            high = high.max(to);
        }
        self.0.insert(low, high);
    }

    pub fn touches(&self, start: u64, end: u64) -> bool {
        self.0.range(..end).any(|(_, to)| *to > start)
    }

    /// Takes a range out.
    pub fn remove(&mut self, start: u64, end: u64) {
        let cut = self.0.range(..end).filter(|(_, to)| **to > start);
        for (from, to) in cut.map(|(a, b)| (*a, *b)).collect::<Vec<_>>() {
            self.0.remove(&from);
            if from < start {
                self.0.insert(from, start);
            }
            if to > end {
                self.0.insert(end, to);
            }
        }
    }
}

/// A picture other processes and the screen see too, by its number.
#[derive(Debug)]
pub struct ColorBuffer {
    pub handle: u32,
    pub width: u32,
    pub height: u32,
    /// The Vulkan format it is kept as.
    pub format: u32,
    /// Whether the guest calls it opaque, whatever its alpha says.
    pub opaque: bool,
    pub texture: Owned<wgpu::Texture>,
    /// Happens once all that was submitted to draw on it is handed to the GPU.
    pub ready: RefCell<Signal>,
    /// The part the last composition changed; `None` for all of it.
    pub changed: Cell<Option<[i32; 4]>>,
}

impl ColorBuffer {
    /// What a reader of the picture waits for now.
    pub fn is_ready(&self) -> Signal {
        self.ready.borrow().clone()
    }
}

/// How much more than the guest asked for its memory's buffer has, so that the end of a
/// buffer the guest's length cuts short can still be bound.
const SLACK: u64 = 256;

#[derive(Debug)]
pub struct Memory {
    pub size: u64,
    pub visible: bool,
    /// Made when a buffer is bound or the guest writes to it: an image's memory has none.
    buffer: OnceCell<Owned<wgpu::Buffer>>,
    /// What the GPU wrote and the guest has not read.
    pub written: RefCell<Ranges>,
    pub color: Option<Rc<ColorBuffer>>,
}

impl Memory {
    pub fn new(size: u64, visible: bool, color: Option<Rc<ColorBuffer>>) -> Memory {
        Memory {
            size,
            visible,
            buffer: OnceCell::new(),
            written: RefCell::default(),
            color,
        }
    }

    pub fn buffer(&self, gpu: &Gpu) -> &wgpu::Buffer {
        self.buffer
            .get_or_init(|| Owned(gpu.buffer(self.size + SLACK, MEMORY)))
    }

    pub fn has_buffer(&self) -> bool {
        self.buffer.get().is_some()
    }

    /// The GPU is about to write here.
    pub fn wrote(&self, start: u64, size: u64) {
        if self.visible {
            let end = start.saturating_add(size).min(self.size);
            self.written.borrow_mut().add(start, end);
        }
    }
}

#[derive(Debug)]
pub struct Buffer {
    pub size: u64,
    pub usage: u32,
    pub memory: OnceCell<(Rc<Memory>, u64)>,
}

impl Buffer {
    pub fn requirements(&self) -> VkMemoryRequirements {
        VkMemoryRequirements {
            size: self.size.next_multiple_of(4),
            alignment: crate::advertise::ALIGNMENT,
            memoryTypeBits: 0b11,
        }
    }
}

/// A part of a buffer, as the place in its memory.
#[derive(Debug, Clone)]
pub struct Span {
    pub memory: Rc<Memory>,
    pub offset: u64,
    pub size: u64,
}

impl Span {
    pub fn end(&self) -> u64 {
        self.offset + self.size
    }

    pub fn wrote(&self) {
        self.memory.wrote(self.offset, self.size);
    }
}

impl Buffer {
    /// `size` bytes from `offset`, or all that is left of it, cut to what there is.
    pub fn span(&self, offset: u64, size: u64) -> Option<Span> {
        let (memory, base) = self.memory.get()?;
        let left = self.size.checked_sub(offset)?;
        Some(Span {
            memory: memory.clone(),
            offset: base + offset,
            size: if size == u64::MAX {
                left
            } else {
                size.min(left)
            },
        })
    }
}

#[derive(Debug)]
pub enum Pixels {
    Own(Vec<Owned<wgpu::Texture>>),
    Shared(Rc<ColorBuffer>),
}

#[derive(Debug)]
pub struct Image {
    pub format: Format,
    pub kind: u32,
    pub extent: [u32; 3],
    pub levels: u32,
    pub layers: u32,
    pub samples: u32,
    pub usage: u32,
    pub flags: u32,
    /// Whether another process' picture is to be bound to it.
    pub external: bool,
    pixels: OnceCell<Pixels>,
}

/// Why an image cannot be made.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Refused(pub &'static str);

impl Image {
    pub fn new(
        gpu: &Gpu,
        info: &VkImageCreateInfo,
        format: Format,
        color: Option<Rc<ColorBuffer>>,
    ) -> Result<Image, Refused> {
        let external = crate::chained!(info.pNext, VkExternalMemoryImageCreateInfo)
            .is_some_and(|one| one.handleTypes != 0);
        let image = Image {
            format,
            kind: info.imageType,
            extent: [info.extent.width, info.extent.height, info.extent.depth],
            levels: info.mipLevels,
            layers: info.arrayLayers,
            samples: info.samples,
            usage: info.usage,
            flags: info.flags,
            external,
            pixels: OnceCell::new(),
        };
        let list = crate::chained!(info.pNext, VkImageFormatListCreateInfo);
        for seen in list.map_or(&[][..], |one| &one.pViewFormats) {
            let other = formats::format(*seen, gpu.features)
                .ok_or(Refused("a view of a format there is none of"))?;
            if other.texture != format.texture
                && Some(other.texture) != formats::twin(format.texture)
            {
                return Err(Refused("views of formats WebGPU does not see a texture as"));
            }
        }
        if let Some(color) = color {
            image.share(color)?;
        } else if !external {
            image.make(gpu);
        }
        Ok(image)
    }

    /// Another of the same kind, with nothing in it.
    pub fn like(&self, gpu: &Gpu) -> Image {
        let image = Image {
            pixels: OnceCell::new(),
            ..*self
        };
        image.make(gpu);
        image
    }

    fn make(&self, gpu: &Gpu) {
        let mut textures = Vec::new();
        let [width, height, depth] = self.extent;
        let volume = self.kind == vk::IMAGE_TYPE_3D;
        let planes = std::iter::once(&self.format.texture).chain(self.format.chroma);
        for (plane, texture) in planes.enumerate() {
            let can = texture
                .guaranteed_format_features(gpu.features)
                .allowed_usages;
            let mut usage = U::TEXTURE_BINDING | U::COPY_SRC | U::COPY_DST;
            let drawn = vk::IMAGE_USAGE_COLOR_ATTACHMENT_BIT
                | vk::IMAGE_USAGE_DEPTH_STENCIL_ATTACHMENT_BIT
                | vk::IMAGE_USAGE_TRANSFER_DST_BIT;
            if can.contains(U::RENDER_ATTACHMENT)
                && self.format.packed.is_none()
                && (self.usage & drawn != 0 || self.samples > 1)
            {
                usage |= U::RENDER_ATTACHMENT;
            }
            // A picture stored to is kept as its plain format and seen as sRGB.
            let stored = self.usage & vk::IMAGE_USAGE_STORAGE_BIT != 0;
            let base = if stored && texture.is_srgb() {
                texture.remove_srgb_suffix()
            } else {
                *texture
            };
            if stored && formats::storage(base).is_some() {
                usage |= U::STORAGE_BINDING;
            }
            let twin: Vec<_> = formats::twin(base).into_iter().collect();
            let half = |size: u32| if plane == 0 { size } else { size.div_ceil(2) };
            textures.push(Owned(gpu.device.create_texture(&wgpu::TextureDescriptor {
                label: None,
                size: wgpu::Extent3d {
                    width: half(width),
                    height: half(height),
                    depth_or_array_layers: if volume { depth } else { self.layers },
                },
                mip_level_count: self.levels,
                sample_count: self.samples,
                dimension: if volume {
                    TextureDimension::D3
                } else {
                    TextureDimension::D2
                },
                format: base,
                usage,
                view_formats: &twin,
            })));
        }
        let _ = self.pixels.set(Pixels::Own(textures));
    }

    /// Takes another process' picture as its own.
    pub fn share(&self, color: Rc<ColorBuffer>) -> Result<(), Refused> {
        let same = color.texture.format() == self.format.texture
            || Some(color.texture.format()) == formats::twin(self.format.texture);
        if !same || self.kind != vk::IMAGE_TYPE_2D || self.levels != 1 || self.layers != 1 {
            return Err(Refused("a shared picture that is not the image's kind"));
        }
        if self.extent[0] > color.width || self.extent[1] > color.height || self.samples != 1 {
            return Err(Refused("a shared picture smaller than the image"));
        }
        if self.usage & vk::IMAGE_USAGE_STORAGE_BIT != 0
            && !color.texture.usage().contains(U::STORAGE_BINDING)
        {
            return Err(Refused("a shared picture that cannot be stored to"));
        }
        let _ = self.pixels.set(Pixels::Shared(color));
        Ok(())
    }

    /// Gives it pixels of its own if it has none yet.
    pub fn settle(&self, gpu: &Gpu) {
        if self.pixels.get().is_none() {
            self.make(gpu);
        }
    }

    pub fn is_ready(&self) -> bool {
        self.pixels.get().is_some()
    }

    /// The texture of a plane, once there is one.
    pub fn texture(&self, plane: u32) -> Option<&wgpu::Texture> {
        match self.pixels.get()? {
            Pixels::Own(all) => all.get(plane as usize).map(|one| &one.0),
            Pixels::Shared(color) => (plane == 0).then_some(&color.texture.0),
        }
    }

    pub fn color(&self) -> Option<&Rc<ColorBuffer>> {
        match self.pixels.get()? {
            Pixels::Shared(color) => Some(color),
            Pixels::Own(_) => None,
        }
    }

    pub fn is_volume(&self) -> bool {
        self.kind == vk::IMAGE_TYPE_3D
    }

    /// The size of a level.
    pub fn level(&self, level: u32) -> [u32; 3] {
        let [x, y, z] = self.extent;
        let cut = |size: u32| (size >> level).max(1);
        [cut(x), cut(y), if self.is_volume() { cut(z) } else { 1 }]
    }

    /// How many layers a range names; the last may be all that are left.
    pub fn count_layers(&self, first: u32, count: u32) -> u32 {
        count.min(self.layers.saturating_sub(first))
    }

    pub fn count_levels(&self, first: u32, count: u32) -> u32 {
        count.min(self.levels.saturating_sub(first))
    }

    pub fn requirements(&self) -> VkMemoryRequirements {
        let (across, down, bytes) = self.format.block();
        let mut size = 0u64;
        for level in 0..self.levels {
            let [x, y, z] = self.level(level);
            size += x.div_ceil(across) as u64 * y.div_ceil(down) as u64 * z as u64 * bytes as u64;
        }
        if !self.format.chroma.is_empty() {
            size = size * 3 / 2 + 2 * (self.extent[0] + self.extent[1]) as u64;
        }
        let size = size * self.layers as u64 * self.samples as u64;
        VkMemoryRequirements {
            size: size.next_multiple_of(4096),
            alignment: 4096,
            memoryTypeBits: 1 << crate::advertise::DEVICE_LOCAL,
        }
    }
}

#[derive(Debug)]
pub struct ImageView {
    pub image: Rc<Image>,
    pub format: wgpu::TextureFormat,
    pub opaque: bool,
    pub kind: u32,
    /// 3 bits for each component of a shader's: 0 to 3 the texture's, 4 zero, 5 one.
    pub swizzle: u32,
    pub aspect: u32,
    pub level: u32,
    pub levels: u32,
    pub layer: u32,
    pub layers: u32,
    views: RefCell<HashMap<Look, wgpu::TextureView>>,
}

/// One way a view is looked at.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Look {
    /// By a shader, as this dimension, of this plane; `true` for the stencil.
    Shader(TextureViewDimension, u32, bool),
    /// By a shader that stores to it.
    Stored(TextureViewDimension),
    /// By a render pass, this many layers in.
    Drawn(u32),
}

/// A component mapping in the driver's words. `opaque`: the image has no alpha of its own.
pub fn swizzle(mapping: &VkComponentMapping, opaque: bool) -> u32 {
    let all = [mapping.r, mapping.g, mapping.b, mapping.a];
    let mut out = 0;
    for (at, one) in all.into_iter().enumerate() {
        let from = match one {
            vk::COMPONENT_SWIZZLE_ZERO => 4,
            vk::COMPONENT_SWIZZLE_ONE => 5,
            vk::COMPONENT_SWIZZLE_R => 0,
            vk::COMPONENT_SWIZZLE_G => 1,
            vk::COMPONENT_SWIZZLE_B => 2,
            vk::COMPONENT_SWIZZLE_A => 3,
            _ => at as u32,
        };
        let from = if opaque && from == 3 { 5 } else { from };
        out |= from << (3 * at);
    }
    out
}

/// The mapping that changes nothing.
pub const IDENTITY: u32 = 1 << 3 | 2 << 6 | 3 << 9;
/// Red alone, as a depth or a stencil read as a colour comes out.
pub const RED_ALONE: u32 = 4 << 3 | 4 << 6 | 5 << 9;

/// The mapping `outer` of what `inner` gives.
pub fn compose(outer: u32, inner: u32) -> u32 {
    let mut out = 0;
    for at in 0..4 {
        let from = outer >> (3 * at) & 7;
        let from = if from < 4 {
            inner >> (3 * from) & 7
        } else {
            from
        };
        out |= from << (3 * at);
    }
    out
}

impl ImageView {
    pub fn new(
        image: Rc<Image>,
        info: &VkImageViewCreateInfo,
        format: Format,
    ) -> Result<ImageView, Refused> {
        let base = image.format.texture;
        if format.texture != base && Some(format.texture) != formats::twin(base) {
            return Err(Refused(
                "a view of a format WebGPU does not see the texture as",
            ));
        }
        let range = &info.subresourceRange;
        let mut mapping = swizzle(&info.components, format.opaque);
        if format.is_depth() {
            mapping = compose(mapping, RED_ALONE);
        }
        let volume = image.is_volume();
        let layers = if volume {
            range.layerCount
        } else {
            image.count_layers(range.baseArrayLayer, range.layerCount)
        };
        Ok(ImageView {
            format: format.texture,
            opaque: format.opaque,
            kind: info.viewType,
            swizzle: mapping,
            aspect: range.aspectMask,
            level: range.baseMipLevel,
            levels: image.count_levels(range.baseMipLevel, range.levelCount),
            layer: range.baseArrayLayer,
            layers,
            image,
            views: RefCell::default(),
        })
    }

    /// The same view of another image.
    pub fn of(&self, image: Rc<Image>) -> ImageView {
        ImageView {
            image,
            views: RefCell::default(),
            ..*self
        }
    }

    /// One layer for a draw that reads it texel by texel.
    pub fn one_layer(&self, layer: u32, stencil: bool) -> Option<wgpu::TextureView> {
        let texture = self.image.texture(0)?;
        let aspect = match (texture.format().is_combined_depth_stencil_format(), stencil) {
            (false, _) => wgpu::TextureAspect::All,
            (true, false) => wgpu::TextureAspect::DepthOnly,
            (true, true) => wgpu::TextureAspect::StencilOnly,
        };
        Some(texture.create_view(&wgpu::TextureViewDescriptor {
            format: if aspect == wgpu::TextureAspect::All {
                Some(self.format)
            } else {
                texture.format().aspect_specific_format(aspect)
            },
            dimension: Some(TextureViewDimension::D2),
            usage: Some(U::TEXTURE_BINDING),
            aspect,
            base_mip_level: self.level,
            mip_level_count: Some(1),
            base_array_layer: self.layer + layer,
            array_layer_count: Some(1),
            ..Default::default()
        }))
    }

    /// Whether a shader reads the stencil through it.
    pub fn is_stencil(&self) -> bool {
        self.aspect & vk::IMAGE_ASPECT_DEPTH_BIT == 0
            && self.aspect & vk::IMAGE_ASPECT_STENCIL_BIT != 0
    }

    pub fn is_depth(&self) -> bool {
        self.format.is_depth_stencil_format()
    }

    /// The slices of a volume seen as layers, which only a render pass may.
    pub fn is_slices(&self) -> bool {
        self.image.is_volume() && self.kind != vk::IMAGE_VIEW_TYPE_3D
    }

    pub fn look(&self, look: Look) -> Option<wgpu::TextureView> {
        if let Some(made) = self.views.borrow().get(&look) {
            return Some(made.clone());
        }
        let plane = match look {
            Look::Shader(_, plane, _) => plane,
            _ => 0,
        };
        let texture = self.image.texture(plane)?;
        let volume = self.image.is_volume();
        let mut wanted = wgpu::TextureViewDescriptor {
            format: Some(if plane == 0 {
                self.format
            } else {
                texture.format()
            }),
            base_mip_level: self.level,
            mip_level_count: Some(self.levels),
            base_array_layer: if volume { 0 } else { self.layer },
            ..Default::default()
        };
        match look {
            Look::Shader(dimension, _, stencil) => {
                wanted.dimension = Some(dimension);
                wanted.usage = Some(U::TEXTURE_BINDING);
                if texture.format().is_depth_stencil_format() {
                    wanted.aspect = if stencil {
                        wgpu::TextureAspect::StencilOnly
                    } else {
                        wgpu::TextureAspect::DepthOnly
                    };
                    if !texture.format().is_combined_depth_stencil_format() {
                        wanted.aspect = wgpu::TextureAspect::All;
                    } else {
                        wanted.format = texture.format().aspect_specific_format(wanted.aspect);
                    }
                }
                wanted.array_layer_count = layers_of(dimension, self.layers);
            }
            Look::Stored(dimension) => {
                wanted.dimension = Some(dimension);
                wanted.usage = Some(U::STORAGE_BINDING);
                wanted.mip_level_count = Some(1);
                wanted.array_layer_count = layers_of(dimension, self.layers);
            }
            Look::Drawn(layer) => {
                wanted.usage = Some(U::RENDER_ATTACHMENT);
                wanted.mip_level_count = Some(1);
                if volume {
                    wanted.dimension = Some(TextureViewDimension::D3);
                } else {
                    wanted.dimension = Some(TextureViewDimension::D2);
                    wanted.base_array_layer = self.layer + layer;
                    wanted.array_layer_count = Some(1);
                }
            }
        }
        let made = texture.create_view(&wanted);
        self.views.borrow_mut().insert(look, made.clone());
        Some(made)
    }

    /// The slice of a volume a render pass draws on.
    pub fn slice(&self, layer: u32) -> Option<u32> {
        self.image.is_volume().then_some(self.layer + layer)
    }

    pub fn size(&self) -> [u32; 2] {
        let [x, y, _] = self.image.level(self.level);
        [x, y]
    }

    /// Whether the two see a part of the same texels.
    pub fn overlaps(&self, other: &ImageView) -> bool {
        let meet = |a: u32, n: u32, b: u32, m: u32| a < b + m && b < a + n;
        Rc::ptr_eq(&self.image, &other.image)
            && meet(self.level, self.levels, other.level, other.levels)
            && (self.image.is_volume() || meet(self.layer, self.layers, other.layer, other.layers))
    }
}

fn layers_of(dimension: TextureViewDimension, layers: u32) -> Option<u32> {
    match dimension {
        TextureViewDimension::D3 => Some(1),
        TextureViewDimension::D1 | TextureViewDimension::D2 => Some(1),
        TextureViewDimension::Cube => Some(6),
        TextureViewDimension::CubeArray => Some(layers / 6 * 6),
        TextureViewDimension::D2Array => Some(layers),
    }
}

#[derive(Debug)]
pub struct Sampler {
    pub plain: wgpu::Sampler,
    /// The same without filtering, for a texture whose numbers WebGPU does not filter.
    nearest: OnceCell<wgpu::Sampler>,
    descriptor: wgpu::SamplerDescriptor<'static>,
    /// The words the shader's own sampling is told it in.
    pub words: [u32; 4],
    /// Whether the hardware sampler alone does not do what is asked.
    pub special: bool,
    pub conversion: Option<Rc<Conversion>>,
}

impl Sampler {
    pub fn new(
        gpu: &Gpu,
        info: &VkSamplerCreateInfo,
        conversion: Option<Rc<Conversion>>,
    ) -> Sampler {
        let mode = |mode: u32| match mode {
            vk::SAMPLER_ADDRESS_MODE_REPEAT => wgpu::AddressMode::Repeat,
            vk::SAMPLER_ADDRESS_MODE_MIRRORED_REPEAT => wgpu::AddressMode::MirrorRepeat,
            _ => wgpu::AddressMode::ClampToEdge,
        };
        let filter = |filter: u32| {
            if filter == vk::FILTER_LINEAR {
                wgpu::FilterMode::Linear
            } else {
                wgpu::FilterMode::Nearest
            }
        };
        let modes = [info.addressModeU, info.addressModeV, info.addressModeW];
        let beyond = modes
            .iter()
            .any(|mode| *mode >= vk::SAMPLER_ADDRESS_MODE_CLAMP_TO_BORDER);
        let unnormalized = info.unnormalizedCoordinates != 0;
        let mip_linear = info.mipmapMode == vk::SAMPLER_MIPMAP_MODE_LINEAR;
        let compare = (info.compareEnable != 0).then(|| compare(info.compareOp));
        let anisotropy = if info.anisotropyEnable != 0 {
            info.maxAnisotropy.clamp(1.0, 16.0) as u16
        } else {
            1
        };
        // WebGPU takes more than one only where everything is filtered.
        let whole = info.magFilter == vk::FILTER_LINEAR
            && info.minFilter == vk::FILTER_LINEAR
            && mip_linear;
        let descriptor = wgpu::SamplerDescriptor {
            label: None,
            address_mode_u: mode(info.addressModeU),
            address_mode_v: mode(info.addressModeV),
            address_mode_w: mode(info.addressModeW),
            mag_filter: filter(info.magFilter),
            min_filter: filter(info.minFilter),
            mipmap_filter: if mip_linear {
                wgpu::MipmapFilterMode::Linear
            } else {
                wgpu::MipmapFilterMode::Nearest
            },
            lod_min_clamp: info.minLod.max(0.0),
            lod_max_clamp: info.maxLod.max(info.minLod).max(0.0),
            compare,
            anisotropy_clamp: if whole { anisotropy } else { 1 },
            border_color: None,
        };
        let border = match info.borderColor {
            vk::BORDER_COLOR_FLOAT_TRANSPARENT_BLACK | vk::BORDER_COLOR_INT_TRANSPARENT_BLACK => 0,
            vk::BORDER_COLOR_FLOAT_OPAQUE_BLACK | vk::BORDER_COLOR_INT_OPAQUE_BLACK => 1,
            _ => 2,
        };
        let bias = info.mipLodBias;
        let by_hand = beyond || unnormalized || (compare.is_some() && bias != 0.0);
        let mut flags = border << 9 | info.compareOp << 15;
        for (at, mode) in modes.into_iter().enumerate() {
            flags |= mode << (3 * at);
        }
        for (is, bit) in [
            (info.minFilter == vk::FILTER_LINEAR, 0x1000),
            (info.magFilter == vk::FILTER_LINEAR, 0x2000),
            (mip_linear, 0x4000),
            (unnormalized, 0x4_0000),
            (by_hand, 0x8_0000),
        ] {
            if is {
                flags |= bit;
            }
        }
        let words = [
            flags,
            info.minLod.to_bits(),
            info.maxLod.to_bits(),
            bias.to_bits(),
        ];
        Sampler {
            plain: gpu.device.create_sampler(&descriptor),
            nearest: OnceCell::new(),
            descriptor,
            words,
            special: by_hand || bias != 0.0,
            conversion,
        }
    }

    pub fn nearest(&self, gpu: &Gpu) -> &wgpu::Sampler {
        self.nearest.get_or_init(|| {
            gpu.device.create_sampler(&wgpu::SamplerDescriptor {
                mag_filter: wgpu::FilterMode::Nearest,
                min_filter: wgpu::FilterMode::Nearest,
                mipmap_filter: wgpu::MipmapFilterMode::Nearest,
                anisotropy_clamp: 1,
                ..self.descriptor.clone()
            })
        })
    }
}

pub fn compare(op: u32) -> wgpu::CompareFunction {
    use wgpu::CompareFunction as C;
    match op {
        0 => C::Never,
        1 => C::Less,
        2 => C::Equal,
        3 => C::LessEqual,
        4 => C::Greater,
        5 => C::NotEqual,
        6 => C::GreaterEqual,
        _ => C::Always,
    }
}

#[derive(Debug, Default)]
pub struct Binding {
    pub kind: u32,
    pub count: u32,
    /// The place of its first element among the set's.
    pub first: u32,
    /// The place of its first element among the set's dynamic offsets.
    pub dynamic: Option<u32>,
    pub samplers: Vec<Rc<Sampler>>,
}

#[derive(Debug, Default)]
pub struct SetLayout {
    pub bindings: BTreeMap<u32, Binding>,
    pub elements: u32,
    pub dynamics: u32,
}

pub fn is_dynamic(kind: u32) -> bool {
    kind == vk::DESCRIPTOR_TYPE_UNIFORM_BUFFER_DYNAMIC
        || kind == vk::DESCRIPTOR_TYPE_STORAGE_BUFFER_DYNAMIC
}

fn has_info(kind: u32) -> bool {
    matches!(
        kind,
        vk::DESCRIPTOR_TYPE_SAMPLER
            | vk::DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER
            | vk::DESCRIPTOR_TYPE_SAMPLED_IMAGE
            | vk::DESCRIPTOR_TYPE_INPUT_ATTACHMENT
            | vk::DESCRIPTOR_TYPE_STORAGE_IMAGE
    )
}

impl SetLayout {
    pub fn new(
        info: &VkDescriptorSetLayoutCreateInfo,
        sampler: impl Fn(u64) -> Option<Rc<Sampler>>,
    ) -> SetLayout {
        let mut out = SetLayout::default();
        for one in &info.pBindings {
            let samplers = one.pImmutableSamplers.iter().flatten();
            let binding = Binding {
                kind: one.descriptorType,
                count: one.descriptorCount,
                samplers: samplers.filter_map(|id| sampler(*id)).collect(),
                ..Default::default()
            };
            out.bindings.insert(one.binding, binding);
        }
        for binding in out.bindings.values_mut() {
            binding.first = out.elements;
            out.elements += binding.count;
            if is_dynamic(binding.kind) {
                binding.dynamic = Some(out.dynamics);
                out.dynamics += binding.count;
            }
        }
        out
    }
}

#[derive(Debug)]
pub struct PipelineLayout {
    pub sets: Vec<Rc<SetLayout>>,
    pub interface: Interface,
}

impl PipelineLayout {
    pub fn new(sets: Vec<Rc<SetLayout>>) -> PipelineLayout {
        let mut interface = Interface::default();
        for set in &sets {
            let mut places = BTreeMap::new();
            for (number, binding) in &set.bindings {
                let conversion = binding
                    .samplers
                    .first()
                    .and_then(|one| one.conversion.as_ref());
                places.insert(
                    *number,
                    Place {
                        count: binding.count,
                        info: interface.infos,
                        conversion: conversion.map(|one| (**one).clone()),
                    },
                );
                if has_info(binding.kind) {
                    interface.infos += binding.count * INFO_WORDS;
                }
            }
            interface.sets.push(places);
        }
        PipelineLayout { sets, interface }
    }
}

#[derive(Debug, Clone, Default)]
pub enum Descriptor {
    #[default]
    Empty,
    Image {
        view: Option<Rc<ImageView>>,
        sampler: Option<Rc<Sampler>>,
    },
    Buffer {
        buffer: Rc<Buffer>,
        offset: u64,
        range: u64,
    },
}

/// What a group of a pipeline's bindings is made for; the same one serves every pipeline that
/// uses a set alike.
#[derive(Debug)]
pub struct GroupLayout {
    pub entries: Vec<wgpu::BindGroupLayoutEntry>,
    pub layout: wgpu::BindGroupLayout,
}

#[derive(Debug)]
pub struct Set {
    pub layout: Rc<SetLayout>,
    pub elements: RefCell<Vec<Descriptor>>,
    /// The groups made of what it holds now.
    pub groups: RefCell<Vec<(GroupKey, wgpu::BindGroup)>>,
}

/// Which descriptors, seen how, a set's group holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GroupKey {
    pub layout: *const GroupLayout,
    /// For each binding of the layout: the binding, the element and the plane.
    pub from: Vec<(u32, u32, u32)>,
}

impl Set {
    pub fn new(layout: Rc<SetLayout>) -> Set {
        let mut elements = vec![Descriptor::Empty; layout.elements as usize];
        for binding in layout.bindings.values() {
            for (at, sampler) in binding.samplers.iter().enumerate() {
                elements[binding.first as usize + at] = Descriptor::Image {
                    view: None,
                    sampler: Some(sampler.clone()),
                };
            }
        }
        Set {
            layout,
            elements: RefCell::new(elements),
            groups: RefCell::default(),
        }
    }

    pub fn get(&self, binding: u32, element: u32) -> Descriptor {
        let Some(place) = self.layout.bindings.get(&binding) else {
            return Descriptor::Empty;
        };
        let elements = self.elements.borrow();
        let found = elements.get((place.first + element) as usize);
        found.cloned().unwrap_or_default()
    }

    /// Writes `all` from an element on. A write longer than its binding goes on in the next.
    pub fn put(&self, binding: u32, element: u32, all: impl Iterator<Item = Descriptor>) {
        let Some(place) = self.layout.bindings.get(&binding) else {
            return;
        };
        self.groups.borrow_mut().clear();
        let mut elements = self.elements.borrow_mut();
        let first = (place.first + element) as usize;
        for (at, mut one) in all.enumerate() {
            let Some(to) = elements.get_mut(first + at) else {
                return;
            };
            // A sampler the layout holds stays what the layout says.
            let fixed = self.layout.bindings.values().find_map(|b| {
                let within = (first + at).checked_sub(b.first as usize)?;
                b.samplers.get(within)
            });
            if let (Descriptor::Image { sampler, .. }, Some(fixed)) = (&mut one, fixed) {
                *sampler = Some(fixed.clone());
            }
            *to = one;
        }
    }
}

#[derive(Debug, Default)]
pub struct DescriptorPool {
    /// The numbers its sets get, told to the guest beforehand.
    pub ids: Vec<u64>,
    pub most: u32,
    pub live: RefCell<HashSet<u64>>,
}

#[derive(Debug)]
pub struct Template(pub Vec<VkDescriptorUpdateTemplateEntry>);

#[derive(Debug, Default)]
pub struct Fence(RefCell<Signal>);

impl Fence {
    pub fn new(signaled: bool) -> Fence {
        let signal = if signaled {
            Signal::happened()
        } else {
            Signal::new()
        };
        Fence(RefCell::new(signal))
    }

    pub fn signal(&self) -> Signal {
        self.0.borrow().clone()
    }

    pub fn reset(&self) {
        if self.0.borrow().is_done() {
            *self.0.borrow_mut() = Signal::new();
        }
    }
}

#[derive(Debug)]
pub enum Semaphore {
    /// Signalled once for each wait.
    Binary(RefCell<Signal>),
    Timeline(Timeline),
}

/// A counter the queue and the guest move. What the queue has been handed is ordered behind
/// everything before it, so another submission need not wait for the GPU; the guest itself
/// must only see what the GPU has finished.
#[derive(Debug, Default)]
pub struct Timeline {
    pub handed: Cell<u64>,
    pub moved: Signal,
    pub finished: Arc<AtomicU64>,
    pub seen: Signal,
}

impl Timeline {
    pub fn new(value: u64) -> Timeline {
        let one = Timeline::default();
        one.set(value);
        one
    }

    /// The guest itself signals it.
    pub fn set(&self, value: u64) {
        self.hand(value);
        self.finished.fetch_max(value, Ordering::AcqRel);
        self.seen.fire();
    }

    pub fn hand(&self, value: u64) {
        self.handed.set(self.handed.get().max(value));
        self.moved.fire();
    }

    pub fn value(&self) -> u64 {
        self.finished.load(Ordering::Acquire)
    }

    pub async fn handed_to(&self, value: u64) {
        loop {
            let seen = self.moved.count();
            if self.handed.get() >= value {
                return;
            }
            self.moved.past(seen).await;
        }
    }
}

#[derive(Debug, Default)]
pub struct Event {
    pub set: Cell<bool>,
    pub changed: Signal,
}

impl Event {
    pub fn put(&self, set: bool) {
        self.set.set(set);
        self.changed.fire();
    }

    pub async fn happened(&self) {
        loop {
            let seen = self.changed.count();
            if self.set.get() {
                return;
            }
            self.changed.past(seen).await;
        }
    }
}

#[derive(Debug)]
pub struct QueryPool {
    pub kind: u32,
    pub count: u32,
    /// 4 words for each query: the result's halves, whether it is there, and nothing.
    pub results: Owned<wgpu::Buffer>,
}

#[derive(Debug, Default)]
pub struct CommandPool {
    pub buffers: RefCell<HashSet<u64>>,
}

#[derive(Debug, Default)]
pub struct CommandBuffer {
    pub calls: RefCell<Rc<Vec<Call>>>,
    /// Why what was recorded cannot run, when it cannot.
    pub broken: RefCell<Option<String>>,
}

pub struct Shader(pub Vec<u32>);

pub struct Framebuffer {
    pub views: Vec<Rc<ImageView>>,
    pub size: [u32; 2],
    pub layers: u32,
}

macro_rules! objects {
    ($($kind:ident($held:ty) $name:ident,)*) => {
        /// Whatever a handle stands for.
        pub enum Object {
            Instance,
            Physical(u64),
            $($kind(Rc<$held>),)*
        }

        impl Objects {
            $(
                pub fn $name(&self, handle: u64) -> Option<Rc<$held>> {
                    match self.all.get(&handle) {
                        Some(Object::$kind(one)) => Some(one.clone()),
                        _ => None,
                    }
                }
            )*
        }
    };
}

objects! {
    Device(crate::device::Device) device,
    Memory(Memory) memory,
    Buffer(Buffer) buffer,
    Image(Image) image,
    View(ImageView) view,
    Sampler(Sampler) sampler,
    Conversion(Conversion) conversion,
    Shader(Shader) shader,
    SetLayout(SetLayout) set_layout,
    PipelineLayout(PipelineLayout) pipeline_layout,
    DescriptorPool(DescriptorPool) descriptor_pool,
    Set(Set) set,
    Template(Template) template,
    Graphics(GraphicsPipeline) graphics,
    Compute(ComputePipeline) compute,
    RenderPass(RenderPass) render_pass,
    Framebuffer(Framebuffer) framebuffer,
    Fence(Fence) fence,
    Semaphore(Semaphore) semaphore,
    Event(Event) event,
    QueryPool(QueryPool) query_pool,
    CommandPool(CommandPool) command_pool,
    CommandBuffer(CommandBuffer) command_buffer,
    PipelineCache(()) pipeline_cache,
}

/// A process' handles. Its queue has the handle after its device's.
#[derive(Default)]
pub struct Objects {
    all: HashMap<u64, Object>,
    last: u64,
}

impl Objects {
    pub fn number(&mut self) -> u64 {
        self.last += 1;
        self.last
    }

    pub fn add(&mut self, one: Object) -> u64 {
        let handle = self.number();
        self.all.insert(handle, one);
        handle
    }

    pub fn put(&mut self, handle: u64, one: Object) {
        self.all.insert(handle, one);
    }

    pub fn remove(&mut self, handle: u64) -> Option<Object> {
        self.all.remove(&handle)
    }

    pub fn devices(&self) -> Vec<Rc<crate::device::Device>> {
        let devices = self.all.values().filter_map(|one| match one {
            Object::Device(device) => Some(device.clone()),
            _ => None,
        });
        devices.collect()
    }

    pub fn instance_of(&self, handle: u64) -> Option<u64> {
        match self.all.get(&handle) {
            Some(Object::Physical(instance)) => Some(*instance),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fr50_what_the_gpu_wrote_is_told_once() {
        let mut all = Ranges::default();
        all.add(0, 10);
        all.add(20, 30);
        assert!(!all.touches(10, 20));
        all.add(10, 20);
        assert_eq!(all.0, BTreeMap::from([(0, 30)]));
        all.remove(5, 25);
        assert!(!all.touches(5, 25));
        assert!(all.touches(0, 5) && all.touches(25, 30));
    }

    #[test]
    fn fr50_a_swizzle_of_a_picture_without_alpha_reads_one() {
        let as_is = VkComponentMapping::default();
        assert_eq!(swizzle(&as_is, false), IDENTITY);
        let opaque = swizzle(&as_is, true);
        assert_eq!(opaque >> 9 & 7, 5);
        let bgra = VkComponentMapping {
            r: vk::COMPONENT_SWIZZLE_B,
            g: 0,
            b: vk::COMPONENT_SWIZZLE_R,
            a: 0,
        };
        // Blue of a depth read as a colour is zero, whatever the view says.
        assert_eq!(compose(swizzle(&bgra, false), RED_ALONE) & 7, 4);
    }

    #[test]
    fn fr50_the_guest_sees_a_timeline_only_as_far_as_the_gpu_came() {
        let one = Timeline::new(3);
        one.hand(5);
        assert_eq!(one.value(), 3);
        assert_eq!(one.handed.get(), 5);
    }
}
