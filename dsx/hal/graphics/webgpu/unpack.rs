//! Takes the compressed formats of phones apart, for a GPU that has none of them.

use crate::formats::Packed;

/// Where the blocks of a picture lie in a buffer.
#[derive(Debug, Clone, Copy)]
pub struct Blocks {
    /// The bytes from one row of blocks to the next.
    pub row: usize,
    /// The bytes from one layer to the next.
    pub layer: usize,
    pub width: u32,
    pub height: u32,
    pub layers: u32,
}

/// The bytes of a texel once it is unpacked.
pub fn texel(packed: Packed) -> usize {
    match packed {
        Packed::Eac { channels, .. } => 2 * channels as usize,
        _ => 4,
    }
}

/// The texels of a picture, row by row without gaps. Blocks past the end of `bytes` are zero.
pub fn unpack(packed: Packed, bytes: &[u8], from: Blocks) -> Vec<u8> {
    let (across, down, size) = match packed {
        Packed::Etc2Rgb | Packed::Etc2RgbA1 => (4, 4, 8),
        Packed::Etc2Rgba => (4, 4, 16),
        Packed::Eac { channels, .. } => (4, 4, 8 * channels as usize),
        Packed::Astc(width, height) => (width, height, 16),
    };
    let texel = texel(packed);
    let row = from.width as usize * texel;
    let mut out = vec![0; row * from.height as usize * from.layers as usize];
    let mut block = [0u32; 144];
    for layer in 0..from.layers as usize {
        for top in 0..from.height.div_ceil(down) {
            for left in 0..from.width.div_ceil(across) {
                let at = layer * from.layer + top as usize * from.row + left as usize * size;
                let Some(bytes) = bytes.get(at..at + size) else {
                    continue;
                };
                one(packed, bytes, &mut block);
                for y in 0..down.min(from.height - top * down) {
                    for x in 0..across.min(from.width - left * across) {
                        let value = block[(y * across + x) as usize].to_le_bytes();
                        let line = layer * from.height as usize + (top * down + y) as usize;
                        let to = line * row + (left * across + x) as usize * texel;
                        out[to..to + texel].copy_from_slice(&value[..texel]);
                    }
                }
            }
        }
    }
    out
}

/// A block's texels: RGBA, or one or two halves.
fn one(packed: Packed, bytes: &[u8], out: &mut [u32; 144]) {
    match packed {
        Packed::Eac { channels, signed } => {
            out[..16].fill(0);
            for channel in 0..channels as usize {
                let bytes: [u8; 8] = bytes[channel * 8..channel * 8 + 8]
                    .try_into()
                    .expect("8 bytes");
                for (texel, value) in out.iter_mut().zip(eac(bytes, signed)) {
                    *texel |= (half(value) as u32) << (16 * channel);
                }
            }
            return;
        }
        Packed::Etc2Rgb => texture2ddecoder::decode_etc2_rgb_block(bytes, out),
        Packed::Etc2RgbA1 => texture2ddecoder::decode_etc2_rgba1_block(bytes, out),
        Packed::Etc2Rgba => texture2ddecoder::decode_etc2_rgba8_block(bytes, out),
        Packed::Astc(width, height) => {
            texture2ddecoder::decode_astc_block(bytes, width as usize, height as usize, out)
        }
    }
    for texel in out {
        // The decoder puts blue in the lowest byte.
        let [blue, green, red, alpha] = texel.to_le_bytes();
        *texel = u32::from_le_bytes([red, green, blue, alpha]);
    }
}

const EAC: [[i32; 8]; 16] = [
    [-3, -6, -9, -15, 2, 5, 8, 14],
    [-3, -7, -10, -13, 2, 6, 9, 12],
    [-2, -5, -8, -13, 1, 4, 7, 12],
    [-2, -4, -6, -13, 1, 3, 5, 12],
    [-3, -6, -8, -12, 2, 5, 7, 11],
    [-3, -7, -9, -11, 2, 6, 8, 10],
    [-4, -7, -8, -11, 3, 6, 7, 10],
    [-3, -5, -8, -11, 2, 4, 7, 10],
    [-2, -6, -8, -10, 1, 5, 7, 9],
    [-2, -5, -8, -10, 1, 4, 7, 9],
    [-2, -4, -8, -10, 1, 3, 7, 9],
    [-2, -5, -7, -10, 1, 4, 6, 9],
    [-3, -4, -7, -10, 2, 3, 6, 9],
    [-1, -2, -3, -10, 0, 1, 2, 9],
    [-4, -6, -8, -9, 3, 5, 7, 8],
    [-3, -5, -7, -9, 2, 4, 6, 8],
];

/// A channel of 11 bits, row by row.
fn eac(bytes: [u8; 8], signed: bool) -> [f32; 16] {
    let bits = u64::from_be_bytes(bytes);
    let multiplier = ((bits >> 52) & 0xf) as i32;
    let table = &EAC[((bits >> 48) & 0xf) as usize];
    let base = if signed {
        ((bits >> 56) as u8 as i8 as i32).max(-127) * 8
    } else {
        (bits >> 56) as i32 * 8 + 4
    };
    std::array::from_fn(|at| {
        // The texels go down the columns.
        let (x, y) = (at % 4, at / 4);
        let index = (bits >> (45 - 3 * (x * 4 + y))) & 7;
        let change = table[index as usize];
        let value = base
            + if multiplier == 0 {
                change
            } else {
                change * multiplier * 8
            };
        if signed {
            value.clamp(-1023, 1023) as f32 / 1023.0
        } else {
            value.clamp(0, 2047) as f32 / 2047.0
        }
    })
}

/// A number from -1 to 1 as a half, which holds all 11 bits.
fn half(value: f32) -> u16 {
    let bits = value.abs().to_bits();
    let sign = if value < 0.0 { 0x8000 } else { 0 };
    let exponent = (bits >> 23) as i32 - 127 + 15;
    if exponent <= 0 {
        // Too small for a leading one: so many parts of 2^24.
        return sign | (value.abs() * 16_777_216.0).round() as u16;
    }
    let mantissa = bits & 0x7f_ffff;
    // Rounded to the nearest; a carry into the exponent is the right number too.
    sign | (((exponent as u32) << 10 | mantissa >> 13) + (mantissa >> 12 & 1)) as u16
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fr50_halves_hold_what_eleven_bits_say() {
        assert_eq!(half(0.0), 0);
        assert_eq!(half(1.0), 0x3c00);
        assert_eq!(half(-1.0), 0xbc00);
        assert_eq!(half(0.5), 0x3800);
    }

    #[test]
    fn fr50_an_even_eac_block_is_its_base() {
        // Base 255, multiplier 0, every index 4 of table 13, whose change is 0.
        let mut bits = 255u64 << 56 | 13 << 48;
        for at in 0..16 {
            bits |= 4 << (45 - 3 * at);
        }
        let got = eac(bits.to_be_bytes(), false);
        assert!(got.iter().all(|v| (*v - 2044.0 / 2047.0).abs() < 1e-6));
    }

    #[test]
    fn fr50_a_picture_smaller_than_its_blocks_keeps_only_its_texels() {
        let from = Blocks {
            row: 16,
            layer: 16,
            width: 5,
            height: 3,
            layers: 1,
        };
        let out = unpack(Packed::Etc2Rgb, &[0; 16], from);
        assert_eq!(out.len(), 5 * 3 * 4);
        assert!(out.chunks_exact(4).all(|texel| texel[3] == 255));
    }
}
