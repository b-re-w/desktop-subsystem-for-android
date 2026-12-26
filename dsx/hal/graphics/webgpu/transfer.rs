//! Vulkan's copies, scalings and clears. WebGPU copies what its own rules allow: rows of 256
//! bytes' steps, whole depths, no buffer onto itself. The rest goes through a buffer or a draw.

use std::rc::Rc;

use wgpu::{
    BufferUsages as B, CommandEncoder, Extent3d, Origin3d, TexelCopyBufferInfo,
    TexelCopyBufferLayout, TexelCopyTextureInfo, Texture, TextureAspect, TextureFormat as T,
    TextureUsages as U, TextureViewDimension,
};

use crate::formats::{self, Packed};
use crate::gpu::{Gpu, Onto, Part, Rows, Samples, Scaled};
use crate::objects::{Buffer, Image, Owned, Span};
use crate::shader::Scalar;
use crate::unpack::{self, Blocks};
use crate::vk::{self, *};

const ROW: u32 = 256;
const RELAY: B = B::COPY_SRC.union(B::COPY_DST).union(B::STORAGE);

/// Commands that are being written down for the GPU, and what lives only as long as they do.
pub struct Work {
    pub gpu: Rc<Gpu>,
    open: Option<CommandEncoder>,
    buffers: Vec<Owned<wgpu::Buffer>>,
    textures: Vec<Rc<Image>>,
}

/// One subresource's plane of an image.
struct Side<'a> {
    texture: &'a Texture,
    aspect: TextureAspect,
    level: u32,
    /// A block's texels across and down, and its bytes.
    block: (u32, u32, u32),
    packed: Option<Packed>,
    /// The level's whole size.
    whole: [u32; 3],
}

/// Rows of blocks in a buffer.
#[derive(Clone)]
struct Laid {
    buffer: wgpu::Buffer,
    offset: u64,
    row: u32,
    layer: u32,
}

fn extent(size: [u32; 3]) -> Extent3d {
    Extent3d {
        width: size[0],
        height: size[1],
        depth_or_array_layers: size[2],
    }
}

impl Side<'_> {
    fn spot(&self, [x, y, z]: [u32; 3]) -> TexelCopyTextureInfo<'_> {
        TexelCopyTextureInfo {
            texture: self.texture,
            mip_level: self.level,
            origin: Origin3d { x, y, z },
            aspect: self.aspect,
        }
    }

    /// The size in whole blocks, which is what a copy moves.
    fn whole_blocks(&self, [x, y, z]: [u32; 3]) -> [u32; 3] {
        let (across, down, _) = self.block;
        [x.next_multiple_of(across), y.next_multiple_of(down), z]
    }

    fn is_depth(&self) -> bool {
        self.texture.format().is_depth_stencil_format()
    }

    fn is_stencil(&self) -> bool {
        self.aspect == TextureAspect::StencilOnly || self.texture.format() == T::Stencil8
    }

    fn is_all(&self, origin: [u32; 3], size: [u32; 3]) -> bool {
        origin[0] == 0 && origin[1] == 0 && size[0] == self.whole[0] && size[1] == self.whole[1]
    }

    /// One layer as a draw sees it.
    fn view(&self, layer: u32, usage: U) -> wgpu::TextureView {
        self.texture.create_view(&wgpu::TextureViewDescriptor {
            dimension: Some(TextureViewDimension::D2),
            usage: Some(usage),
            aspect: if usage == U::TEXTURE_BINDING {
                self.aspect
            } else {
                TextureAspect::All
            },
            base_mip_level: self.level,
            mip_level_count: Some(1),
            base_array_layer: layer,
            array_layer_count: Some(1),
            ..Default::default()
        })
    }
}

fn aspects(mask: u32) -> impl Iterator<Item = u32> {
    (0..7)
        .map(|bit| 1 << bit)
        .filter(move |bit| mask & bit != 0)
}

fn side(image: &Image, aspect: u32, level: u32) -> Result<Side<'_>, String> {
    let plane = match aspect {
        vk::IMAGE_ASPECT_PLANE_1_BIT => 1,
        vk::IMAGE_ASPECT_PLANE_2_BIT => 2,
        _ => 0,
    };
    let texture = image.texture(plane).ok_or("an image without memory")?;
    let format = texture.format();
    let (aspect, block) = if format.is_combined_depth_stencil_format() {
        if aspect == vk::IMAGE_ASPECT_STENCIL_BIT {
            (TextureAspect::StencilOnly, (1, 1, 1))
        } else {
            (TextureAspect::DepthOnly, (1, 1, 4))
        }
    } else if plane == 0 {
        (TextureAspect::All, image.format.block())
    } else {
        let bytes = format.block_copy_size(None).unwrap_or(1);
        (TextureAspect::All, (1, 1, bytes))
    };
    let [x, y, z] = image.level(level);
    let half = |size: u32| if plane == 0 { size } else { size.div_ceil(2) };
    Ok(Side {
        texture,
        aspect,
        level,
        block,
        packed: image.format.packed,
        whole: [half(x), half(y), z],
    })
}

/// Where a region begins and how large it is, a layer being as good as a depth.
fn region(
    image: &Image,
    sub: &VkImageSubresourceLayers,
    offset: &VkOffset3D,
    size: &VkExtent3D,
) -> ([u32; 3], [u32; 3]) {
    let (z, depth) = if image.is_volume() {
        (offset.z as u32, size.depth)
    } else {
        (
            sub.baseArrayLayer,
            image.count_layers(sub.baseArrayLayer, sub.layerCount),
        )
    };
    (
        [offset.x as u32, offset.y as u32, z],
        [size.width, size.height, depth],
    )
}

pub fn scalar(format: T) -> Scalar {
    match format.sample_type(None, None) {
        Some(wgpu::TextureSampleType::Sint) => Scalar::Int,
        Some(wgpu::TextureSampleType::Uint) => Scalar::Uint,
        _ => Scalar::Float,
    }
}

/// A colour's bits as the number WebGPU clears a target of this format with.
pub fn colour(bits: [u32; 4], format: T) -> wgpu::Color {
    let one = |bits: u32| match scalar(format) {
        Scalar::Float => f64::from(f32::from_bits(bits)),
        Scalar::Int => f64::from(bits as i32),
        Scalar::Uint => f64::from(bits),
    };
    wgpu::Color {
        r: one(bits[0]),
        g: one(bits[1]),
        b: one(bits[2]),
        a: one(bits[3]),
    }
}

/// A colour as a texel of a format no pass draws on.
fn texel(format: T, bits: [u32; 4]) -> Option<Vec<u8>> {
    let float = bits.map(f32::from_bits);
    let signed = |one: f32| (one.clamp(-1.0, 1.0) * 127.0).round() as i8 as u8;
    Some(match format {
        T::R8Snorm => vec![signed(float[0])],
        T::Rg8Snorm => float[..2].iter().map(|one| signed(*one)).collect(),
        T::Rgba8Snorm => float.iter().map(|one| signed(*one)).collect(),
        T::Rgb9e5Ufloat => shared_exponent([float[0], float[1], float[2]])
            .to_le_bytes()
            .to_vec(),
        T::Rg11b10Ufloat => {
            let (r, g) = (small(float[0], 6), small(float[1], 6));
            let word = r | g << 11 | small(float[2], 5) << 22;
            word.to_le_bytes().to_vec()
        }
        _ => return None,
    })
}

/// A float without a sign, of 5 bits of exponent and `bits` of fraction.
fn small(value: f32, bits: u32) -> u32 {
    if value.is_nan() {
        return (31 << bits) | 1;
    }
    let most = (2.0 - 1.0 / (1u32 << bits) as f32) * 32768.0;
    if value == f32::INFINITY {
        return 31 << bits;
    }
    let value = value.clamp(0.0, most);
    let exponent = if value < 1.0 / 16384.0 {
        return (value * 16384.0 * (1u32 << bits) as f32).round() as u32;
    } else {
        value.log2().floor() as i32
    };
    let part = value / 2f32.powi(exponent) - 1.0;
    // A fraction rounded up to one carries into the exponent, which is right.
    (((exponent + 15) as u32) << bits) + (part * (1u32 << bits) as f32).round() as u32
}

fn shared_exponent(colour: [f32; 3]) -> u32 {
    let colour = colour.map(|one| if one > 0.0 { one.min(65408.0) } else { 0.0 });
    let most = colour[0].max(colour[1]).max(colour[2]);
    let mut exponent = (most.max(f32::MIN_POSITIVE).log2().floor() as i32).max(-16) + 16;
    let step = |exponent: i32| 2f32.powi(exponent - 15 - 9);
    if (most / step(exponent) + 0.5).floor() as u32 == 512 {
        exponent += 1;
    }
    let one = |value: f32| (value / step(exponent) + 0.5).floor() as u32;
    one(colour[0]) | one(colour[1]) << 9 | one(colour[2]) << 18 | (exponent as u32) << 27
}

impl Work {
    pub fn new(gpu: Rc<Gpu>) -> Work {
        Work {
            gpu,
            open: None,
            buffers: Vec::new(),
            textures: Vec::new(),
        }
    }

    pub fn encoder(&mut self) -> &mut CommandEncoder {
        let gpu = &self.gpu;
        self.open.get_or_insert_with(|| gpu.encoder())
    }

    /// Hands everything written so far to the GPU. What it alone used goes with it: a buffer
    /// destroyed after it was handed over lives until the GPU is done with it.
    pub fn submit(&mut self) {
        if let Some(encoder) = self.open.take() {
            self.gpu.submit(encoder);
        }
        self.buffers.clear();
        self.textures.clear();
    }

    /// Keeps a buffer until the commands are handed over.
    pub fn keep(&mut self, buffer: wgpu::Buffer) -> wgpu::Buffer {
        self.buffers.push(Owned(buffer.clone()));
        buffer
    }

    pub fn keep_image(&mut self, image: Rc<Image>) {
        self.textures.push(image);
    }

    pub fn temporary(&mut self, size: u64, usage: B) -> wgpu::Buffer {
        let made = self.gpu.buffer(size, usage);
        self.keep(made)
    }

    pub fn filled(&mut self, bytes: &[u8], usage: B) -> wgpu::Buffer {
        let made = self.gpu.filled(bytes, usage);
        self.keep(made)
    }

    /// Copies bytes from one place to another, wherever both are.
    pub fn copy_bytes(&mut self, from: (&wgpu::Buffer, u64), to: (&wgpu::Buffer, u64), size: u64) {
        if size == 0 {
            return;
        }
        let even = (from.1 | to.1 | size).is_multiple_of(4);
        if from.0 == to.0 {
            let start = from.1 & !3;
            let whole = (from.1 + size).next_multiple_of(4) - start;
            let relay = self.temporary(whole, RELAY);
            self.encoder()
                .copy_buffer_to_buffer(from.0, start, &relay, 0, whole);
            return self.copy_bytes((&relay, from.1 - start), to, size);
        }
        if even {
            self.encoder()
                .copy_buffer_to_buffer(from.0, from.1, to.0, to.1, size);
            return;
        }
        let rows = Rows {
            from_row: size as u32,
            from_layer: size as u32,
            to_row: size as u32,
            to_layer: size as u32,
            bytes: size as u32,
            rows: 1,
            layers: 1,
        };
        let gpu = self.gpu.clone();
        gpu.restride(self.encoder(), from, to, rows);
    }

    pub fn copy_buffer(
        &mut self,
        from: &Buffer,
        to: &Buffer,
        regions: &[VkBufferCopy],
    ) -> Result<(), String> {
        for one in regions {
            let from = from.span(one.srcOffset, one.size);
            let to = to.span(one.dstOffset, one.size);
            let (from, to) = from.zip(to).ok_or("a copy past the end of a buffer")?;
            self.copy_span(&from, &to);
        }
        Ok(())
    }

    fn copy_span(&mut self, from: &Span, to: &Span) {
        let gpu = self.gpu.clone();
        let size = from.size.min(to.size);
        to.wrote();
        self.copy_bytes(
            (from.memory.buffer(&gpu), from.offset),
            (to.memory.buffer(&gpu), to.offset),
            size,
        );
    }

    pub fn update(&mut self, to: &Span, bytes: &[u8]) {
        let gpu = self.gpu.clone();
        let mut padded = bytes.to_vec();
        padded.resize(bytes.len().next_multiple_of(4), 0);
        let from = self.filled(&padded, RELAY);
        to.wrote();
        let buffer = to.memory.buffer(&gpu);
        self.copy_bytes((&from, 0), (buffer, to.offset), to.size);
    }

    pub fn fill(&mut self, to: &Span, word: u32) {
        let gpu = self.gpu.clone();
        let size = to.size & !3;
        if size > 0 {
            to.wrote();
            let buffer = to.memory.buffer(&gpu);
            gpu.fill(self.encoder(), buffer, to.offset, size, word);
        }
    }

    /// Copies a region of an image into rows of a buffer that is made for it.
    fn take_out(&mut self, side: &Side<'_>, origin: [u32; 3], size: [u32; 3]) -> Laid {
        // A depth leaves whole or not at all.
        let (start, taken) = if side.is_depth() {
            let [x, y, _] = side.whole;
            ([0, 0, origin[2]], [x, y, size[2]])
        } else {
            (origin, side.whole_blocks(size))
        };
        let (across, down, bytes) = side.block;
        let row = (taken[0] / across * bytes).next_multiple_of(ROW);
        let rows = taken[1] / down;
        let layer = row * rows;
        let buffer = self.temporary(layer as u64 * taken[2] as u64, RELAY);
        self.encoder().copy_texture_to_buffer(
            side.spot(start),
            TexelCopyBufferInfo {
                buffer: &buffer,
                layout: TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(row),
                    rows_per_image: Some(rows),
                },
            },
            extent(taken),
        );
        let (x, y) = (origin[0] - start[0], origin[1] - start[1]);
        Laid {
            buffer,
            offset: (y / down) as u64 * row as u64 + (x / across * bytes) as u64,
            row,
            layer,
        }
    }

    /// Copies rows of a buffer into a region of an image.
    fn put_in(&mut self, side: &Side<'_>, from: &Laid, origin: [u32; 3], size: [u32; 3]) {
        let (across, down, bytes) = side.block;
        let format = side.texture.format();
        let into_float = side.is_depth()
            && !side.is_stencil()
            && matches!(format, T::Depth32Float | T::Depth32FloatStencil8);
        if side.is_depth() && (into_float || !side.is_all(origin, size)) {
            let gpu = self.gpu.clone();
            for layer in 0..size[2] {
                let view = side.view(origin[2] + layer, U::RENDER_ATTACHMENT);
                let offset = from.offset + layer as u64 * from.layer as u64;
                let area = [origin[0], origin[1], size[0], size[1]];
                gpu.write_depth(
                    self.encoder(),
                    (&from.buffer, offset, from.row),
                    &view,
                    (format, side.is_stencil()),
                    area,
                );
            }
            return;
        }
        let taken = side.whole_blocks(size);
        let rows = taken[1] / down;
        let line = taken[0] / across * bytes;
        let one_row = rows == 1 && size[2] == 1;
        let unit = if side.is_depth() { 4 } else { bytes as u64 };
        let fits = (one_row
            || (from.row.is_multiple_of(ROW) && from.layer.is_multiple_of(from.row)))
            && from.offset.is_multiple_of(unit);
        let laid = if fits {
            from.clone()
        } else {
            let row = line.next_multiple_of(ROW);
            let to = Rows {
                from_row: from.row,
                from_layer: from.layer,
                to_row: row,
                to_layer: row * rows,
                bytes: line,
                rows,
                layers: size[2],
            };
            let relay = self.temporary(row as u64 * rows as u64 * size[2] as u64, RELAY);
            let gpu = self.gpu.clone();
            let source = (&from.buffer, from.offset);
            gpu.restride(self.encoder(), source, (&relay, 0), to);
            Laid {
                buffer: relay,
                offset: 0,
                row,
                layer: row * rows,
            }
        };
        self.encoder().copy_buffer_to_texture(
            TexelCopyBufferInfo {
                buffer: &laid.buffer,
                layout: TexelCopyBufferLayout {
                    offset: laid.offset,
                    bytes_per_row: (!one_row).then_some(laid.row),
                    rows_per_image: (!one_row).then_some(laid.layer / laid.row),
                },
            },
            side.spot(origin),
            extent(taken),
        );
    }

    /// The same for blocks the GPU does not know: they are read, taken apart and copied in.
    async fn unpack(
        &mut self,
        side: &Side<'_>,
        packed: Packed,
        from: &Laid,
        origin: [u32; 3],
        size: [u32; 3],
    ) -> Result<(), String> {
        let (across, down, bytes) = side.block;
        let blocks = Blocks {
            row: from.row as usize,
            layer: from.layer as usize,
            width: size[0],
            height: size[1],
            layers: size[2],
        };
        let reach = (size[2] as u64 - 1) * from.layer as u64
            + (size[1].div_ceil(down) as u64 - 1) * from.row as u64
            + (size[0].div_ceil(across) * bytes) as u64;
        // What wrote the blocks may be among the commands not handed over yet.
        if let Some(encoder) = self.open.take() {
            self.gpu.submit(encoder);
        }
        let read = self.gpu.read(&from.buffer, from.offset, reach).await;
        let texels = unpack::unpack(packed, &read.ok_or("the GPU went away")?, blocks);
        let texel = unpack::texel(packed) as u32;
        let line = size[0] * texel;
        let row = line.next_multiple_of(ROW);
        let mut rows = Vec::with_capacity((row * size[1] * size[2]) as usize);
        for one in texels.chunks_exact(line as usize) {
            rows.extend_from_slice(one);
            rows.resize(rows.len().next_multiple_of(ROW as usize), 0);
        }
        let buffer = self.filled(&rows, B::COPY_SRC);
        self.encoder().copy_buffer_to_texture(
            TexelCopyBufferInfo {
                buffer: &buffer,
                layout: TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(row),
                    rows_per_image: Some(size[1]),
                },
            },
            side.spot(origin),
            extent(size),
        );
        Ok(())
    }

    async fn put(
        &mut self,
        side: &Side<'_>,
        from: &Laid,
        origin: [u32; 3],
        size: [u32; 3],
    ) -> Result<(), String> {
        if size.contains(&0) {
            return Ok(());
        }
        match side.packed {
            Some(packed) => self.unpack(side, packed, from, origin, size).await,
            None => {
                self.put_in(side, from, origin, size);
                Ok(())
            }
        }
    }

    pub async fn copy_buffer_to_image(
        &mut self,
        from: &Buffer,
        to: &Image,
        regions: &[VkBufferImageCopy],
    ) -> Result<(), String> {
        let gpu = self.gpu.clone();
        for one in regions {
            let sub = &one.imageSubresource;
            let (origin, size) = region(to, sub, &one.imageOffset, &one.imageExtent);
            let side = side(to, sub.aspectMask, sub.mipLevel)?;
            let span = from.span(one.bufferOffset, u64::MAX);
            let span = span.ok_or("a copy past the end of a buffer")?;
            let laid = Laid {
                buffer: span.memory.buffer(&gpu).clone(),
                offset: span.offset,
                ..rows_of(one, side.block, size, span.memory.buffer(&gpu))
            };
            self.put(&side, &laid, origin, size).await?;
        }
        Ok(())
    }

    pub fn copy_image_to_buffer(
        &mut self,
        from: &Image,
        to: &Buffer,
        regions: &[VkBufferImageCopy],
    ) -> Result<(), String> {
        let gpu = self.gpu.clone();
        for one in regions {
            let sub = &one.imageSubresource;
            let (origin, size) = region(from, sub, &one.imageOffset, &one.imageExtent);
            if size.contains(&0) {
                continue;
            }
            let side = side(from, sub.aspectMask, sub.mipLevel)?;
            let span = to.span(one.bufferOffset, u64::MAX);
            let span = span.ok_or("a copy past the end of a buffer")?;
            let buffer = span.memory.buffer(&gpu);
            let wanted = rows_of(one, side.block, size, buffer);
            let (across, down, bytes) = side.block;
            let rows = Rows {
                from_row: 0,
                from_layer: 0,
                to_row: wanted.row,
                to_layer: wanted.layer,
                bytes: size[0].div_ceil(across) * bytes,
                rows: size[1].div_ceil(down),
                layers: size[2],
            };
            span.memory.wrote(span.offset, rows.reach());
            let unit = if side.is_depth() { 4 } else { bytes as u64 };
            let straight = wanted.row.is_multiple_of(ROW)
                && wanted.layer.is_multiple_of(wanted.row)
                && span.offset.is_multiple_of(unit)
                && (!side.is_depth() || side.is_all(origin, size));
            if straight {
                self.encoder().copy_texture_to_buffer(
                    side.spot(origin),
                    TexelCopyBufferInfo {
                        buffer,
                        layout: TexelCopyBufferLayout {
                            offset: span.offset,
                            bytes_per_row: Some(wanted.row),
                            rows_per_image: Some(wanted.layer / wanted.row),
                        },
                    },
                    extent(side.whole_blocks(size)),
                );
                continue;
            }
            let laid = self.take_out(&side, origin, size);
            let rows = Rows {
                from_row: laid.row,
                from_layer: laid.layer,
                ..rows
            };
            let source = (&laid.buffer, laid.offset);
            gpu.restride(self.encoder(), source, (buffer, span.offset), rows);
        }
        Ok(())
    }

    pub async fn copy_image(
        &mut self,
        from: &Image,
        to: &Image,
        regions: &[VkImageCopy],
    ) -> Result<(), String> {
        for one in regions {
            let (from_sub, to_sub) = (&one.srcSubresource, &one.dstSubresource);
            let (from_at, size) = region(from, from_sub, &one.srcOffset, &one.extent);
            let (to_at, to_size) = region(to, to_sub, &one.dstOffset, &one.extent);
            // Layers of a flat image and slices of a volume are copied to one another.
            let deep = size[2].max(to_size[2]);
            let size = [size[0], size[1], deep];
            if size.contains(&0) {
                continue;
            }
            let pairs = aspects(from_sub.aspectMask).zip(aspects(to_sub.aspectMask));
            for (from_aspect, to_aspect) in pairs {
                let a = side(from, from_aspect, from_sub.mipLevel)?;
                let b = side(to, to_aspect, to_sub.mipLevel)?;
                self.copy_side(&a, from_at, &b, to_at, size).await?;
            }
        }
        Ok(())
    }

    async fn copy_side(
        &mut self,
        a: &Side<'_>,
        from: [u32; 3],
        b: &Side<'_>,
        to: [u32; 3],
        size: [u32; 3],
    ) -> Result<(), String> {
        let samples = a.texture.sample_count();
        let (a_format, b_format) = (a.texture.format(), b.texture.format());
        let alike = a_format == b_format || Some(a_format) == formats::twin(b_format);
        let apart = a.texture != b.texture
            || a.level != b.level
            || from[2] + size[2] <= to[2]
            || to[2] + size[2] <= from[2];
        let must_be_whole = a.is_depth() || samples > 1;
        let whole = a.is_all(from, size) && b.is_all(to, size);
        // Of a depth and a stencil together WebGPU copies both or none.
        let single = !a_format.is_combined_depth_stencil_format();
        if alike && apart && single && b.packed.is_none() && (whole || !must_be_whole) {
            self.encoder().copy_texture_to_texture(
                a.spot(from),
                b.spot(to),
                extent(a.whole_blocks(size)),
            );
            return Ok(());
        }
        if samples > 1 {
            if !apart {
                return Err("a copy of samples within one picture".into());
            }
            for layer in 0..size[2] {
                let source = [from[0], from[1], from[2] + layer];
                let target = [to[0], to[1], to[2] + layer];
                self.draw_samples(a, source, b, target, size, Samples::Each)?;
            }
            return Ok(());
        }
        let laid = self.take_out(a, from, size);
        let blocks = [
            size[0].div_ceil(a.block.0) * b.block.0,
            size[1].div_ceil(a.block.1) * b.block.1,
        ];
        // The last block of a level may reach past its edge.
        let size = [
            blocks[0].min(b.whole[0].saturating_sub(to[0])),
            blocks[1].min(b.whole[1].saturating_sub(to[1])),
            size[2],
        ];
        self.put(b, &laid, to, size).await
    }

    /// Draws one layer of a picture with samples onto another.
    fn draw_samples(
        &mut self,
        a: &Side<'_>,
        from: [u32; 3],
        b: &Side<'_>,
        to: [u32; 3],
        size: [u32; 3],
        samples: Samples,
    ) -> Result<(), String> {
        let gpu = self.gpu.clone();
        if !b.texture.usage().contains(U::RENDER_ATTACHMENT) {
            return Err("samples of a picture nothing draws on".into());
        }
        let part = if a.is_stencil() {
            Part::Stencil(0)
        } else if a.is_depth() {
            Part::Depth
        } else {
            Part::Colour(scalar(a.texture.format()))
        };
        let source = a.view(from[2], U::TEXTURE_BINDING);
        let target = b.view(to[2], U::RENDER_ATTACHMENT);
        let onto = if b.is_depth() {
            Onto::Depth(&target)
        } else {
            Onto::Colour(keeping(&target, None))
        };
        gpu.take(
            self.encoder(),
            &source,
            [from[0], from[1]],
            (part, samples),
            onto,
            (b.texture.format(), b.texture.sample_count()),
            [to[0], to[1], size[0], size[1]],
        );
        Ok(())
    }

    pub fn resolve(
        &mut self,
        from: &Image,
        to: &Image,
        regions: &[VkImageResolve],
    ) -> Result<(), String> {
        for one in regions {
            let (from_sub, to_sub) = (&one.srcSubresource, &one.dstSubresource);
            let (from_at, size) = region(from, from_sub, &one.srcOffset, &one.extent);
            let (to_at, _) = region(to, to_sub, &one.dstOffset, &one.extent);
            let a = side(from, from_sub.aspectMask, from_sub.mipLevel)?;
            let b = side(to, to_sub.aspectMask, to_sub.mipLevel)?;
            let samples = match scalar(a.texture.format()) {
                Scalar::Float => Samples::Average,
                _ => Samples::First,
            };
            for layer in 0..size[2] {
                let source = [from_at[0], from_at[1], from_at[2] + layer];
                let target = [to_at[0], to_at[1], to_at[2] + layer];
                self.draw_samples(&a, source, &b, target, size, samples)?;
            }
        }
        Ok(())
    }

    pub fn blit(
        &mut self,
        from: &Rc<Image>,
        to: &Image,
        regions: &[VkImageBlit],
        filter: u32,
    ) -> Result<(), String> {
        let gpu = self.gpu.clone();
        if from.format.is_depth() || !from.format.chroma.is_empty() {
            return Err("scaling a depth or a YCbCr picture".into());
        }
        let linear = filter == vk::FILTER_LINEAR;
        for one in regions {
            let (a, b) = (&one.srcSubresource, &one.dstSubresource);
            let same = std::ptr::eq(&**from, to) && a.mipLevel == b.mipLevel;
            let source = if same {
                self.duplicate(from, a.mipLevel, 1)
            } else {
                from.clone()
            };
            let picture = source.texture(0).ok_or("an image without memory")?;
            let target = to.texture(0).ok_or("an image without memory")?;
            let [low, high] = &one.srcOffsets;
            let [to_low, to_high] = &one.dstOffsets;
            let (first, count) = if to.is_volume() {
                let (low, high) = (to_low.z.min(to_high.z), to_low.z.max(to_high.z));
                (low as u32, (high - low) as u32)
            } else {
                (
                    b.baseArrayLayer,
                    to.count_layers(b.baseArrayLayer, b.layerCount),
                )
            };
            for nth in 0..count {
                let layer = if from.is_volume() {
                    0
                } else {
                    a.baseArrayLayer + nth
                };
                // The middle of the slice written is as far into the source as into the target.
                let depth = from.is_volume().then(|| {
                    let part = if to_high.z < to_low.z {
                        1.0 - (nth as f32 + 0.5) / count as f32
                    } else {
                        (nth as f32 + 0.5) / count as f32
                    };
                    low.z as f32 + part * (high.z - low.z) as f32
                });
                let view = picture.create_view(&wgpu::TextureViewDescriptor {
                    format: Some(from.format.texture),
                    dimension: Some(if from.is_volume() {
                        TextureViewDimension::D3
                    } else {
                        TextureViewDimension::D2
                    }),
                    usage: Some(U::TEXTURE_BINDING),
                    base_mip_level: a.mipLevel,
                    mip_level_count: Some(1),
                    base_array_layer: layer,
                    array_layer_count: Some(1),
                    ..Default::default()
                });
                let (onto, slice) = drawn(to, target, b.mipLevel, first + nth);
                gpu.scale(
                    self.encoder(),
                    Scaled {
                        picture: &view,
                        scalar: scalar(from.format.texture),
                        volume: depth,
                        source: [low.x as f32, low.y as f32, high.x as f32, high.y as f32],
                        target: keeping(&onto, slice),
                        format: to.format.texture,
                        to: [
                            to_low.x as f32,
                            to_low.y as f32,
                            to_high.x as f32,
                            to_high.y as f32,
                        ],
                        linear,
                    },
                );
            }
        }
        Ok(())
    }

    /// The picture as it is now, for one that is read and written at once.
    pub fn duplicate(&mut self, image: &Rc<Image>, level: u32, levels: u32) -> Rc<Image> {
        let copy = Rc::new(image.like(&self.gpu));
        let all = (0..3).flat_map(|plane| (level..level + levels).map(move |level| (plane, level)));
        for (plane, level) in all {
            let (Some(from), Some(to)) = (image.texture(plane), copy.texture(plane)) else {
                break;
            };
            let mut size = from.size().mip_level_size(level, from.dimension());
            let (across, down) = from.format().block_dimensions();
            size.width = size.width.next_multiple_of(across);
            size.height = size.height.next_multiple_of(down);
            let spot = |texture| TexelCopyTextureInfo {
                texture,
                mip_level: level,
                origin: Origin3d::ZERO,
                aspect: TextureAspect::All,
            };
            self.encoder()
                .copy_texture_to_texture(spot(from), spot(to), size);
        }
        self.keep_image(copy.clone());
        copy
    }

    pub fn clear_colour(
        &mut self,
        image: &Image,
        bits: [u32; 4],
        ranges: &[VkImageSubresourceRange],
    ) -> Result<(), String> {
        let texture = image.texture(0).ok_or("an image without memory")?;
        let format = image.format.texture;
        let draws = texture.usage().contains(U::RENDER_ATTACHMENT);
        for range in ranges {
            let levels = image.count_levels(range.baseMipLevel, range.levelCount);
            for level in range.baseMipLevel..range.baseMipLevel + levels {
                let size = image.level(level);
                let (first, count) = if image.is_volume() {
                    (0, size[2])
                } else {
                    (
                        range.baseArrayLayer,
                        image.count_layers(range.baseArrayLayer, range.layerCount),
                    )
                };
                if draws {
                    for layer in first..first + count {
                        let (view, slice) = drawn(image, texture, level, layer);
                        let mut target = keeping(&view, slice);
                        target.ops.load = wgpu::LoadOp::Clear(colour(bits, format));
                        self.encoder()
                            .begin_render_pass(&wgpu::RenderPassDescriptor {
                                color_attachments: &[Some(target)],
                                ..Default::default()
                            });
                    }
                    continue;
                }
                let texel = texel(format, bits).ok_or("clearing a picture nothing draws on")?;
                let line = size[0] * texel.len() as u32;
                let row = line.next_multiple_of(ROW);
                let mut bytes = texel.repeat((row / texel.len() as u32 * size[1]) as usize);
                bytes.resize(bytes.len().next_multiple_of(4), 0);
                let buffer = self.filled(&bytes, B::COPY_SRC);
                let side = side(image, vk::IMAGE_ASPECT_COLOR_BIT, level)?;
                let laid = Laid {
                    buffer,
                    offset: 0,
                    row,
                    layer: row * size[1],
                };
                for layer in first..first + count {
                    self.put_in(&side, &laid, [0, 0, layer], [size[0], size[1], 1]);
                }
            }
        }
        Ok(())
    }

    pub fn clear_depth(
        &mut self,
        image: &Image,
        value: &VkClearDepthStencilValue,
        ranges: &[VkImageSubresourceRange],
    ) -> Result<(), String> {
        let texture = image.texture(0).ok_or("an image without memory")?;
        let format = texture.format();
        for range in ranges {
            let levels = image.count_levels(range.baseMipLevel, range.levelCount);
            let layers = image.count_layers(range.baseArrayLayer, range.layerCount);
            for level in range.baseMipLevel..range.baseMipLevel + levels {
                for layer in range.baseArrayLayer..range.baseArrayLayer + layers {
                    let (view, _) = drawn(image, texture, level, layer);
                    let depth = range.aspectMask & vk::IMAGE_ASPECT_DEPTH_BIT != 0;
                    let stencil = range.aspectMask & vk::IMAGE_ASPECT_STENCIL_BIT != 0;
                    self.encoder()
                        .begin_render_pass(&wgpu::RenderPassDescriptor {
                            depth_stencil_attachment: Some(
                                wgpu::RenderPassDepthStencilAttachment {
                                    view: &view,
                                    depth_ops: (depth && format.has_depth_aspect()).then_some(
                                        wgpu::Operations {
                                            load: wgpu::LoadOp::Clear(value.depth.clamp(0.0, 1.0)),
                                            store: wgpu::StoreOp::Store,
                                        },
                                    ),
                                    stencil_ops: (stencil && format.has_stencil_aspect())
                                        .then_some(wgpu::Operations {
                                            load: wgpu::LoadOp::Clear(value.stencil & 0xff),
                                            store: wgpu::StoreOp::Store,
                                        }),
                                },
                            ),
                            ..Default::default()
                        });
                }
            }
        }
        Ok(())
    }
}

/// A target that keeps what it holds where nothing is drawn.
pub fn keeping(
    view: &wgpu::TextureView,
    slice: Option<u32>,
) -> wgpu::RenderPassColorAttachment<'_> {
    wgpu::RenderPassColorAttachment {
        view,
        depth_slice: slice,
        resolve_target: None,
        ops: wgpu::Operations {
            load: wgpu::LoadOp::Load,
            store: wgpu::StoreOp::Store,
        },
    }
}

/// A layer or a slice of an image as a pass draws on it.
fn drawn(
    image: &Image,
    texture: &Texture,
    level: u32,
    layer: u32,
) -> (wgpu::TextureView, Option<u32>) {
    let volume = image.is_volume();
    let view = texture.create_view(&wgpu::TextureViewDescriptor {
        format: Some(image.format.texture),
        dimension: Some(if volume {
            TextureViewDimension::D3
        } else {
            TextureViewDimension::D2
        }),
        usage: Some(U::RENDER_ATTACHMENT),
        base_mip_level: level,
        mip_level_count: Some(1),
        base_array_layer: if volume { 0 } else { layer },
        array_layer_count: Some(1),
        ..Default::default()
    });
    (view, volume.then_some(layer))
}

/// How a region lies in the guest's buffer.
fn rows_of(
    one: &VkBufferImageCopy,
    (across, down, bytes): (u32, u32, u32),
    size: [u32; 3],
    buffer: &wgpu::Buffer,
) -> Laid {
    let or = |given: u32, size: u32| if given == 0 { size } else { given };
    let row = or(one.bufferRowLength, size[0]).div_ceil(across) * bytes;
    Laid {
        buffer: buffer.clone(),
        offset: 0,
        row,
        layer: row * or(one.bufferImageHeight, size[1]).div_ceil(down),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fr50_a_clear_colour_of_a_shared_exponent_is_what_the_format_says() {
        // 1.0 is 256 / 512 with an exponent of 16.
        assert_eq!(shared_exponent([1.0, 0.0, 0.0]), 16 << 27 | 256);
        assert_eq!(shared_exponent([0.0; 3]) & 0x07ff_ffff, 0);
        assert_eq!(small(1.0, 6), 15 << 6);
        assert_eq!(small(0.5, 5), 14 << 5);
        assert_eq!(small(-1.0, 6), 0);
        assert_eq!(small(1e9, 6), 30 << 6 | 63);
    }

    #[test]
    fn fr50_a_clear_colour_of_whole_numbers_keeps_its_sign() {
        let bits = [-3i32 as u32, 7, 0, 0];
        assert_eq!(colour(bits, T::Rgba32Sint).r, -3.0);
        assert_eq!(colour(bits, T::Rgba32Uint).r, 4294967293.0);
        assert_eq!(colour([1f32.to_bits(); 4], T::Rgba8Unorm).a, 1.0);
    }
}
