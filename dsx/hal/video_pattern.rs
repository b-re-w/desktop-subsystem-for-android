//! A host decoder whose every picture is known, for a kernel's program made to be tested on a
//! computer that has no hardware decoder, as CI's have none (the feature `pattern-video`).
//! Never in a build that ships.

use std::sync::Arc;

use crate::video::{
    Codec, CodecSupport, DecoderReport, Packet, Picture, VideoDecoder, VideoDecoders,
};
use crate::video_layout::{self, SurfaceFormat};
use crate::video_slots::{PictureSlots, StreamSlots};

/// The bars of every picture, left to right, as Y, Cb, Cr: grey, red, yellow,
/// blue. The media probe that a test runs in
/// the guest encodes the same ones, and looks for them in what it decodes.
pub const BARS: [[u8; 3]; 4] = [
    [180, 128, 128],
    [81, 90, 240],
    [210, 16, 146],
    [41, 240, 110],
];

/// A decoder that stands in for the GPU's. Whatever a packet holds, its picture is the bars at the
/// size the guest opened the stream with, put in a surface padded the way GPU decoders pad
/// theirs (the coded size rounded up to 16, the surface taller still, its padding zero and
/// its chroma plane after the surface's rows) and copied out with the rules every host's
/// decoder uses. So the check covers the whole path a host decoder's picture takes: the plane
/// offset and visible size on the host, the video port, and the guest's buffer, crop and
/// surface.
pub struct PatternDecoders;

struct PatternDecoder {
    surface: Vec<u8>,
    pitch: usize,
    chroma_row: usize,
    width: u32,
    height: u32,
}

/// The bars at `width` by `height` in a padded NV12 surface: its pitch and the row its chroma
/// plane starts at.
fn pattern_surface(width: u32, height: u32) -> (Vec<u8>, usize, usize) {
    let (w, h) = (width as usize, height as usize);
    let coded = (w.div_ceil(16) * 16, h.div_ceil(16) * 16);
    let pitch = coded.0.div_ceil(64) * 64 + 64;
    // A driver's surface for the largest picture it expects: taller than the coded size.
    let rows = coded.1.div_ceil(64) * 64 + 64;
    let chroma_row = video_layout::chroma_start_row(Some(rows), coded.1, h);
    let mut surface = vec![0u8; pitch * (rows + rows.div_ceil(2))];
    let bar = |x: usize| (x * 4 / w).min(3);
    for y in 0..h {
        for x in 0..w {
            surface[y * pitch + x] = BARS[bar(x)][0];
        }
    }
    for y in 0..h.div_ceil(2) {
        for x in 0..w.div_ceil(2) {
            let at = (chroma_row + y) * pitch + 2 * x;
            surface[at] = BARS[bar(2 * x)][1];
            surface[at + 1] = BARS[bar(2 * x)][2];
        }
    }
    (surface, pitch, chroma_row)
}

impl VideoDecoders for PatternDecoders {
    fn capabilities(&self) -> Vec<CodecSupport> {
        [Codec::H264, Codec::Vp9]
            .into_iter()
            .map(|codec| CodecSupport {
                codec,
                max_width: 4096,
                max_height: 2304,
            })
            .collect()
    }

    fn open(&self, _: Codec, width: u32, height: u32) -> Result<Box<dyn VideoDecoder>, String> {
        if width == 0 || height == 0 {
            return Err(format!("the guest opened a stream of {width}x{height}"));
        }
        let (surface, pitch, chroma_row) = pattern_surface(width, height);
        Ok(Box::new(PatternDecoder {
            surface,
            pitch,
            chroma_row,
            width,
            height,
        }))
    }

    fn all_closed(&self) {}

    fn decoder_closed(&self) {}

    fn picture_slots(&self) -> Result<Arc<PictureSlots>, String> {
        Err("the pattern shares no memory with the guest".into())
    }
}

impl VideoDecoder for PatternDecoder {
    fn decode(&mut self, packet: Packet) -> Result<Vec<Picture>, String> {
        if packet.codec_config {
            return Ok(Vec::new());
        }
        video_layout::picture_from_surface(
            packet.id,
            &self.surface,
            SurfaceFormat::Nv12,
            self.pitch,
            self.chroma_row,
            self.width,
            self.height,
        )
        .map(|picture| vec![picture])
        .ok_or_else(|| "the pattern does not fit its surface".into())
    }

    fn drain(&mut self) -> Result<Vec<Picture>, String> {
        Ok(Vec::new())
    }

    fn flush(&mut self) {}

    fn take_report(&mut self) -> DecoderReport {
        DecoderReport::default()
    }

    fn use_slots(&mut self, _: Arc<StreamSlots>) {}

    fn release(&mut self) -> Option<String> {
        None
    }
}

#[test]
fn fr26_the_pattern_decoders_pictures_are_the_bars_out_of_a_padded_surface() {
    for (width, height) in [(426u32, 240u32), (360, 640), (425, 239)] {
        let mut decoder = PatternDecoders.open(Codec::H264, width, height).unwrap();
        let pictures = decoder
            .decode(Packet {
                id: 7,
                data: vec![0, 0, 0, 1, 0x65].into(),
                codec_config: false,
                timestamp_us: 0,
            })
            .unwrap();
        assert_eq!(pictures.len(), 1);
        let picture = &pictures[0];
        assert_eq!(
            (picture.id, picture.width, picture.height),
            (7, width, height)
        );
        let stride = picture.stride as usize;
        let (w, h) = (width as usize, height as usize);
        // The right edge and the bottom row hold the last bar, chroma included: nothing of
        // the zero padding comes along.
        assert_eq!(picture.nv12[(h - 1) * stride + w - 1], BARS[3][0]);
        let chroma = &picture.nv12[stride * h..];
        let last = (h.div_ceil(2) - 1) * stride + 2 * (w.div_ceil(2) - 1);
        assert_eq!(&chroma[last..last + 2], &BARS[3][1..]);
        assert!(chroma.chunks(2).all(|pair| pair != [0, 0]), "chroma lost");
    }
    let mut decoder = PatternDecoders.open(Codec::Vp9, 426, 240).unwrap();
    let config = Packet {
        id: 1,
        data: vec![1].into(),
        codec_config: true,
        timestamp_us: 0,
    };
    assert!(decoder.decode(config).unwrap().is_empty());
}
