//! The guest's video, decoded with VideoToolbox on the Mac's media engine.
//!
//! VideoToolbox takes a format description made from the stream's parameter sets and each
//! picture's NAL units with a 4-byte length in front of each, which the guest's Annex B
//! stream is rewritten into ([`crate::video_nal`]).
//!
//! A format is offered to the guest only when the Mac decodes it in hardware
//! (`VTIsHardwareDecodeSupported`), and each session asks for the hardware decoder: one that
//! would decode on the processor is left to the guest's own software decoder, which costs the
//! same and keeps the Mac's processor free. Pictures come out as bi-planar 4:2:0 video range
//! (`420v`), which is NV12, in presentation order (VideoToolbox's temporal processing, by the
//! time the guest gave each packet).
//!
//! VP9 and AV1 are not offered: VideoToolbox decodes them only through a supplemental
//! decoder with its own configuration records, so the guest's software decoders keep them.

use std::ffi::c_void;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Instant;

use dsx_base::security::{
    kCFTypeDictionaryKeyCallBacks, kCFTypeDictionaryValueCallBacks, CFDictionaryCreate,
};

use crate::camera::{pack_nv12_into, stride, Plane};
use crate::video::{
    place_picture, Codec, CodecSupport, DecoderReport, Packet, Picture, VideoDecoder, VideoDecoders,
};
use crate::video_nal::{length_prefixed, nal_units, ParameterSets};
use crate::video_slots::{PictureSlots, StreamSlots};

type OSStatus = i32;
type CFTypeRef = *const c_void;

#[repr(C)]
#[derive(Clone, Copy)]
struct CMTime {
    value: i64,
    timescale: i32,
    flags: u32,
    epoch: i64,
}

/// `kCMTimeFlags_Valid`.
const TIME_VALID: u32 = 1;

#[repr(C)]
struct SampleTiming {
    duration: CMTime,
    presentation: CMTime,
    decode: CMTime,
}

type OutputCallback = extern "C" fn(
    refcon: *mut c_void,
    frame: *mut c_void,
    status: OSStatus,
    flags: u32,
    image: *const c_void,
    presentation: CMTime,
    duration: CMTime,
);

#[repr(C)]
struct OutputCallbackRecord {
    callback: OutputCallback,
    refcon: *mut c_void,
}

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    static kCFBooleanTrue: CFTypeRef;
    fn CFNumberCreate(allocator: CFTypeRef, kind: isize, value: *const c_void) -> CFTypeRef;
    fn CFRelease(object: CFTypeRef);
}

#[link(name = "CoreMedia", kind = "framework")]
extern "C" {
    fn CMVideoFormatDescriptionCreateFromH264ParameterSets(
        allocator: CFTypeRef,
        count: usize,
        pointers: *const *const u8,
        sizes: *const usize,
        nal_length_size: i32,
        out: *mut CFTypeRef,
    ) -> OSStatus;
    fn CMVideoFormatDescriptionCreateFromHEVCParameterSets(
        allocator: CFTypeRef,
        count: usize,
        pointers: *const *const u8,
        sizes: *const usize,
        nal_length_size: i32,
        extensions: CFTypeRef,
        out: *mut CFTypeRef,
    ) -> OSStatus;
    fn CMBlockBufferCreateWithMemoryBlock(
        allocator: CFTypeRef,
        memory: *mut c_void,
        length: usize,
        block_allocator: CFTypeRef,
        source: *const c_void,
        offset: usize,
        data_length: usize,
        flags: u32,
        out: *mut CFTypeRef,
    ) -> OSStatus;
    fn CMBlockBufferReplaceDataBytes(
        source: *const c_void,
        destination: CFTypeRef,
        offset: usize,
        length: usize,
    ) -> OSStatus;
    fn CMSampleBufferCreateReady(
        allocator: CFTypeRef,
        data: CFTypeRef,
        format: CFTypeRef,
        samples: isize,
        timing_count: isize,
        timing: *const SampleTiming,
        size_count: isize,
        sizes: *const usize,
        out: *mut CFTypeRef,
    ) -> OSStatus;
}

#[link(name = "CoreVideo", kind = "framework")]
extern "C" {
    static kCVPixelBufferPixelFormatTypeKey: CFTypeRef;
    fn CVPixelBufferLockBaseAddress(buffer: *const c_void, flags: u64) -> i32;
    fn CVPixelBufferUnlockBaseAddress(buffer: *const c_void, flags: u64) -> i32;
    fn CVPixelBufferGetWidth(buffer: *const c_void) -> usize;
    fn CVPixelBufferGetHeight(buffer: *const c_void) -> usize;
    fn CVPixelBufferGetPlaneCount(buffer: *const c_void) -> usize;
    fn CVPixelBufferGetBaseAddressOfPlane(buffer: *const c_void, plane: usize) -> *const u8;
    fn CVPixelBufferGetBytesPerRowOfPlane(buffer: *const c_void, plane: usize) -> usize;
    fn CVPixelBufferGetHeightOfPlane(buffer: *const c_void, plane: usize) -> usize;
}

#[link(name = "VideoToolbox", kind = "framework")]
extern "C" {
    static kVTVideoDecoderSpecification_RequireHardwareAcceleratedVideoDecoder: CFTypeRef;
    fn VTIsHardwareDecodeSupported(codec: u32) -> u8;
    fn VTDecompressionSessionCreate(
        allocator: CFTypeRef,
        format: CFTypeRef,
        decoder_specification: CFTypeRef,
        image_attributes: CFTypeRef,
        output: *const OutputCallbackRecord,
        out: *mut CFTypeRef,
    ) -> OSStatus;
    fn VTDecompressionSessionDecodeFrame(
        session: CFTypeRef,
        sample: CFTypeRef,
        flags: u32,
        frame: *mut c_void,
        info: *mut u32,
    ) -> OSStatus;
    fn VTDecompressionSessionFinishDelayedFrames(session: CFTypeRef) -> OSStatus;
    fn VTDecompressionSessionWaitForAsynchronousFrames(session: CFTypeRef) -> OSStatus;
    fn VTDecompressionSessionCanAcceptFormatDescription(
        session: CFTypeRef,
        format: CFTypeRef,
    ) -> u8;
    fn VTDecompressionSessionInvalidate(session: CFTypeRef);
}

/// `kCMVideoCodecType_H264` and `kCMVideoCodecType_HEVC`.
const AVC1: u32 = u32::from_be_bytes(*b"avc1");
const HVC1: u32 = u32::from_be_bytes(*b"hvc1");
/// `kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange`: NV12.
const NV12_420V: i32 = i32::from_be_bytes(*b"420v");
/// `kCFNumberSInt32Type`.
const SINT32: isize = 3;
/// `kVTDecodeFrame_EnableTemporalProcessing`: pictures out in presentation order.
const TEMPORAL: u32 = 1 << 3;
/// `kCMBlockBufferAssureMemoryNowFlag`.
const ASSURE_MEMORY: u32 = 1;
const LOCK_READ_ONLY: u64 = 1;

/// The largest picture each format is offered for.
const MAX_SIDE: u32 = 4096;
const MAX_SIDE_HEVC: u32 = 8192;

/// What the output callback hands back.
#[derive(Default)]
struct Output {
    pictures: Vec<Picture>,
    error: Option<String>,
    /// Where the stream's pictures go, when it shares memory with the guest.
    slots: Option<Arc<StreamSlots>>,
    report: DecoderReport,
}

impl Output {
    /// Drops what waits to be taken, and gives back the slots it is in.
    fn clear(&mut self) {
        self.error = None;
        for picture in self.pictures.drain(..) {
            if let (Some(slot), Some(slots)) = (picture.slot, &self.slots) {
                slots.give_back(slot.number);
            }
        }
    }
}

/// The picture in the session's `image`, copied to where the guest reads it.
unsafe fn copy_picture(
    slots: Option<&StreamSlots>,
    id: u64,
    image: *const c_void,
) -> Option<Picture> {
    if image.is_null() || CVPixelBufferGetPlaneCount(image) != 2 {
        return None;
    }
    if CVPixelBufferLockBaseAddress(image, LOCK_READ_ONLY) != 0 {
        return None;
    }
    let width = CVPixelBufferGetWidth(image) as u32;
    let height = CVPixelBufferGetHeight(image) as u32;
    let plane = |index: usize| -> Option<Plane<'static>> {
        let base = CVPixelBufferGetBaseAddressOfPlane(image, index);
        if base.is_null() {
            return None;
        }
        let bytes_per_row = CVPixelBufferGetBytesPerRowOfPlane(image, index);
        let rows = CVPixelBufferGetHeightOfPlane(image, index);
        Some(Plane {
            bytes: std::slice::from_raw_parts(base, bytes_per_row * rows),
            bytes_per_row,
        })
    };
    let picture = match (plane(0), plane(1)) {
        (Some(luma), Some(chroma)) => {
            place_picture(slots, id, (width, height), stride(width), |out| {
                pack_nv12_into(out, width, height, luma, chroma)
            })
        }
        _ => None,
    };
    CVPixelBufferUnlockBaseAddress(image, LOCK_READ_ONLY);
    picture
}

extern "C" fn did_decode(
    refcon: *mut c_void,
    frame: *mut c_void,
    status: OSStatus,
    _flags: u32,
    image: *const c_void,
    _presentation: CMTime,
    _duration: CMTime,
) {
    // A panic must not unwind into VideoToolbox.
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        // SAFETY: the refcon is the decoder's boxed output, which outlives its session.
        let output = unsafe { &*(refcon as *const Mutex<Output>) };
        let Ok(mut output) = output.lock() else {
            return;
        };
        if status != 0 {
            output.error = Some(format!(
                "the Mac's decoder could not decode a picture (status {status})"
            ));
            return;
        }
        // No picture with a good status: a frame the decoder dropped.
        if image.is_null() {
            return;
        }
        let started = Instant::now();
        let picture = unsafe { copy_picture(output.slots.as_deref(), frame as u64, image) };
        output.report.readback += started.elapsed();
        output.report.readbacks += 1;
        if let Some(picture) = &picture {
            output.report.surface = Some(format!(
                "a pixel buffer of VideoToolbox; picture {}x{}",
                picture.width, picture.height
            ));
        }
        output.pictures.extend(picture);
    }));
}

/// The attributes a session is made with: NV12 out, and only the hardware decoder.
unsafe fn session_dictionaries() -> (CFTypeRef, CFTypeRef) {
    let keys = [kVTVideoDecoderSpecification_RequireHardwareAcceleratedVideoDecoder];
    let values = [kCFBooleanTrue];
    let specification = CFDictionaryCreate(
        std::ptr::null(),
        keys.as_ptr(),
        values.as_ptr(),
        1,
        &kCFTypeDictionaryKeyCallBacks,
        &kCFTypeDictionaryValueCallBacks,
    );
    let format = CFNumberCreate(
        std::ptr::null(),
        SINT32,
        &NV12_420V as *const i32 as *const c_void,
    );
    let keys = [kCVPixelBufferPixelFormatTypeKey];
    let values = [format];
    let attributes = CFDictionaryCreate(
        std::ptr::null(),
        keys.as_ptr(),
        values.as_ptr(),
        1,
        &kCFTypeDictionaryKeyCallBacks,
        &kCFTypeDictionaryValueCallBacks,
    );
    if !format.is_null() {
        CFRelease(format);
    }
    (specification, attributes)
}

unsafe fn release(object: CFTypeRef) {
    if !object.is_null() {
        CFRelease(object);
    }
}

/// One VideoToolbox session, made when the stream's parameter sets are known.
struct ToolboxDecoder {
    codec: Codec,
    sets: ParameterSets,
    format: CFTypeRef,
    session: CFTypeRef,
    /// Boxed so its address, the callback's refcon, stays put.
    output: Box<Mutex<Output>>,
}

// The session and the format description are used from the connection's thread only;
// VideoToolbox's own threads reach only `output`, through its lock.
unsafe impl Send for ToolboxDecoder {}

impl ToolboxDecoder {
    fn output(&self) -> MutexGuard<'_, Output> {
        self.output.lock().unwrap_or_else(|held| held.into_inner())
    }

    fn take_output(&self) -> Result<Vec<Picture>, String> {
        let mut output = self.output.lock().map_err(|_| "the decoder failed")?;
        let pictures = std::mem::take(&mut output.pictures);
        match output.error.take() {
            Some(why) if pictures.is_empty() => Err(why),
            _ => Ok(pictures),
        }
    }

    unsafe fn make_format(&self) -> Result<CFTypeRef, String> {
        let sets = self
            .sets
            .for_format(self.codec)
            .ok_or("the stream's parameter sets have not come yet")?;
        let pointers: Vec<*const u8> = sets.iter().map(|s| s.as_ptr()).collect();
        let sizes: Vec<usize> = sets.iter().map(|s| s.len()).collect();
        let mut format: CFTypeRef = std::ptr::null();
        let status = match self.codec {
            Codec::H264 => CMVideoFormatDescriptionCreateFromH264ParameterSets(
                std::ptr::null(),
                sets.len(),
                pointers.as_ptr(),
                sizes.as_ptr(),
                4,
                &mut format,
            ),
            _ => CMVideoFormatDescriptionCreateFromHEVCParameterSets(
                std::ptr::null(),
                sets.len(),
                pointers.as_ptr(),
                sizes.as_ptr(),
                4,
                std::ptr::null(),
                &mut format,
            ),
        };
        if status != 0 || format.is_null() {
            return Err(format!(
                "the stream's parameter sets are not ones the Mac can decode (status {status})"
            ));
        }
        Ok(format)
    }

    /// Ends the session, handing back the pictures it still held.
    unsafe fn end_session(&mut self) {
        if !self.session.is_null() {
            VTDecompressionSessionFinishDelayedFrames(self.session);
            VTDecompressionSessionWaitForAsynchronousFrames(self.session);
            VTDecompressionSessionInvalidate(self.session);
            CFRelease(self.session);
            self.session = std::ptr::null();
        }
    }

    /// Makes the format description from new parameter sets, and a session for it when
    /// the one running cannot take it.
    unsafe fn reconfigure(&mut self) -> Result<(), String> {
        let format = self.make_format()?;
        if !self.session.is_null()
            && VTDecompressionSessionCanAcceptFormatDescription(self.session, format) == 0
        {
            self.end_session();
        }
        release(self.format);
        self.format = format;
        if self.session.is_null() {
            let (specification, attributes) = session_dictionaries();
            let record = OutputCallbackRecord {
                callback: did_decode,
                refcon: &*self.output as *const Mutex<Output> as *mut c_void,
            };
            let mut session: CFTypeRef = std::ptr::null();
            let status = VTDecompressionSessionCreate(
                std::ptr::null(),
                self.format,
                specification,
                attributes,
                &record,
                &mut session,
            );
            release(specification);
            release(attributes);
            if status != 0 || session.is_null() {
                return Err(format!(
                    "the Mac's hardware decoder could not start for {} (status {status})",
                    self.codec.name()
                ));
            }
            self.session = session;
        }
        Ok(())
    }

    unsafe fn decode_sample(&mut self, packet: &Packet, data: &[u8]) -> Result<(), String> {
        let mut block: CFTypeRef = std::ptr::null();
        let status = CMBlockBufferCreateWithMemoryBlock(
            std::ptr::null(),
            std::ptr::null_mut(),
            data.len(),
            std::ptr::null(),
            std::ptr::null(),
            0,
            data.len(),
            ASSURE_MEMORY,
            &mut block,
        );
        if status != 0 || block.is_null() {
            return Err(format!("no memory for a packet (status {status})"));
        }
        let status = CMBlockBufferReplaceDataBytes(data.as_ptr().cast(), block, 0, data.len());
        if status != 0 {
            release(block);
            return Err(format!("a packet could not be copied (status {status})"));
        }
        let invalid = CMTime {
            value: 0,
            timescale: 0,
            flags: 0,
            epoch: 0,
        };
        let timing = SampleTiming {
            duration: invalid,
            presentation: CMTime {
                value: packet.timestamp_us,
                timescale: 1_000_000,
                flags: TIME_VALID,
                epoch: 0,
            },
            decode: invalid,
        };
        let size = data.len();
        let mut sample: CFTypeRef = std::ptr::null();
        let status = CMSampleBufferCreateReady(
            std::ptr::null(),
            block,
            self.format,
            1,
            1,
            &timing,
            1,
            &size,
            &mut sample,
        );
        release(block);
        if status != 0 || sample.is_null() {
            return Err(format!("a packet could not be wrapped (status {status})"));
        }
        let mut info = 0u32;
        let status = VTDecompressionSessionDecodeFrame(
            self.session,
            sample,
            TEMPORAL,
            packet.id as usize as *mut c_void,
            &mut info,
        );
        release(sample);
        if status != 0 {
            return Err(format!(
                "the Mac's decoder refused a packet (status {status})"
            ));
        }
        Ok(())
    }
}

impl VideoDecoder for ToolboxDecoder {
    fn decode(&mut self, packet: Packet) -> Result<Vec<Picture>, String> {
        let units = nal_units(&packet.data);
        if self.sets.take(self.codec, &units) || (self.format.is_null() && !packet.codec_config) {
            // A configuration that is not whole yet waits for the rest.
            match unsafe { self.reconfigure() } {
                Ok(()) => {}
                Err(_) if packet.codec_config => return self.take_output(),
                Err(why) => return Err(why),
            }
        }
        let data = length_prefixed(self.codec, &units);
        if data.is_empty() {
            return self.take_output();
        }
        if self.session.is_null() {
            return Err("the stream's parameter sets have not come yet".into());
        }
        unsafe { self.decode_sample(&packet, &data)? };
        self.take_output()
    }

    fn drain(&mut self) -> Result<Vec<Picture>, String> {
        if !self.session.is_null() {
            unsafe {
                VTDecompressionSessionFinishDelayedFrames(self.session);
                VTDecompressionSessionWaitForAsynchronousFrames(self.session);
            }
        }
        self.take_output()
    }

    fn flush(&mut self) {
        if !self.session.is_null() {
            // SAFETY: the session this holds.
            unsafe {
                VTDecompressionSessionFinishDelayedFrames(self.session);
                VTDecompressionSessionWaitForAsynchronousFrames(self.session);
            }
        }
        self.output().clear();
    }

    fn take_report(&mut self) -> DecoderReport {
        std::mem::take(&mut self.output().report)
    }

    fn use_slots(&mut self, slots: Arc<StreamSlots>) {
        self.output().slots = Some(slots);
    }

    fn release(&mut self) -> Option<String> {
        if self.session.is_null() {
            return None;
        }
        // SAFETY: the session and the format this holds, each let go once.
        unsafe {
            self.end_session();
            release(self.format);
        }
        self.format = std::ptr::null();
        // The stream goes on with another decoder, which has the same slots.
        self.output().clear();
        Some("its VideoToolbox session with its pixel buffers".into())
    }
}

impl Drop for ToolboxDecoder {
    fn drop(&mut self) {
        // SAFETY: what `release` left, let go once.
        unsafe {
            self.end_session();
            release(self.format);
        }
        self.output().clear();
    }
}

/// The Mac's hardware video decoders, for the guest named `guest` (its name in the errors).
#[derive(Debug)]
pub struct VideoToolboxDecoders {
    guest: &'static str,
}

impl VideoToolboxDecoders {
    pub fn new(guest: &'static str) -> VideoToolboxDecoders {
        VideoToolboxDecoders { guest }
    }
}

impl VideoDecoders for VideoToolboxDecoders {
    fn capabilities(&self) -> Vec<CodecSupport> {
        let mut out = Vec::new();
        for (codec, kind, side) in [
            (Codec::H264, AVC1, MAX_SIDE),
            (Codec::Hevc, HVC1, MAX_SIDE_HEVC),
        ] {
            if unsafe { VTIsHardwareDecodeSupported(kind) } != 0 {
                out.push(CodecSupport {
                    codec,
                    max_width: side,
                    max_height: side,
                });
            }
        }
        out
    }

    /// The decoders share nothing: each decoder has a session of its own, and lets it go itself.
    fn all_closed(&self) {}

    /// As [`Self::all_closed`].
    fn decoder_closed(&self) {}

    /// The memory for pictures is that of the stream's own connection, which is asked first; no
    /// other is shared with the guest here.
    fn picture_slots(&self) -> Result<Arc<PictureSlots>, String> {
        Err("this host shares memory for pictures only through the stream's connection".into())
    }

    fn open(
        &self,
        codec: Codec,
        _width: u32,
        _height: u32,
    ) -> Result<Box<dyn VideoDecoder>, String> {
        if !matches!(codec, Codec::H264 | Codec::Hevc) {
            return Err(format!(
                "the Mac does not decode {} for {}",
                codec.name(),
                self.guest
            ));
        }
        Ok(Box::new(ToolboxDecoder {
            codec,
            sets: ParameterSets::default(),
            format: std::ptr::null(),
            session: std::ptr::null(),
            output: Box::default(),
        }))
    }
}
