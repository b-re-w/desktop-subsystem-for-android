//! The guest's video decoded on a Linux host's hardware, through Video4Linux2's
//! memory-to-memory decoders: the Linux host's [`VideoDecoders`].
//!
//! A hardware decoder that the kernel drives itself (the stateful decoder interface of
//! Video4Linux2, `Documentation/userspace-api/media/v4l/dev-decoder.rst`) is a `/dev/video*`
//! node that takes compressed packets on its OUTPUT queue and gives pictures on its CAPTURE
//! queue: Qualcomm's Venus and Iris, MediaTek's, Samsung's MFC, Amlogic's, the Raspberry Pi's,
//! and others in single-board and Arm computers. Each stream opens the node itself, so the
//! device is in use only while the guest decodes, and each picture comes back as NV12, in the
//! decoder's own buffers, which are mapped here and copied once into the picture.
//!
//! The decoder tells what it found in the stream (its size, how many pictures it holds) with a
//! source change event, and the end of a drain with the last buffer's flag; this waits for
//! them with `poll` on the node, which wakes only when the driver has something.
//!
//! A computer whose GPU decodes through VA-API or Vulkan Video only (Intel's, AMD's and
//! NVIDIA's on a PC) has no such node, and the guest's apps decode those formats in software:
//! [`V4l2Decoders::capabilities`] lists none, and the log says what the host offers instead.
//! Stateless decoders (the Request API's, `V4L2_CAP_IO_MC` drivers such as Hantro and Rockchip's
//! rkvdec) need the stream's headers parsed by the program, and are not used.

use std::ffi::c_void;
use std::fs::{File, OpenOptions};
use std::io;
use std::mem::size_of;
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use crate::camera::host::v4l2::{
    fourcc, xioctl, zeroed_value, Buffer, Capability, FmtDesc, Format, FrmSizeEnum, RequestBuffers,
    CAP_DEVICE_CAPS, FRMSIZE_TYPE_DISCRETE, MEMORY_MMAP, PIX_NV12, VIDIOC_DQBUF, VIDIOC_ENUM_FMT,
    VIDIOC_ENUM_FRAMESIZES, VIDIOC_QBUF, VIDIOC_QUERYBUF, VIDIOC_QUERYCAP, VIDIOC_REQBUFS,
    VIDIOC_STREAMOFF, VIDIOC_STREAMON, VIDIOC_S_FMT,
};
use crate::video::{
    place_picture, Codec, CodecSupport, DecoderReport, Packet, Picture, VideoDecoder, VideoDecoders,
};
use crate::video_slots::{PictureSlots, StreamSlots};

/// Where the decoders write what the user should know.
pub type Log = Arc<dyn Fn(&str) + Send + Sync>;

const BUF_TYPE_VIDEO_CAPTURE: u32 = 1;
const BUF_TYPE_VIDEO_OUTPUT: u32 = 2;
const BUF_TYPE_VIDEO_CAPTURE_MPLANE: u32 = 9;
const BUF_TYPE_VIDEO_OUTPUT_MPLANE: u32 = 10;
const CAP_VIDEO_M2M_MPLANE: u32 = 0x0000_4000;
const CAP_VIDEO_M2M: u32 = 0x0000_8000;
const CAP_STREAMING: u32 = 0x0400_0000;
/// `V4L2_FMT_FLAG_COMPRESSED`.
const FMT_FLAG_COMPRESSED: u32 = 0x0001;
/// The node needs the stream's headers parsed for it (`V4L2_FMT_FLAG_*` of a stateless one
/// shows in its formats: H264_SLICE, HEVC_SLICE, VP9_FRAME, AV1_FRAME).
const STATELESS: [u32; 4] = [
    fourcc(b"S264"),
    fourcc(b"S265"),
    fourcc(b"VP9F"),
    fourcc(b"AV1F"),
];
/// `V4L2_PIX_FMT_NV12M`: NV12 with its two planes in buffers of their own.
const PIX_NV12M: u32 = fourcc(b"NM12");
const BUF_FLAG_ERROR: u32 = 0x0000_0040;
const BUF_FLAG_LAST: u32 = 0x0010_0000;
const EVENT_EOS: u32 = 2;
const EVENT_SOURCE_CHANGE: u32 = 5;
const DEC_CMD_START: u32 = 0;
const DEC_CMD_STOP: u32 = 1;
const SEL_TGT_COMPOSE: u32 = 0x0100;
/// `V4L2_CID_MIN_BUFFERS_FOR_CAPTURE`.
const CID_MIN_BUFFERS_FOR_CAPTURE: u32 = 0x0098_0927;
/// Packets the decoder may hold at once.
const OUTPUT_BUFFERS: u32 = 4;
/// Room for one packet when the stream's size is not known yet: an access unit of a 1080p
/// stream fits.
const PACKET_ROOM: u32 = 2 << 20;
/// Pictures the decoder may hold beyond the ones it needs as references, so one is always
/// free for it while the guest is given another.
const SPARE_PICTURES: u32 = 2;

const IOC_WRITE: u32 = 1;
const IOC_READ: u32 = 2;

const fn ioc(dir: u32, nr: u32, size: usize) -> libc::c_ulong {
    ((dir << 30) | ((size as u32) << 16) | ((b'V' as u32) << 8) | nr) as libc::c_ulong
}

/// `struct v4l2_plane`.
#[repr(C)]
#[derive(Clone, Copy)]
struct Plane {
    bytesused: u32,
    length: u32,
    /// `mem_offset`, `userptr` or `fd`, as wide as the widest.
    m: u64,
    data_offset: u32,
    reserved: [u32; 11],
}

/// `struct v4l2_event_subscription`.
#[repr(C)]
struct EventSubscription {
    kind: u32,
    id: u32,
    flags: u32,
    reserved: [u32; 5],
}

/// `struct v4l2_event`.
#[repr(C)]
struct Event {
    kind: u32,
    data: [u64; 8],
    pending: u32,
    sequence: u32,
    timestamp: libc::timespec,
    id: u32,
    reserved: [u32; 8],
}

/// `struct v4l2_decoder_cmd`.
#[repr(C)]
struct DecoderCmd {
    cmd: u32,
    flags: u32,
    raw: [u32; 16],
}

/// `struct v4l2_selection`.
#[repr(C)]
struct Selection {
    kind: u32,
    target: u32,
    flags: u32,
    left: i32,
    top: i32,
    width: u32,
    height: u32,
    reserved: [u32; 9],
}

/// `struct v4l2_control`.
#[repr(C)]
struct Control {
    id: u32,
    value: i32,
}

const VIDIOC_G_FMT: libc::c_ulong = ioc(IOC_READ | IOC_WRITE, 4, size_of::<Format>());
const VIDIOC_G_CTRL: libc::c_ulong = ioc(IOC_READ | IOC_WRITE, 27, size_of::<Control>());
const VIDIOC_DQEVENT: libc::c_ulong = ioc(IOC_READ, 89, size_of::<Event>());
const VIDIOC_SUBSCRIBE_EVENT: libc::c_ulong = ioc(IOC_WRITE, 90, size_of::<EventSubscription>());
const VIDIOC_G_SELECTION: libc::c_ulong = ioc(IOC_READ | IOC_WRITE, 94, size_of::<Selection>());
const VIDIOC_DECODER_CMD: libc::c_ulong = ioc(IOC_READ | IOC_WRITE, 96, size_of::<DecoderCmd>());

/// The coded format of `codec` on a Video4Linux2 decoder.
fn coded(codec: Codec) -> u32 {
    match codec {
        Codec::H264 => fourcc(b"H264"),
        Codec::Hevc => fourcc(b"HEVC"),
        Codec::Vp9 => fourcc(b"VP90"),
        Codec::Av1 => fourcc(b"AV01"),
    }
}

/// The codec a coded format is, if it is one the guest asks for.
fn codec_of(format: u32) -> Option<Codec> {
    [Codec::H264, Codec::Hevc, Codec::Vp9, Codec::Av1]
        .into_iter()
        .find(|codec| coded(*codec) == format)
}

/// A field of `struct v4l2_pix_format_mplane` (packed), at its byte offset in the format.
fn word(format: &Format, at: usize) -> u32 {
    // SAFETY: every member of the union is plain bytes.
    let raw = unsafe { &format.fmt.raw };
    u32::from_ne_bytes(raw[at..at + 4].try_into().expect("four bytes"))
}

fn set_word(format: &mut Format, at: usize, value: u32) {
    // SAFETY: every member of the union is plain bytes.
    let raw = unsafe { &mut format.fmt.raw };
    raw[at..at + 4].copy_from_slice(&value.to_ne_bytes());
}

/// Where each field of a format lies, by whether the queue is multi-planar.
struct Layout {
    mplane: bool,
}

impl Layout {
    const WIDTH: usize = 0;
    const HEIGHT: usize = 4;
    const PIXELFORMAT: usize = 8;

    fn bytesperline(&self, plane: usize) -> usize {
        if self.mplane {
            20 + plane * 20 + 4
        } else {
            16
        }
    }

    fn sizeimage(&self, plane: usize) -> usize {
        if self.mplane {
            20 + plane * 20
        } else {
            20
        }
    }

    fn planes(&self, format: &Format) -> usize {
        if self.mplane {
            // SAFETY: every member of the union is plain bytes.
            usize::from(unsafe { format.fmt.raw[180] }).clamp(1, 8)
        } else {
            1
        }
    }
}

/// What a node is, as the decoder interface asks: its queues' types.
#[derive(Clone, Copy)]
struct Kinds {
    output: u32,
    capture: u32,
    mplane: bool,
}

/// An open decoder node.
struct Node {
    file: File,
    kinds: Kinds,
}

impl Node {
    fn open(path: &Path) -> io::Result<Node> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(libc::O_NONBLOCK | libc::O_CLOEXEC)
            .open(path)?;
        let mut cap: Capability = zeroed_value();
        // SAFETY: VIDIOC_QUERYCAP takes a v4l2_capability.
        unsafe { xioctl(file.as_raw_fd(), VIDIOC_QUERYCAP, &mut cap) }?;
        let caps = if cap.capabilities & CAP_DEVICE_CAPS != 0 {
            cap.device_caps
        } else {
            cap.capabilities
        };
        let kinds = if caps & CAP_STREAMING == 0 {
            None
        } else if caps & CAP_VIDEO_M2M_MPLANE != 0 {
            Some(Kinds {
                output: BUF_TYPE_VIDEO_OUTPUT_MPLANE,
                capture: BUF_TYPE_VIDEO_CAPTURE_MPLANE,
                mplane: true,
            })
        } else if caps & CAP_VIDEO_M2M != 0 {
            Some(Kinds {
                output: BUF_TYPE_VIDEO_OUTPUT,
                capture: BUF_TYPE_VIDEO_CAPTURE,
                mplane: false,
            })
        } else {
            None
        };
        let kinds =
            kinds.ok_or_else(|| io::Error::other("the node is not a memory-to-memory device"))?;
        Ok(Node { file, kinds })
    }

    fn fd(&self) -> libc::c_int {
        self.file.as_raw_fd()
    }

    /// The formats one of the node's queues takes, with their flags.
    fn formats(&self, kind: u32) -> Vec<(u32, u32)> {
        let mut out = Vec::new();
        for index in 0..64 {
            let mut desc: FmtDesc = zeroed_value();
            desc.index = index;
            desc.kind = kind;
            // SAFETY: VIDIOC_ENUM_FMT takes a v4l2_fmtdesc.
            if unsafe { xioctl(self.fd(), VIDIOC_ENUM_FMT, &mut desc) }.is_err() {
                break;
            }
            out.push((desc.pixelformat, desc.flags));
        }
        out
    }

    /// The largest picture the node decodes `format` at.
    fn largest(&self, format: u32) -> (u32, u32) {
        let mut size: FrmSizeEnum = zeroed_value();
        size.pixel_format = format;
        // SAFETY: VIDIOC_ENUM_FRAMESIZES takes a v4l2_frmsizeenum.
        if unsafe { xioctl(self.fd(), VIDIOC_ENUM_FRAMESIZES, &mut size) }.is_err() {
            // A driver that does not say decodes what its format allows; 4K is what the
            // decoders here are made for.
            return (3840, 2160);
        }
        if size.kind == FRMSIZE_TYPE_DISCRETE {
            (size.size[0], size.size[1])
        } else {
            (size.size[1], size.size[4])
        }
    }

    /// What a stateful decoder on this node decodes, with NV12 pictures.
    fn decodes(&self) -> Vec<CodecSupport> {
        let pictures = self.formats(self.kinds.capture);
        if !pictures
            .iter()
            .any(|(format, _)| *format == PIX_NV12 || *format == PIX_NV12M)
        {
            return Vec::new();
        }
        let packets = self.formats(self.kinds.output);
        if packets.iter().any(|(format, _)| STATELESS.contains(format)) {
            return Vec::new();
        }
        packets
            .into_iter()
            .filter(|(_, flags)| flags & FMT_FLAG_COMPRESSED != 0)
            .filter_map(|(format, _)| {
                let codec = codec_of(format)?;
                let (max_width, max_height) = self.largest(format);
                Some(CodecSupport {
                    codec,
                    max_width,
                    max_height,
                })
            })
            .collect()
    }
}

/// The `/dev/video*` nodes, in their numbers' order.
fn video_nodes() -> Vec<PathBuf> {
    let mut nodes: Vec<(u32, PathBuf)> = std::fs::read_dir("/dev")
        .map(|dir| {
            dir.flatten()
                .filter_map(|entry| {
                    let name = entry.file_name();
                    let number = name.to_str()?.strip_prefix("video")?.parse().ok()?;
                    Some((number, entry.path()))
                })
                .collect()
        })
        .unwrap_or_default();
    nodes.sort();
    nodes.into_iter().map(|(_, path)| path).collect()
}

/// The host's hardware video decoders, through Video4Linux2.
pub struct V4l2Decoders {
    log: Log,
}

impl V4l2Decoders {
    pub fn new(log: Log) -> V4l2Decoders {
        V4l2Decoders { log }
    }

    /// Each decoder node and what it decodes.
    fn nodes(&self) -> Vec<(PathBuf, Vec<CodecSupport>)> {
        video_nodes()
            .into_iter()
            .filter_map(|path| {
                let decodes = Node::open(&path).ok()?.decodes();
                (!decodes.is_empty()).then_some((path, decodes))
            })
            .collect()
    }
}

impl VideoDecoders for V4l2Decoders {
    fn capabilities(&self) -> Vec<CodecSupport> {
        let mut found: Vec<CodecSupport> = Vec::new();
        for (_, decodes) in self.nodes() {
            for support in decodes {
                match found.iter_mut().find(|known| known.codec == support.codec) {
                    Some(known) => {
                        known.max_width = known.max_width.max(support.max_width);
                        known.max_height = known.max_height.max(support.max_height);
                    }
                    None => found.push(support),
                }
            }
        }
        if found.is_empty() {
            (self.log)(
                "video: this computer has no Video4Linux2 memory-to-memory decoder, so the \
                 guest's apps decode video in software; its GPU's decoders are reached through \
                 VA-API or Vulkan Video, which no program of the guest uses",
            );
        }
        found
    }

    /// The decoders share nothing: each decoder has a descriptor and buffers of its own, and lets them go itself.
    fn all_closed(&self) {}

    /// As [`Self::all_closed`].
    fn decoder_closed(&self) {}

    /// The memory for pictures is that of the stream's own connection, which is asked first; no
    /// other is shared with the guest here.
    fn picture_slots(&self) -> Result<Arc<PictureSlots>, String> {
        Err("this host shares memory for pictures only through the stream's connection".into())
    }

    fn open(&self, codec: Codec, width: u32, height: u32) -> Result<Box<dyn VideoDecoder>, String> {
        let mut why = format!("this computer has no hardware decoder for {}", codec.name());
        for (path, decodes) in self.nodes() {
            if !decodes.iter().any(|support| support.codec == codec) {
                continue;
            }
            match Decoder::open(&path, codec, width, height) {
                Ok(decoder) => return Ok(Box::new(decoder)),
                Err(error) => why = format!("{}: {error}", path.display()),
            }
        }
        Err(why)
    }
}

/// One buffer of a queue, mapped into this process: its planes.
struct Mapped {
    planes: Vec<(*mut c_void, usize)>,
}

impl Drop for Mapped {
    fn drop(&mut self) {
        for &(address, length) in &self.planes {
            // SAFETY: a mapping made by mmap with this length, unmapped once.
            unsafe { libc::munmap(address, length) };
        }
    }
}

/// One queue of the decoder and its buffers.
struct Queue {
    kind: u32,
    layout: Layout,
    buffers: Vec<Mapped>,
    format: Format,
}

impl Queue {
    fn new(kind: u32, mplane: bool) -> Queue {
        Queue {
            kind,
            layout: Layout { mplane },
            buffers: Vec::new(),
            format: zeroed_value(),
        }
    }

    /// A `struct v4l2_buffer` of this queue, with room for its planes in `planes`.
    fn buffer(&self, index: u32, planes: &mut [Plane; 8]) -> Buffer {
        let mut buffer: Buffer = zeroed_value();
        buffer.kind = self.kind;
        buffer.memory = MEMORY_MMAP;
        buffer.index = index;
        if self.layout.mplane {
            buffer.m.planes = planes.as_mut_ptr().cast();
            buffer.length = planes.len() as u32;
        }
        buffer
    }

    /// Asks for `count` buffers and maps each; 0 lets them all go.
    fn allocate(&mut self, fd: libc::c_int, count: u32) -> io::Result<()> {
        self.buffers.clear();
        let mut request = RequestBuffers {
            count,
            kind: self.kind,
            memory: MEMORY_MMAP,
            capabilities: 0,
            flags: 0,
            reserved: [0; 3],
        };
        // SAFETY: VIDIOC_REQBUFS takes a v4l2_requestbuffers.
        unsafe { xioctl(fd, VIDIOC_REQBUFS, &mut request) }?;
        for index in 0..request.count {
            let mut planes = [zeroed_value::<Plane>(); 8];
            let mut buffer = self.buffer(index, &mut planes);
            // SAFETY: VIDIOC_QUERYBUF takes a v4l2_buffer, whose planes point at `planes`.
            unsafe { xioctl(fd, VIDIOC_QUERYBUF, &mut buffer) }?;
            let places: Vec<(u64, usize)> = if self.layout.mplane {
                planes[..buffer.length.min(8) as usize]
                    .iter()
                    .map(|plane| (plane.m & 0xffff_ffff, plane.length as usize))
                    .collect()
            } else {
                // SAFETY: the driver filled the offset of a single-planar buffer.
                vec![(
                    u64::from(unsafe { buffer.m.offset }),
                    buffer.length as usize,
                )]
            };
            let mut mapped = Mapped { planes: Vec::new() };
            for (offset, length) in places {
                // SAFETY: the driver's offset for this buffer's plane; the mapping is checked.
                let address = unsafe {
                    libc::mmap(
                        std::ptr::null_mut(),
                        length,
                        libc::PROT_READ | libc::PROT_WRITE,
                        libc::MAP_SHARED,
                        fd,
                        offset as libc::off_t,
                    )
                };
                if address == libc::MAP_FAILED {
                    return Err(io::Error::last_os_error());
                }
                mapped.planes.push((address, length));
            }
            self.buffers.push(mapped);
        }
        Ok(())
    }

    fn stream(&self, fd: libc::c_int, on: bool) -> io::Result<()> {
        let mut kind = self.kind as libc::c_int;
        let request = if on {
            VIDIOC_STREAMON
        } else {
            VIDIOC_STREAMOFF
        };
        // SAFETY: VIDIOC_STREAMON and VIDIOC_STREAMOFF take the buffer type.
        unsafe { xioctl(fd, request, &mut kind) }
    }
}

/// One stream's decoder session.
struct Decoder {
    node: Node,
    output: Queue,
    capture: Queue,
    /// The OUTPUT buffers the decoder does not hold.
    free: Vec<u32>,
    /// The visible picture, once the stream said its size.
    visible: Option<(u32, u32)>,
    /// The capture queue streams.
    capturing: bool,
    /// Where the stream's pictures go, when it shares memory with the guest.
    slots: Option<Arc<StreamSlots>>,
    report: DecoderReport,
}

// SAFETY: the mappings belong to this decoder alone, which one thread uses at a time.
unsafe impl Send for Decoder {}

impl Decoder {
    fn open(path: &Path, codec: Codec, width: u32, height: u32) -> io::Result<Decoder> {
        let node = Node::open(path)?;
        let kinds = node.kinds;
        let mut output = Queue::new(kinds.output, kinds.mplane);
        output.format.kind = kinds.output;
        set_word(&mut output.format, Layout::WIDTH, width);
        set_word(&mut output.format, Layout::HEIGHT, height);
        set_word(&mut output.format, Layout::PIXELFORMAT, coded(codec));
        let room = (width * height * 3 / 4).max(PACKET_ROOM);
        let at = output.layout.sizeimage(0);
        set_word(&mut output.format, at, room);
        if kinds.mplane {
            // SAFETY: every member of the union is plain bytes; num_planes.
            unsafe { output.format.fmt.raw[180] = 1 };
        }
        // SAFETY: VIDIOC_S_FMT takes a v4l2_format.
        unsafe { xioctl(node.fd(), VIDIOC_S_FMT, &mut output.format) }?;
        if word(&output.format, Layout::PIXELFORMAT) != coded(codec) {
            return Err(io::Error::other("the decoder did not take the format"));
        }
        output.allocate(node.fd(), OUTPUT_BUFFERS)?;
        for kind in [EVENT_SOURCE_CHANGE, EVENT_EOS] {
            let mut subscription = EventSubscription {
                kind,
                id: 0,
                flags: 0,
                reserved: [0; 5],
            };
            // SAFETY: VIDIOC_SUBSCRIBE_EVENT takes a v4l2_event_subscription.
            unsafe { xioctl(node.fd(), VIDIOC_SUBSCRIBE_EVENT, &mut subscription) }?;
        }
        output.stream(node.fd(), true)?;
        let free = (0..output.buffers.len() as u32).collect();
        Ok(Decoder {
            capture: Queue::new(kinds.capture, kinds.mplane),
            node,
            output,
            free,
            visible: None,
            capturing: false,
            slots: None,
            report: DecoderReport::default(),
        })
    }

    /// Waits until the node has one of `events` (`POLLOUT` a packet's buffer back, `POLLIN` a
    /// picture, `POLLPRI` an event).
    fn wait(&self, events: libc::c_short) -> io::Result<()> {
        let mut poll = libc::pollfd {
            fd: self.node.fd(),
            events,
            revents: 0,
        };
        loop {
            // SAFETY: one valid pollfd.
            let ready = unsafe { libc::poll(&mut poll, 1, -1) };
            if ready >= 0 {
                return Ok(());
            }
            let error = io::Error::last_os_error();
            if error.kind() != io::ErrorKind::Interrupted {
                return Err(error);
            }
        }
    }

    /// Takes back the packets' buffers the decoder is done with.
    fn take_back(&mut self) {
        loop {
            let mut planes = [zeroed_value::<Plane>(); 8];
            let mut buffer = self.output.buffer(0, &mut planes);
            // SAFETY: VIDIOC_DQBUF takes a v4l2_buffer, whose planes point at `planes`.
            if unsafe { xioctl(self.node.fd(), VIDIOC_DQBUF, &mut buffer) }.is_err() {
                return;
            }
            if !self.free.contains(&buffer.index) {
                self.free.push(buffer.index);
            }
        }
    }

    /// Hears the decoder's events: a source change sets the picture queue up anew.
    fn events(&mut self) -> io::Result<bool> {
        let mut ended = false;
        loop {
            let mut event: Event = zeroed_value();
            // SAFETY: VIDIOC_DQEVENT takes a v4l2_event.
            if unsafe { xioctl(self.node.fd(), VIDIOC_DQEVENT, &mut event) }.is_err() {
                return Ok(ended);
            }
            match event.kind {
                EVENT_SOURCE_CHANGE => self.set_up_pictures()?,
                EVENT_EOS => ended = true,
                _ => {}
            }
        }
    }

    /// Sets the picture queue up for the stream as the decoder found it: NV12 at its size,
    /// with as many buffers as it holds as references and a few for the guest.
    fn set_up_pictures(&mut self) -> io::Result<()> {
        let fd = self.node.fd();
        if self.capturing {
            self.capture.stream(fd, false)?;
            self.capturing = false;
        }
        self.capture.allocate(fd, 0)?;
        let mut format: Format = zeroed_value();
        format.kind = self.capture.kind;
        // SAFETY: VIDIOC_G_FMT takes a v4l2_format.
        unsafe { xioctl(fd, VIDIOC_G_FMT, &mut format) }?;
        let picture = word(&format, Layout::PIXELFORMAT);
        if picture != PIX_NV12 && picture != PIX_NV12M {
            let wanted = if self.capture.layout.mplane && picture != PIX_NV12 {
                PIX_NV12M
            } else {
                PIX_NV12
            };
            set_word(&mut format, Layout::PIXELFORMAT, wanted);
            // SAFETY: VIDIOC_S_FMT takes a v4l2_format.
            unsafe { xioctl(fd, VIDIOC_S_FMT, &mut format) }?;
            let taken = word(&format, Layout::PIXELFORMAT);
            if taken != PIX_NV12 && taken != PIX_NV12M {
                return Err(io::Error::other("the decoder gives no NV12 pictures"));
            }
        }
        let coded = (word(&format, Layout::WIDTH), word(&format, Layout::HEIGHT));
        let mut selection = Selection {
            kind: BUF_TYPE_VIDEO_CAPTURE,
            target: SEL_TGT_COMPOSE,
            flags: 0,
            left: 0,
            top: 0,
            width: 0,
            height: 0,
            reserved: [0; 9],
        };
        // SAFETY: VIDIOC_G_SELECTION takes a v4l2_selection.
        let visible = match unsafe { xioctl(fd, VIDIOC_G_SELECTION, &mut selection) } {
            Ok(()) if selection.width > 0 && selection.height > 0 => {
                (selection.width.min(coded.0), selection.height.min(coded.1))
            }
            _ => coded,
        };
        self.visible = Some(visible);
        self.capture.format = format;
        let mut control = Control {
            id: CID_MIN_BUFFERS_FOR_CAPTURE,
            value: 0,
        };
        // SAFETY: VIDIOC_G_CTRL takes a v4l2_control.
        let needed = match unsafe { xioctl(fd, VIDIOC_G_CTRL, &mut control) } {
            Ok(()) => control.value.clamp(1, 32) as u32,
            Err(_) => 4,
        };
        self.capture.allocate(fd, needed + SPARE_PICTURES)?;
        for index in 0..self.capture.buffers.len() as u32 {
            self.give_picture_buffer(index)?;
        }
        self.capture.stream(fd, true)?;
        self.capturing = true;
        Ok(())
    }

    fn give_picture_buffer(&self, index: u32) -> io::Result<()> {
        let mut planes = [zeroed_value::<Plane>(); 8];
        let mut buffer = self.capture.buffer(index, &mut planes);
        if self.capture.layout.mplane {
            buffer.length = self.capture.layout.planes(&self.capture.format) as u32;
        }
        // SAFETY: VIDIOC_QBUF takes a v4l2_buffer, whose planes point at `planes`.
        unsafe { xioctl(self.node.fd(), VIDIOC_QBUF, &mut buffer) }
    }

    /// The pictures the decoder has given, in the order it gave them; with `last`, whether the
    /// last one of a drain came.
    fn pictures(&mut self, last: &mut bool) -> io::Result<Vec<Picture>> {
        let mut pictures = Vec::new();
        if !self.capturing {
            return Ok(pictures);
        }
        loop {
            let mut planes = [zeroed_value::<Plane>(); 8];
            let mut buffer = self.capture.buffer(0, &mut planes);
            if self.capture.layout.mplane {
                buffer.length = 8;
            }
            // SAFETY: VIDIOC_DQBUF takes a v4l2_buffer, whose planes point at `planes`.
            match unsafe { xioctl(self.node.fd(), VIDIOC_DQBUF, &mut buffer) } {
                Ok(()) => {}
                // EPIPE: the last picture of a drain was given already.
                Err(error) if error.raw_os_error() == Some(libc::EPIPE) => {
                    *last = true;
                    return Ok(pictures);
                }
                Err(_) => return Ok(pictures),
            }
            let used: Vec<usize> = if self.capture.layout.mplane {
                planes[..buffer.length.min(8) as usize]
                    .iter()
                    .map(|plane| plane.bytesused as usize)
                    .collect()
            } else {
                vec![buffer.bytesused as usize]
            };
            if buffer.flags & BUF_FLAG_LAST != 0 {
                *last = true;
            }
            if buffer.flags & BUF_FLAG_ERROR == 0 && used.iter().any(|used| *used > 0) {
                let started = Instant::now();
                pictures.extend(self.picture(&buffer, &used));
                self.report.readback += started.elapsed();
                self.report.readbacks += 1;
            }
            if *last {
                return Ok(pictures);
            }
            self.give_picture_buffer(buffer.index)?;
        }
    }

    /// The NV12 picture in the decoder's buffer, copied to where the guest reads it.
    fn picture(&self, buffer: &Buffer, used: &[usize]) -> Option<Picture> {
        let (width, height) = self.visible?;
        let mapped = self.capture.buffers.get(buffer.index as usize)?;
        let layout = &self.capture.layout;
        let format = &self.capture.format;
        let stride = word(format, layout.bytesperline(0));
        let coded_height = word(format, Layout::HEIGHT);
        let (luma, chroma) = match mapped.planes.as_slice() {
            [(address, length)] => {
                let length = (*length).min(used[0].max(1));
                // SAFETY: the driver filled `length` bytes of this mapping, and has it back
                // only once it is queued again.
                let bytes = unsafe { std::slice::from_raw_parts(*address as *const u8, length) };
                let split = (stride as usize).checked_mul(coded_height as usize)?;
                (bytes.get(..split)?, bytes.get(split..)?)
            }
            [(luma, luma_length), (chroma, chroma_length), ..] => {
                // SAFETY: as above, for each plane.
                unsafe {
                    (
                        std::slice::from_raw_parts(*luma as *const u8, *luma_length),
                        std::slice::from_raw_parts(*chroma as *const u8, *chroma_length),
                    )
                }
            }
            [] => return None,
        };
        let line = stride as usize;
        let rows = height as usize;
        let luma = luma.get(..line * rows)?;
        let chroma = chroma.get(..line * rows.div_ceil(2))?;
        place_picture(
            self.slots.as_deref(),
            timestamp_id(&buffer.timestamp),
            (width, height),
            stride,
            |out| {
                let (above, below) = out.split_at_mut(luma.len());
                above.copy_from_slice(luma);
                below.copy_from_slice(chroma);
                true
            },
        )
    }

    fn command(&self, cmd: u32) -> io::Result<()> {
        let mut command = DecoderCmd {
            cmd,
            flags: 0,
            raw: [0; 16],
        };
        // SAFETY: VIDIOC_DECODER_CMD takes a v4l2_decoder_cmd.
        unsafe { xioctl(self.node.fd(), VIDIOC_DECODER_CMD, &mut command) }
    }
}

/// A packet's id as the timestamp of its buffer, which the decoder copies to its picture.
fn id_timestamp(id: u64) -> libc::timeval {
    libc::timeval {
        tv_sec: (id / 1_000_000) as libc::time_t,
        tv_usec: (id % 1_000_000) as libc::suseconds_t,
    }
}

fn timestamp_id(timestamp: &libc::timeval) -> u64 {
    (timestamp.tv_sec as u64)
        .saturating_mul(1_000_000)
        .saturating_add(timestamp.tv_usec as u64)
}

fn failed(error: io::Error) -> String {
    format!("the hardware decoder failed: {error}")
}

impl VideoDecoder for Decoder {
    fn decode(&mut self, packet: Packet) -> Result<Vec<Picture>, String> {
        self.take_back();
        while self.free.is_empty() {
            // The decoder holds every packet's buffer: it gives one back as it decodes.
            self.wait(libc::POLLOUT | libc::POLLPRI).map_err(failed)?;
            self.events().map_err(failed)?;
            self.take_back();
        }
        let index = self.free.pop().expect("a free buffer");
        let mapped = &self.output.buffers[index as usize];
        let (address, length) = mapped.planes[0];
        if packet.data.len() > length {
            self.free.push(index);
            return Err(format!(
                "a packet of {} bytes is larger than the decoder's buffer of {length}",
                packet.data.len()
            ));
        }
        // SAFETY: the mapping is `length` bytes, which hold the packet, and the decoder does
        // not use the buffer until it is queued.
        unsafe {
            std::ptr::copy_nonoverlapping(
                packet.data.as_ptr(),
                address.cast::<u8>(),
                packet.data.len(),
            )
        };
        let mut planes = [zeroed_value::<Plane>(); 8];
        planes[0].bytesused = packet.data.len() as u32;
        planes[0].length = length as u32;
        let mut buffer = self.output.buffer(index, &mut planes);
        buffer.timestamp = id_timestamp(packet.id);
        if self.output.layout.mplane {
            buffer.length = 1;
        } else {
            buffer.bytesused = packet.data.len() as u32;
        }
        // SAFETY: VIDIOC_QBUF takes a v4l2_buffer, whose planes point at `planes`.
        if let Err(error) = unsafe { xioctl(self.node.fd(), VIDIOC_QBUF, &mut buffer) } {
            self.free.push(index);
            return Err(failed(error));
        }
        self.events().map_err(failed)?;
        let mut last = false;
        self.pictures(&mut last).map_err(failed)
    }

    fn drain(&mut self) -> Result<Vec<Picture>, String> {
        self.events().map_err(failed)?;
        if !self.capturing {
            // The stream never said what it is: there is no picture to wait for.
            return Ok(Vec::new());
        }
        self.command(DEC_CMD_STOP).map_err(failed)?;
        let mut pictures = Vec::new();
        let mut last = false;
        while !last {
            self.wait(libc::POLLIN | libc::POLLPRI).map_err(failed)?;
            if self.events().map_err(failed)? {
                last = true;
            }
            pictures.extend(self.pictures(&mut last).map_err(failed)?);
            self.take_back();
        }
        // The decoder takes packets again after its last picture.
        self.command(DEC_CMD_START).map_err(failed)?;
        let fd = self.node.fd();
        self.capture.stream(fd, false).map_err(failed)?;
        self.capture.stream(fd, true).map_err(failed)?;
        for index in 0..self.capture.buffers.len() as u32 {
            self.give_picture_buffer(index).map_err(failed)?;
        }
        Ok(pictures)
    }

    fn flush(&mut self) {
        let fd = self.node.fd();
        // Each queue gives every buffer back when it stops, and starts empty.
        let _ = self.output.stream(fd, false);
        let _ = self.output.stream(fd, true);
        self.free = (0..self.output.buffers.len() as u32).collect();
        if self.capturing {
            let _ = self.capture.stream(fd, false);
            let _ = self.capture.stream(fd, true);
            for index in 0..self.capture.buffers.len() as u32 {
                let _ = self.give_picture_buffer(index);
            }
        }
    }

    fn take_report(&mut self) -> DecoderReport {
        let mut report = std::mem::take(&mut self.report);
        if let Some((width, height)) = self.visible {
            let format = &self.capture.format;
            report.surface = Some(format!(
                "{}x{} in {} buffers, pitch {}; picture {width}x{height}",
                word(format, Layout::WIDTH),
                word(format, Layout::HEIGHT),
                self.capture.buffers.len(),
                word(format, self.capture.layout.bytesperline(0)),
            ));
        }
        report
    }

    fn use_slots(&mut self, slots: Arc<StreamSlots>) {
        self.slots = Some(slots);
    }

    fn release(&mut self) -> Option<String> {
        let fd = self.node.fd();
        let pictures = self.capture.buffers.len();
        let _ = self.capture.stream(fd, false);
        let _ = self.output.stream(fd, false);
        let _ = self.capture.allocate(fd, 0);
        let _ = self.output.allocate(fd, 0);
        self.capturing = false;
        Some(format!(
            "the decoder's {pictures} picture buffers and its packet buffers"
        ))
    }
}

#[cfg(all(test, target_pointer_width = "64"))]
mod tests {
    use super::*;

    #[test]
    fn fr49_the_decoder_structures_have_the_kernels_layout() {
        assert_eq!(size_of::<Plane>(), 64);
        assert_eq!(size_of::<EventSubscription>(), 32);
        assert_eq!(size_of::<Event>(), 136);
        assert_eq!(size_of::<DecoderCmd>(), 72);
        assert_eq!(size_of::<Selection>(), 64);
        assert_eq!(VIDIOC_DQEVENT, 0x8088_5659);
        assert_eq!(VIDIOC_SUBSCRIBE_EVENT, 0x4020_565a);
        assert_eq!(VIDIOC_DECODER_CMD, 0xc048_5660);
        assert_eq!(VIDIOC_G_FMT, 0xc0d0_5604);
    }

    #[test]
    fn fr49_each_codec_is_the_coded_format_v4l2_names() {
        assert_eq!(coded(Codec::H264), 0x3436_3248);
        assert_eq!(codec_of(fourcc(b"HEVC")), Some(Codec::Hevc));
        assert_eq!(codec_of(fourcc(b"VP90")), Some(Codec::Vp9));
        assert_eq!(codec_of(fourcc(b"AV01")), Some(Codec::Av1));
        assert_eq!(codec_of(fourcc(b"MJPG")), None);
    }

    #[test]
    fn fr49_a_pictures_packet_is_found_by_its_buffers_time() {
        for id in [0, 1, 999_999, 1_000_000, 123_456_789_012] {
            assert_eq!(timestamp_id(&id_timestamp(id)), id);
        }
    }

    #[test]
    fn fr49_a_multi_planar_format_is_read_where_the_kernel_puts_it() {
        let layout = Layout { mplane: true };
        assert_eq!(layout.sizeimage(0), 20);
        assert_eq!(layout.bytesperline(0), 24);
        assert_eq!(layout.bytesperline(1), 44);
        let mut format: Format = zeroed_value();
        set_word(&mut format, layout.bytesperline(1), 1920);
        assert_eq!(word(&format, 44), 1920);
        let single = Layout { mplane: false };
        assert_eq!(single.bytesperline(0), 16);
        assert_eq!(single.sizeimage(0), 20);
    }
}
