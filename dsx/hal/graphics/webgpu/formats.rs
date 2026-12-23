//! Vulkan's formats as WebGPU's.
//!
//! A format WebGPU has nothing for is one the guest's device says it does not support. The
//! compressed formats of phones are taken apart when they are uploaded where the GPU has none
//! of them.

use wgpu::{AstcBlock, AstcChannel, Features, TextureFormat as T, VertexFormat as V};

pub const SAMPLED: u32 = 0x1;
pub const STORAGE: u32 = 0x2;
pub const VERTEX: u32 = 0x40;
pub const COLOR: u32 = 0x80;
pub const BLEND: u32 = 0x100;
pub const DEPTH: u32 = 0x200;
pub const BLIT_SRC: u32 = 0x400;
pub const BLIT_DST: u32 = 0x800;
pub const LINEAR: u32 = 0x1000;
pub const TRANSFER_SRC: u32 = 0x4000;
pub const TRANSFER_DST: u32 = 0x8000;
pub const MIDPOINT_CHROMA: u32 = 0x2_0000;
pub const COSITED_CHROMA: u32 = 0x80_0000;

/// How a block of a compressed format is taken apart.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Packed {
    Etc2Rgb,
    Etc2RgbA1,
    Etc2Rgba,
    Astc(u32, u32),
    /// One or two channels of 11 bits, with or without a sign.
    Eac {
        channels: u32,
        signed: bool,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Format {
    pub vk: u32,
    /// The texture's format; of a YCbCr image, that of the first plane.
    pub texture: T,
    /// The formats of the other planes, half as wide and half as high.
    pub chroma: &'static [T],
    /// Whether its alpha is 1 whatever the texture says.
    pub opaque: bool,
    /// How an upload is taken apart, when the texture holds the picture unpacked.
    pub packed: Option<Packed>,
}

const ASTC: [(u32, u32, AstcBlock); 14] = [
    (4, 4, AstcBlock::B4x4),
    (5, 4, AstcBlock::B5x4),
    (5, 5, AstcBlock::B5x5),
    (6, 5, AstcBlock::B6x5),
    (6, 6, AstcBlock::B6x6),
    (8, 5, AstcBlock::B8x5),
    (8, 6, AstcBlock::B8x6),
    (8, 8, AstcBlock::B8x8),
    (10, 5, AstcBlock::B10x5),
    (10, 6, AstcBlock::B10x6),
    (10, 8, AstcBlock::B10x8),
    (10, 10, AstcBlock::B10x10),
    (12, 10, AstcBlock::B12x10),
    (12, 12, AstcBlock::B12x12),
];

/// The format, on a device with these features.
pub fn format(vk: u32, features: Features) -> Option<Format> {
    let plain = |texture| Format {
        vk,
        texture,
        chroma: &[],
        opaque: false,
        packed: None,
    };
    let unpacked = |native: T, feature: Features, texture: T, packed: Packed| {
        if features.contains(feature) {
            return plain(native);
        }
        Format {
            packed: Some(packed),
            ..plain(texture)
        }
    };
    let etc = Features::TEXTURE_COMPRESSION_ETC2;
    let found = match vk {
        9 => plain(T::R8Unorm),
        10 => plain(T::R8Snorm),
        13 => plain(T::R8Uint),
        14 => plain(T::R8Sint),
        16 => plain(T::Rg8Unorm),
        17 => plain(T::Rg8Snorm),
        20 => plain(T::Rg8Uint),
        21 => plain(T::Rg8Sint),
        // The packed ones are the same bytes on a little endian machine.
        37 | 51 => plain(T::Rgba8Unorm),
        38 | 52 => plain(T::Rgba8Snorm),
        41 | 55 => plain(T::Rgba8Uint),
        42 | 56 => plain(T::Rgba8Sint),
        43 | 57 => plain(T::Rgba8UnormSrgb),
        44 => plain(T::Bgra8Unorm),
        50 => plain(T::Bgra8UnormSrgb),
        64 => plain(T::Rgb10a2Unorm),
        68 => plain(T::Rgb10a2Uint),
        74 => plain(T::R16Uint),
        75 => plain(T::R16Sint),
        76 => plain(T::R16Float),
        81 => plain(T::Rg16Uint),
        82 => plain(T::Rg16Sint),
        83 => plain(T::Rg16Float),
        95 => plain(T::Rgba16Uint),
        96 => plain(T::Rgba16Sint),
        97 => plain(T::Rgba16Float),
        98 => plain(T::R32Uint),
        99 => plain(T::R32Sint),
        100 => plain(T::R32Float),
        101 => plain(T::Rg32Uint),
        102 => plain(T::Rg32Sint),
        103 => plain(T::Rg32Float),
        107 => plain(T::Rgba32Uint),
        108 => plain(T::Rgba32Sint),
        109 => plain(T::Rgba32Float),
        122 => plain(T::Rg11b10Ufloat),
        123 => plain(T::Rgb9e5Ufloat),
        124 => plain(T::Depth16Unorm),
        126 => plain(T::Depth32Float),
        127 => plain(T::Stencil8),
        // One of the two is always there, as Vulkan asks.
        129 if !features.contains(Features::DEPTH32FLOAT_STENCIL8) => plain(T::Depth24PlusStencil8),
        130 if features.contains(Features::DEPTH32FLOAT_STENCIL8) => plain(T::Depth32FloatStencil8),
        131..=146 if features.contains(Features::TEXTURE_COMPRESSION_BC) => {
            let texture = match vk {
                131 | 133 => T::Bc1RgbaUnorm,
                132 | 134 => T::Bc1RgbaUnormSrgb,
                135 => T::Bc2RgbaUnorm,
                136 => T::Bc2RgbaUnormSrgb,
                137 => T::Bc3RgbaUnorm,
                138 => T::Bc3RgbaUnormSrgb,
                139 => T::Bc4RUnorm,
                140 => T::Bc4RSnorm,
                141 => T::Bc5RgUnorm,
                142 => T::Bc5RgSnorm,
                143 => T::Bc6hRgbUfloat,
                144 => T::Bc6hRgbFloat,
                145 => T::Bc7RgbaUnorm,
                _ => T::Bc7RgbaUnormSrgb,
            };
            Format {
                opaque: vk <= 132,
                ..plain(texture)
            }
        }
        147 => unpacked(T::Etc2Rgb8Unorm, etc, T::Rgba8Unorm, Packed::Etc2Rgb),
        148 => unpacked(
            T::Etc2Rgb8UnormSrgb,
            etc,
            T::Rgba8UnormSrgb,
            Packed::Etc2Rgb,
        ),
        149 => unpacked(T::Etc2Rgb8A1Unorm, etc, T::Rgba8Unorm, Packed::Etc2RgbA1),
        150 => unpacked(
            T::Etc2Rgb8A1UnormSrgb,
            etc,
            T::Rgba8UnormSrgb,
            Packed::Etc2RgbA1,
        ),
        151 => unpacked(T::Etc2Rgba8Unorm, etc, T::Rgba8Unorm, Packed::Etc2Rgba),
        152 => unpacked(
            T::Etc2Rgba8UnormSrgb,
            etc,
            T::Rgba8UnormSrgb,
            Packed::Etc2Rgba,
        ),
        153..=156 => {
            let signed = vk.is_multiple_of(2);
            let channels = if vk < 155 { 1 } else { 2 };
            let (native, texture) = match vk {
                153 => (T::EacR11Unorm, T::R16Float),
                154 => (T::EacR11Snorm, T::R16Float),
                155 => (T::EacRg11Unorm, T::Rg16Float),
                _ => (T::EacRg11Snorm, T::Rg16Float),
            };
            unpacked(native, etc, texture, Packed::Eac { channels, signed })
        }
        157..=184 => {
            let (width, height, block) = ASTC[(vk - 157) as usize / 2];
            let srgb = vk.is_multiple_of(2);
            let (channel, texture) = if srgb {
                (AstcChannel::UnormSrgb, T::Rgba8UnormSrgb)
            } else {
                (AstcChannel::Unorm, T::Rgba8Unorm)
            };
            unpacked(
                T::Astc { block, channel },
                Features::TEXTURE_COMPRESSION_ASTC,
                texture,
                Packed::Astc(width, height),
            )
        }
        1000156002 => Format {
            chroma: &[T::R8Unorm, T::R8Unorm],
            ..plain(T::R8Unorm)
        },
        1000156003 => Format {
            chroma: &[T::Rg8Unorm],
            ..plain(T::R8Unorm)
        },
        _ => return None,
    };
    Some(found)
}

impl Format {
    /// A block's size in texels as the guest lays it out, and its bytes.
    pub fn block(&self) -> (u32, u32, u32) {
        match self.packed {
            Some(Packed::Etc2Rgb | Packed::Etc2RgbA1) => (4, 4, 8),
            Some(Packed::Etc2Rgba) => (4, 4, 16),
            Some(Packed::Astc(width, height)) => (width, height, 16),
            Some(Packed::Eac { channels, .. }) => (4, 4, 8 * channels),
            None => {
                let (width, height) = self.texture.block_dimensions();
                let aspect = self
                    .texture
                    .has_depth_aspect()
                    .then_some(wgpu::TextureAspect::DepthOnly);
                let bytes = self.texture.block_copy_size(aspect).unwrap_or(4);
                (width, height, bytes)
            }
        }
    }

    pub fn is_depth(&self) -> bool {
        self.texture.is_depth_stencil_format()
    }

    /// Whether a sampler may filter it.
    pub fn filters(&self, features: Features) -> bool {
        matches!(
            self.texture.sample_type(None, Some(features)),
            Some(wgpu::TextureSampleType::Float { filterable: true })
        )
    }

    /// What Vulkan's optimal tiling can do with it.
    pub fn optimal(&self, features: Features) -> u32 {
        if !self.chroma.is_empty() {
            return SAMPLED
                | LINEAR
                | TRANSFER_DST
                | TRANSFER_SRC
                | MIDPOINT_CHROMA
                | COSITED_CHROMA;
        }
        if self.packed.is_some() {
            // The blocks are gone once it is unpacked, so it can be copied to and not from.
            return SAMPLED | LINEAR | TRANSFER_DST | BLIT_SRC;
        }
        let known = self.texture.guaranteed_format_features(features);
        let usages = known.allowed_usages;
        let mut out = 0;
        if usages.contains(wgpu::TextureUsages::TEXTURE_BINDING) {
            out |= SAMPLED;
            if !self.is_depth() {
                out |= BLIT_SRC;
            }
            if self.filters(features) {
                out |= LINEAR;
            }
        }
        if usages.contains(wgpu::TextureUsages::STORAGE_BINDING) && storage(self.texture).is_some()
        {
            out |= STORAGE;
        }
        if usages.contains(wgpu::TextureUsages::RENDER_ATTACHMENT) {
            if self.is_depth() {
                out |= DEPTH;
            } else {
                out |= COLOR | BLIT_DST;
                if known
                    .flags
                    .contains(wgpu::TextureFormatFeatureFlags::BLENDABLE)
                {
                    out |= BLEND;
                }
            }
        }
        // How the depth of 24 bits lies in memory is the GPU's own secret.
        if !matches!(self.texture, T::Depth24Plus | T::Depth24PlusStencil8) {
            out |= TRANSFER_SRC | TRANSFER_DST;
        }
        out
    }

    /// How many samples a pixel of it may have, as Vulkan's bits.
    pub fn samples(&self, features: Features) -> u32 {
        let flags = self.texture.guaranteed_format_features(features).flags;
        let four = flags.contains(wgpu::TextureFormatFeatureFlags::MULTISAMPLE_X4);
        if self.packed.is_none() && self.chroma.is_empty() && four {
            1 | 4
        } else {
            1
        }
    }
}

/// The same bits as sRGB or not: the one other format a view of it may have.
pub fn twin(format: T) -> Option<T> {
    let other = if format.is_srgb() {
        format.remove_srgb_suffix()
    } else {
        format.add_srgb_suffix()
    };
    (other != format).then_some(other)
}

pub fn storage(format: T) -> Option<crate::shader::StorageFormat> {
    use crate::shader::StorageFormat as S;
    Some(match format {
        T::Rgba32Float => S::Rgba32Float,
        T::Rgba16Float => S::Rgba16Float,
        T::R32Float => S::R32Float,
        T::Rgba8Unorm => S::Rgba8Unorm,
        T::Rgba8Snorm => S::Rgba8Snorm,
        T::Rg32Float => S::Rg32Float,
        T::Rgba32Sint => S::Rgba32Sint,
        T::Rgba16Sint => S::Rgba16Sint,
        T::Rgba8Sint => S::Rgba8Sint,
        T::R32Sint => S::R32Sint,
        T::Rg32Sint => S::Rg32Sint,
        T::Rgba32Uint => S::Rgba32Uint,
        T::Rgba16Uint => S::Rgba16Uint,
        T::Rgba8Uint => S::Rgba8Uint,
        T::R32Uint => S::R32Uint,
        T::Rg32Uint => S::Rg32Uint,
        _ => return None,
    })
}

pub fn from_storage(format: crate::shader::StorageFormat) -> T {
    use crate::shader::StorageFormat as S;
    match format {
        S::Rgba32Float => T::Rgba32Float,
        S::Rgba16Float => T::Rgba16Float,
        S::R32Float => T::R32Float,
        S::Rgba8Unorm => T::Rgba8Unorm,
        S::Rgba8Snorm => T::Rgba8Snorm,
        S::Rg32Float => T::Rg32Float,
        S::Rgba32Sint => T::Rgba32Sint,
        S::Rgba16Sint => T::Rgba16Sint,
        S::Rgba8Sint => T::Rgba8Sint,
        S::R32Sint => T::R32Sint,
        S::Rg32Sint => T::Rg32Sint,
        S::Rgba32Uint => T::Rgba32Uint,
        S::Rgba16Uint => T::Rgba16Uint,
        S::Rgba8Uint => T::Rgba8Uint,
        S::R32Uint => T::R32Uint,
        S::Rg32Uint => T::Rg32Uint,
    }
}

/// A vertex attribute's format.
pub fn vertex(vk: u32) -> Option<V> {
    Some(match vk {
        9 => V::Unorm8,
        10 => V::Snorm8,
        13 => V::Uint8,
        14 => V::Sint8,
        16 => V::Unorm8x2,
        17 => V::Snorm8x2,
        20 => V::Uint8x2,
        21 => V::Sint8x2,
        37 | 51 => V::Unorm8x4,
        38 | 52 => V::Snorm8x4,
        41 | 55 => V::Uint8x4,
        42 | 56 => V::Sint8x4,
        44 => V::Unorm8x4Bgra,
        64 => V::Unorm10_10_10_2,
        70 => V::Unorm16,
        71 => V::Snorm16,
        74 => V::Uint16,
        75 => V::Sint16,
        76 => V::Float16,
        77 => V::Unorm16x2,
        78 => V::Snorm16x2,
        81 => V::Uint16x2,
        82 => V::Sint16x2,
        83 => V::Float16x2,
        91 => V::Unorm16x4,
        92 => V::Snorm16x4,
        95 => V::Uint16x4,
        96 => V::Sint16x4,
        97 => V::Float16x4,
        98 => V::Uint32,
        99 => V::Sint32,
        100 => V::Float32,
        101 => V::Uint32x2,
        102 => V::Sint32x2,
        103 => V::Float32x2,
        104 => V::Uint32x3,
        105 => V::Sint32x3,
        106 => V::Float32x3,
        107 => V::Uint32x4,
        108 => V::Sint32x4,
        109 => V::Float32x4,
        _ => return None,
    })
}

/// The Vulkan format that a ColorBuffer made with GL's name `gl` has.
pub fn color_buffer(gl: u32) -> u32 {
    match gl {
        // RGB and RGB565 are kept with four channels: WebGPU has neither, and nothing in the
        // guest sees how the host keeps them.
        0x80e1 => 44,
        0x881a => 97,
        0x6af9 => 64,
        0x8229 | 0x1903 => 9,
        _ => 37,
    }
}
