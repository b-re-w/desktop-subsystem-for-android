//! Frames that are in memory this process can read, such as what an app drew with the CPU into
//! memory its guest shares with the host.
//!
//! The renderer's frames are textures, or whole images it read back. A frame here is made of
//! layers instead, each a picture in memory with rows as far apart as its maker has them, and it
//! says which part of each changed. A layer that is the frame as it is goes from its memory
//! straight into the window's texture, the changed part alone ([`MemoryFrame::direct`]).
//! Anything else (several layers, a scale, a turn) is drawn by the GPU from a texture of each
//! layer.
//!
//! The memory may change while it is read, as its maker is another program: a frame read then
//! shows a mix of both pictures, and nothing here depends on what the pixels are. That the
//! memory stays readable is the caller's to keep.

use crate::compositor::frame_damage::DamageRect;

/// The order of a pixel's bytes in memory.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum PixelOrder {
    /// Red, green, blue, alpha: the renderer's frames.
    #[default]
    Rgba,
    /// Blue, green, red, alpha.
    Bgra,
    /// Two bytes: five bits of red at the top, six of green, five of blue.
    Rgb565,
}

impl PixelOrder {
    /// How many bytes a pixel is.
    pub fn bytes(self) -> usize {
        match self {
            PixelOrder::Rgba | PixelOrder::Bgra => 4,
            PixelOrder::Rgb565 => 2,
        }
    }
}

/// How a picture is turned before it is shown: the flips first, then the quarter turn
/// clockwise.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Turn {
    pub flip_x: bool,
    pub flip_y: bool,
    pub quarter: bool,
}

/// One picture of a frame, in memory.
#[derive(Debug, Clone, Copy)]
pub struct MemoryLayer {
    /// Tells it apart from the frame's others, and is the same from frame to frame.
    pub key: u64,
    /// Its first pixel, and how many bytes may be read from there.
    pub pixels: *const u8,
    pub len: usize,
    /// From one row to the next, in bytes.
    pub stride: usize,
    /// In pixels.
    pub size: (u32, u32),
    pub order: PixelOrder,
    /// The part of it shown, in its pixels: left, top, right, bottom.
    pub crop: [f32; 4],
    /// Where that part goes in the frame: left, top, right, bottom.
    pub place: DamageRect,
    pub turn: Turn,
    /// Its fourth channel means nothing, and nothing below it shows through.
    pub opaque: bool,
    /// Where it differs from what it was in the frame before, in its pixels; `None` for
    /// anywhere.
    pub changed: Option<DamageRect>,
}

/// A frame of layers, back to front.
#[derive(Debug, Clone, Copy)]
pub struct MemoryFrame<'a> {
    /// In pixels.
    pub size: (u32, u32),
    /// What shows where no layer is, as 0xAARRGGBB with the colours multiplied by the alpha.
    pub background: u32,
    pub layers: &'a [MemoryLayer],
    /// Where the frame differs from the one before it; `None` for anywhere.
    pub changed: Option<DamageRect>,
}

/// Part of a layer's memory that goes into a texture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Upload {
    /// Where the first row begins, in bytes from the layer's first pixel.
    pub from: usize,
    /// Where it goes in the texture.
    pub to: DamageRect,
}

fn width(rect: &DamageRect) -> i32 {
    rect[2] - rect[0]
}

fn height(rect: &DamageRect) -> i32 {
    rect[3] - rect[1]
}

fn is_empty(rect: &DamageRect) -> bool {
    rect[2] <= rect[0] || rect[3] <= rect[1]
}

fn intersect(one: &DamageRect, other: &DamageRect) -> DamageRect {
    [
        one[0].max(other[0]),
        one[1].max(other[1]),
        one[2].min(other[2]),
        one[3].min(other[3]),
    ]
}

fn whole((width, height): (u32, u32)) -> DamageRect {
    [
        0,
        0,
        i32::try_from(width).unwrap_or(i32::MAX),
        i32::try_from(height).unwrap_or(i32::MAX),
    ]
}

impl MemoryLayer {
    /// Whether every pixel of it is inside the memory it names. One that is not is never read.
    pub fn fits(&self) -> bool {
        let (width, height) = (self.size.0 as usize, self.size.1 as usize);
        if width == 0 || height == 0 || self.pixels.is_null() {
            return false;
        }
        let Some(row) = width.checked_mul(self.order.bytes()) else {
            return false;
        };
        self.stride >= row
            && u32::try_from(self.stride).is_ok()
            && (self.stride.checked_mul(height - 1))
                .and_then(|before| before.checked_add(row))
                .is_some_and(|end| end <= self.len)
    }

    /// The bytes of its pixel `x`, `y` from its first.
    fn at(&self, x: i32, y: i32) -> usize {
        y as usize * self.stride + x as usize * self.order.bytes()
    }

    /// The whole pixels its crop begins at, when it is shown pixel for pixel and unturned.
    fn unscaled(&self) -> Option<(i32, i32)> {
        let [left, top, right, bottom] = self.crop;
        let same = left.fract() == 0.0
            && top.fract() == 0.0
            && left >= 0.0
            && top >= 0.0
            && right <= self.size.0 as f32
            && bottom <= self.size.1 as f32
            && right - left == width(&self.place) as f32
            && bottom - top == height(&self.place) as f32
            && self.turn == Turn::default();
        same.then_some((left as i32, top as i32))
    }

    /// The part of its own pixels that a texture of it lacks: `stale` cut to it.
    pub fn upload(&self, stale: Option<DamageRect>) -> Option<Upload> {
        if !self.fits() {
            return None;
        }
        let all = whole(self.size);
        let to = stale.map_or(all, |stale| intersect(&stale, &all));
        (!is_empty(&to)).then(|| Upload {
            from: self.at(to[0], to[1]),
            to,
        })
    }

    /// The rows of `upload` as blue, green, red and alpha bytes, for the order no texture that
    /// can be drawn from has.
    ///
    /// # Safety
    ///
    /// The layer's memory is readable, and `upload` is one of this layer's.
    pub unsafe fn converted(&self, upload: &Upload) -> Vec<u8> {
        let (columns, rows) = (width(&upload.to) as usize, height(&upload.to) as usize);
        let mut out = Vec::with_capacity(columns * rows * 4);
        for row in 0..rows {
            let start = self.pixels.add(upload.from + row * self.stride);
            for column in 0..columns {
                let pixel = u16::from_le(start.add(column * 2).cast::<u16>().read_unaligned());
                out.extend_from_slice(&from_565(pixel));
            }
        }
        out
    }

    /// What takes a point of this layer's pixels to its place in the frame: the two rows of
    /// `x' = a*x + c*y + e`, `y' = b*x + d*y + f`, as `[a, b, c, d, e, f]`.
    pub fn matrix(&self) -> [f32; 6] {
        let [left, top, right, bottom] = self.crop;
        let (across, down) = (right - left, bottom - top);
        if across <= 0.0 || down <= 0.0 {
            return [0.0; 6];
        }
        // To the unit square, flipped there.
        let (mut a, mut e) = (1.0 / across, -left / across);
        let (mut d, mut f) = (1.0 / down, -top / down);
        if self.turn.flip_x {
            (a, e) = (-a, 1.0 - e);
        }
        if self.turn.flip_y {
            (d, f) = (-d, 1.0 - f);
        }
        let place = self.place.map(|side| side as f32);
        let (wide, high) = (place[2] - place[0], place[3] - place[1]);
        if self.turn.quarter {
            // A quarter turn clockwise: (u, v) goes to (1 - v, u).
            [
                0.0,
                a * high,
                -d * wide,
                0.0,
                (1.0 - f) * wide + place[0],
                e * high + place[1],
            ]
        } else {
            [
                a * wide,
                0.0,
                0.0,
                d * high,
                e * wide + place[0],
                f * high + place[1],
            ]
        }
    }
}

/// A pixel of [`PixelOrder::Rgb565`] as blue, green, red and alpha.
fn from_565(pixel: u16) -> [u8; 4] {
    let (red, green, blue) = (pixel >> 11, (pixel >> 5) & 0x3f, pixel & 0x1f);
    [
        (blue << 3 | blue >> 2) as u8,
        (green << 2 | green >> 4) as u8,
        (red << 3 | red >> 2) as u8,
        255,
    ]
}

impl MemoryFrame<'_> {
    /// Whether all it names may be read, so that it can be shown at all.
    pub fn fits(&self) -> bool {
        self.size.0 != 0 && self.size.1 != 0 && self.layers.iter().all(MemoryLayer::fits)
    }

    /// The one layer that is the frame as it is, in the order of the window's texture, with
    /// nothing scaled, turned or blended. Its memory is what the texture is written from.
    pub fn direct(&self) -> Option<&MemoryLayer> {
        match self.layers {
            [only] if only.order == PixelOrder::Bgra && only.unscaled().is_some() => {
                let covers = intersect(&only.place, &whole(self.size)) == whole(self.size);
                // Around a layer that is smaller the background shows, which a layer that lets
                // it through would have to be blended with.
                (covers || only.opaque || self.background == 0).then_some(only)
            }
            _ => None,
        }
    }

    /// What of `layer`, which [`direct`](Self::direct) gave, goes into a texture that lacks
    /// `stale` of the frame (`None`: all of it).
    pub fn direct_upload(&self, layer: &MemoryLayer, stale: Option<DamageRect>) -> Option<Upload> {
        let begin = layer.unscaled()?;
        if !layer.fits() {
            return None;
        }
        let mut to = intersect(&layer.place, &whole(self.size));
        if let Some(stale) = stale {
            to = intersect(&to, &stale);
        }
        (!is_empty(&to)).then(|| Upload {
            from: layer.at(
                begin.0 + to[0] - layer.place[0],
                begin.1 + to[1] - layer.place[1],
            ),
            to,
        })
    }

    /// Whether `stale` is all of the frame.
    pub fn is_whole(&self, stale: Option<DamageRect>) -> bool {
        let all = whole(self.size);
        stale.is_none_or(|stale| intersect(&stale, &all) == all)
    }

    /// Whether some of the frame is under no layer, so that a texture written whole is given the
    /// background first.
    pub fn has_background(&self) -> bool {
        let all = whole(self.size);
        !self
            .layers
            .iter()
            .any(|layer| intersect(&layer.place, &all) == all)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn layer(pixels: &[u8], size: (u32, u32), stride: usize) -> MemoryLayer {
        MemoryLayer {
            key: 1,
            pixels: pixels.as_ptr(),
            len: pixels.len(),
            stride,
            size,
            order: PixelOrder::Bgra,
            crop: [0.0, 0.0, size.0 as f32, size.1 as f32],
            place: whole(size),
            turn: Turn::default(),
            opaque: true,
            changed: None,
        }
    }

    fn frame(size: (u32, u32), layers: &[MemoryLayer]) -> MemoryFrame<'_> {
        MemoryFrame {
            size,
            background: 0,
            layers,
            changed: None,
        }
    }

    fn put(matrix: [f32; 6], x: f32, y: f32) -> (f32, f32) {
        let [a, b, c, d, e, f] = matrix;
        (a * x + c * y + e, b * x + d * y + f)
    }

    #[test]
    fn l_fr4_a_picture_that_ends_before_its_last_pixel_is_never_read() {
        let pixels = [0u8; 2 * 40 + 32];
        let good = layer(&pixels, (8, 3), 40);
        assert!(good.fits(), "the last row needs no padding after it");
        let mut wrong = good;
        wrong.size.1 = 4;
        assert!(!wrong.fits());
        wrong = good;
        wrong.stride = 31;
        assert!(!wrong.fits(), "rows that overlap");
        wrong = good;
        wrong.stride = usize::MAX;
        assert!(!wrong.fits());
        wrong = good;
        wrong.size = (0, 3);
        assert!(!wrong.fits());
        assert_eq!(wrong.upload(None), None);
        assert!(!frame((8, 3), &[good, wrong]).fits());
    }

    #[test]
    fn l_fr4_a_picture_that_is_the_frame_goes_into_the_texture_as_it_is() {
        let pixels = [0u8; 40 * 30];
        let only = [layer(&pixels, (8, 30), 40)];
        let whole_frame = frame((8, 30), &only);
        let direct = whole_frame.direct().expect("nothing to draw");
        assert_eq!(
            whole_frame.direct_upload(direct, None),
            Some(Upload {
                from: 0,
                to: [0, 0, 8, 30]
            })
        );
        // The changed part alone, from where it is in memory.
        assert_eq!(
            whole_frame.direct_upload(direct, Some([2, 5, 100, 7])),
            Some(Upload {
                from: 5 * 40 + 2 * 4,
                to: [2, 5, 8, 7]
            })
        );
        assert_eq!(whole_frame.direct_upload(direct, Some([0; 4])), None);
    }

    #[test]
    fn l_fr4_the_shadow_around_a_window_is_left_out_without_drawing() {
        let pixels = [0u8; 40 * 30];
        let mut only = layer(&pixels, (10, 30), 40);
        only.crop = [1.0, 2.0, 9.0, 28.0];
        only.place = [0, 4, 8, 30];
        let layers = [only];
        let below_a_band = frame((8, 30), &layers);
        assert!(below_a_band.has_background());
        assert!(below_a_band.is_whole(None) && below_a_band.is_whole(Some([0, 0, 8, 30])));
        assert!(!below_a_band.is_whole(Some([0, 4, 8, 30])));
        let direct = below_a_band.direct().expect("a whole number of pixels");
        assert_eq!(
            below_a_band.direct_upload(direct, None),
            Some(Upload {
                from: 2 * 40 + 4,
                to: [0, 4, 8, 30]
            })
        );
    }

    #[test]
    fn l_fr4_what_is_scaled_turned_or_in_another_order_is_drawn() {
        let pixels = [0u8; 40 * 30];
        let good = layer(&pixels, (8, 30), 40);
        let draws = |change: &dyn Fn(&mut MemoryLayer)| {
            let mut one = good;
            change(&mut one);
            frame((8, 30), &[one]).direct().is_none()
        };
        assert!(!draws(&|_| {}));
        assert!(draws(&|one| one.crop[2] = 4.0));
        assert!(draws(&|one| one.crop = [0.5, 0.0, 8.5, 30.0]));
        assert!(draws(&|one| one.turn.flip_y = true));
        assert!(draws(&|one| one.order = PixelOrder::Rgba));
        assert!(frame((8, 30), &[good, good]).direct().is_none());
    }

    #[test]
    fn l_fr4_a_turned_picture_lands_on_its_place() {
        let pixels = [0u8; 8 * 4 * 4];
        let mut one = layer(&pixels, (8, 4), 32);
        one.place = [10, 20, 14, 28];
        one.turn.quarter = true;
        // Clockwise: the top left goes to the top right, the bottom left to the top left.
        assert_eq!(put(one.matrix(), 0.0, 0.0), (14.0, 20.0));
        assert_eq!(put(one.matrix(), 0.0, 4.0), (10.0, 20.0));
        assert_eq!(put(one.matrix(), 8.0, 4.0), (10.0, 28.0));
        one.turn = Turn {
            flip_x: true,
            ..Turn::default()
        };
        assert_eq!(put(one.matrix(), 0.0, 0.0), (14.0, 20.0));
        assert_eq!(put(one.matrix(), 8.0, 4.0), (10.0, 28.0));
        one.turn = Turn::default();
        one.crop = [2.0, 1.0, 6.0, 3.0];
        assert_eq!(put(one.matrix(), 2.0, 1.0), (10.0, 20.0));
        assert_eq!(put(one.matrix(), 6.0, 3.0), (14.0, 28.0));
    }

    #[test]
    fn l_fr4_a_picture_of_two_bytes_a_pixel_becomes_one_a_texture_has() {
        let pixels: Vec<u8> = [0xf800u16, 0x07e0, 0x001f, 0xffff]
            .into_iter()
            .flat_map(u16::to_le_bytes)
            .collect();
        let mut one = layer(&pixels, (2, 2), 4);
        one.order = PixelOrder::Rgb565;
        let all = one.upload(None).expect("four pixels");
        // SAFETY: the pixels above.
        let made = unsafe { one.converted(&all) };
        assert_eq!(
            made,
            [0, 0, 255, 255, 0, 255, 0, 255, 255, 0, 0, 255, 255, 255, 255, 255]
        );
    }
}
