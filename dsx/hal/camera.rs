//! The host computer's cameras, used by the apps in the guest.
//!
//! The guest's camera provider HAL shows each camera of the host to the guest as a camera of
//! its own. It keeps one connection to the camera port open to follow the cameras, and opens
//! one for each camera an app opens. On the first the host sends a new list each time its
//! cameras change, from the platform's notifications ([`Cameras::watch`], [`CameraNews`]), so
//! The guest never asks again. On the others the host starts the camera at the size the
//! app's streams need and sends each picture as 8-bit 4:2:0 (NV12); the HAL fills the app's
//! buffers from it. A still picture (JPEG) is encoded on the host from the newest picture.
//!
//! [`serve_connection`] runs one connection: the handshake (a Hello of
//! [`Role::GuestCamera`], which needs no secret), the host's [`CameraList`], and then opens,
//! pictures and stills. Any guest process can reach the port, so every message is checked and
//! nothing the peer sends can take the host down: a bad request is an error on that
//! connection only. A camera the user has blocked in the computer's privacy settings is not
//! listed and does not open.
//!
//! The camera is held open only between the guest's `CameraOpen` and its `CameraStop` (or
//! the end of the connection), so the computer's camera light and its in-use indicator show
//! only while an app uses the camera.
//!
//! Nothing here names a host operating system API. The platform supplies the cameras through
//! [`Cameras`].

// Each host's `Cameras`: its own camera stack.
#[cfg(windows)]
#[path = "camera.mingw.rs"]
pub mod host;
#[cfg(target_os = "linux")]
#[path = "camera.linux.rs"]
pub mod host;
#[cfg(target_os = "macos")]
#[path = "camera.macos.rs"]
pub mod host;

use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Mutex, MutexGuard};
use std::thread;
use std::time::Duration;

use dsx_protocol::control::envelope::Body;
use dsx_protocol::control::{
    CameraDevice, CameraError, CameraFacing, CameraFrame, CameraList, CameraMode, CameraOpened,
    CameraStillTaken, Envelope, Role,
};
use dsx_protocol::handshake::{host_accept_open, local_hello};
use dsx_protocol::{decode, encode, encode_parts, with_borrowed};
use dsx_transport::{Connection, FrameSender, Listener, Stop, TransportError};

/// The number the guest's camera provider HAL is known by,
/// where one is told that the host serves it.
pub const CAMERA_PORT: u32 = 5572;

/// How long the host waits for the guest's Hello.
pub const OPEN_TIMEOUT: Duration = Duration::from_secs(5);

/// The most connections that run at once for one guest: one to list, and one for each camera
/// open, with room for a HAL that restarts.
pub const MAX_CONNECTIONS: usize = 8;

/// The largest picture side the host offers or makes. Larger modes of a camera are left out.
pub const MAX_SIDE: u32 = 4096;

/// The most pixels a mode offered to the guest has: 4096 by 2304, whose NV12 picture fits in
/// one frame of the transport.
pub const MAX_PIXELS: u64 = 4096 * 2304;

/// How long letting a camera go waits for its thread to drop the stream. A camera whose
/// stream has a [`CameraStream::releaser`] is already let go by then; the wait only keeps a
/// picture of the old camera from following the next answer to the guest.
const RELEASE_WAIT: Duration = Duration::from_secs(1);

/// Where a camera faces.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Facing {
    Front,
    Back,
    External,
}

impl Facing {
    pub fn to_control(self) -> CameraFacing {
        match self {
            Facing::Front => CameraFacing::Front,
            Facing::Back => CameraFacing::Back,
            Facing::External => CameraFacing::External,
        }
    }
}

/// Where the computer's enclosure places a camera, as the platform reports it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Panel {
    Front,
    Back,
    Top,
    Bottom,
    Left,
    Right,
    Unknown,
}

/// Where a camera on `panel` faces: front and back as placed, and every other camera (a USB
/// camera, one on an edge, or one the enclosure does not place) external.
pub fn facing_of(panel: Option<Panel>) -> Facing {
    match panel {
        Some(Panel::Front) => Facing::Front,
        Some(Panel::Back) => Facing::Back,
        _ => Facing::External,
    }
}

/// The sensor orientation the guest takes (0, 90, 180 or 270) for a camera mounted turned
/// `degrees` clockwise in its enclosure, rounded to the nearest quarter turn.
pub fn sensor_orientation(degrees: i64) -> u32 {
    let quarter = ((degrees.rem_euclid(360) + 45) / 90) % 4;
    (quarter * 90) as u32
}

/// One picture size a camera delivers, and the rates it delivers it at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Mode {
    pub width: u32,
    pub height: u32,
    pub min_fps: u32,
    pub max_fps: u32,
}

/// One camera of the host, as the platform finds it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Camera {
    /// The platform's name for it, unchanged while the camera stays plugged in.
    pub id: String,
    pub name: String,
    pub facing: Facing,
    /// The guest's sensor orientation; see [`sensor_orientation`].
    pub sensor_orientation: u32,
    /// Every mode it delivers, as the platform lists them.
    pub modes: Vec<Mode>,
    /// The user has blocked the camera in the computer's privacy settings, or nothing may
    /// open it now. Such a camera is not listed to the guest.
    pub blocked: bool,
}

/// The cameras as one line each, for a platform that lists them in a child process so the
/// camera stack never loads into the long-running one: the id, the name, the facing, the
/// sensor orientation, whether it is blocked, and the modes (`WxH@MIN-MAX`, comma
/// separated), split by tabs. Tabs and line breaks in an id or name become spaces.
pub fn list_text(cameras: &[Camera]) -> String {
    let clean = |text: &str| text.replace(['\t', '\r', '\n'], " ");
    let mut out = String::new();
    for camera in cameras {
        let facing = match camera.facing {
            Facing::Front => "front",
            Facing::Back => "back",
            Facing::External => "external",
        };
        let modes: Vec<String> = camera
            .modes
            .iter()
            .map(|m| format!("{}x{}@{}-{}", m.width, m.height, m.min_fps, m.max_fps))
            .collect();
        out.push_str(&format!(
            "{}\t{}\t{}\t{}\t{}\t{}\n",
            clean(&camera.id),
            clean(&camera.name),
            facing,
            camera.sensor_orientation,
            u8::from(camera.blocked),
            modes.join(",")
        ));
    }
    out
}

/// The cameras [`list_text`] wrote. A line that does not read as a camera is left out, and so
/// is a mode that does not read as one.
pub fn parse_list_text(text: &str) -> Vec<Camera> {
    let mode = |text: &str| -> Option<Mode> {
        let (size, rates) = text.split_once('@')?;
        let (width, height) = size.split_once('x')?;
        let (min_fps, max_fps) = rates.split_once('-')?;
        Some(Mode {
            width: width.parse().ok()?,
            height: height.parse().ok()?,
            min_fps: min_fps.parse().ok()?,
            max_fps: max_fps.parse().ok()?,
        })
    };
    text.lines()
        .filter_map(|line| {
            let fields: Vec<&str> = line.split('\t').collect();
            let [id, name, facing, orientation, blocked, modes] = fields[..] else {
                return None;
            };
            if id.is_empty() {
                return None;
            }
            let facing = match facing {
                "front" => Facing::Front,
                "back" => Facing::Back,
                "external" => Facing::External,
                _ => return None,
            };
            Some(Camera {
                id: id.to_string(),
                name: name.to_string(),
                facing,
                sensor_orientation: orientation.parse().ok()?,
                modes: modes.split(',').filter_map(mode).collect(),
                blocked: blocked == "1",
            })
        })
        .collect()
}

/// One picture: NV12, `stride * height` bytes of luma, then `stride * ceil(height / 2)` of
/// interleaved chroma.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    pub width: u32,
    pub height: u32,
    pub stride: u32,
    pub nv12: Vec<u8>,
    /// When the camera took it, in nanoseconds on a clock that only goes forward while the
    /// camera runs.
    pub timestamp_ns: u64,
}

impl Frame {
    /// The bytes an NV12 picture of this size and stride takes.
    pub fn nv12_len(width: u32, height: u32, stride: u32) -> Option<usize> {
        if width == 0 || height == 0 || stride < width + (width & 1) {
            return None;
        }
        let rows = height as usize + (height as usize).div_ceil(2);
        (stride as usize).checked_mul(rows)
    }

    fn is_whole(&self) -> bool {
        Frame::nv12_len(self.width, self.height, self.stride) == Some(self.nv12.len())
    }
}

/// A running camera. Dropping it stops the camera and lets it go.
pub trait CameraStream: Send {
    /// Waits for the camera's next picture.
    fn next(&mut self) -> Result<Frame, String>;

    /// A way to let the camera go from another thread at once, even while [`next`] waits
    /// for a picture or the stream's thread is busy sending one; [`next`] then fails. `None`
    /// when the camera goes only when the stream is dropped.
    ///
    /// [`next`]: CameraStream::next
    fn releaser(&self) -> Option<Box<dyn Fn() + Send>>;
}

/// What keeps a platform's watch of the cameras running; dropping it ends the watch, and the
/// platform then drops the callback it was given.
pub type CameraWatch = Box<dyn Send>;

/// The host's cameras.
pub trait Cameras: Send + Sync {
    /// The cameras now present, blocked ones included and marked. Called when a connection
    /// opens and once for each change [`Cameras::watch`] reports, never on a timer.
    fn list(&self) -> Vec<Camera>;
    /// Calls `changed` each time the computer's cameras, or the user's permission to use
    /// them, may have changed: a camera plugged in or out, turned on or off, or allowed or
    /// blocked in the privacy settings. It is called from the operating system's own
    /// notifications and never on a timer; a call that changed nothing costs one
    /// [`Cameras::list`]. An error says why the platform cannot watch; the guest then knows
    /// only the cameras present when it connected.
    fn watch(&self, changed: Box<dyn Fn() + Send + Sync>) -> Result<CameraWatch, String>;
    /// Starts camera `id` in `mode` at `fps` frames a second.
    fn open(&self, id: &str, mode: Mode, fps: u32) -> Result<Box<dyn CameraStream>, String>;
    /// Encodes `frame` as JPEG at `quality` (1 to 100).
    fn encode_jpeg(&self, frame: &Frame, quality: u8) -> Result<Vec<u8>, String>;
}

/// The modes offered to the guest: each size once, with the widest range of rates any of its
/// modes has, largest first. A size that is odd, zero, or larger than [`MAX_SIDE`] is left
/// out, as is one of more than [`MAX_PIXELS`] and a mode with no rate.
pub fn offered_modes(modes: &[Mode]) -> Vec<Mode> {
    let mut out: Vec<Mode> = Vec::new();
    for mode in modes {
        let usable = mode.width >= 2
            && mode.height >= 2
            && mode.width % 2 == 0
            && mode.height % 2 == 0
            && mode.width <= MAX_SIDE
            && mode.height <= MAX_SIDE
            && u64::from(mode.width) * u64::from(mode.height) <= MAX_PIXELS
            && mode.max_fps > 0;
        if !usable {
            continue;
        }
        let min_fps = mode.min_fps.clamp(1, mode.max_fps);
        match out
            .iter_mut()
            .find(|m| m.width == mode.width && m.height == mode.height)
        {
            Some(known) => {
                known.min_fps = known.min_fps.min(min_fps);
                known.max_fps = known.max_fps.max(mode.max_fps);
            }
            None => out.push(Mode { min_fps, ..*mode }),
        }
    }
    out.sort_by(|a, b| {
        let area = |m: &Mode| u64::from(m.width) * u64::from(m.height);
        area(b).cmp(&area(a)).then(b.width.cmp(&a.width))
    });
    out
}

/// The mode and rate to run for a guest asking for `width` by `height` at `fps`: that size
/// when the camera has it, else the smallest size that covers it, else the largest there is;
/// and the rate nearest `fps` the mode delivers (its fastest when `fps` is 0).
pub fn choose_mode(modes: &[Mode], width: u32, height: u32, fps: u32) -> Option<(Mode, u32)> {
    let offered = offered_modes(modes);
    let exact = offered
        .iter()
        .find(|m| m.width == width && m.height == height);
    let covering = offered
        .iter()
        .rev()
        .find(|m| m.width >= width && m.height >= height);
    let mode = *exact.or(covering).or(offered.first())?;
    let rate = if fps == 0 {
        mode.max_fps
    } else {
        fps.clamp(mode.min_fps, mode.max_fps)
    };
    Some((mode, rate))
}

/// A region of a camera's picture: its left and top edges, width and height.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Crop {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

/// The region of a `picture_width` by `picture_height` picture that a `width` by `height`
/// picture is made from: the largest one of that shape, at the centre, at even offsets so it
/// starts on a chroma sample. A picture of another shape is cropped, never stretched, so a
/// 4:3 photo of a 16:9 camera is not distorted. The guest's camera HAL crops its streams by
/// the same rule.
pub fn center_crop(picture_width: u32, picture_height: u32, width: u32, height: u32) -> Crop {
    let mut crop = Crop {
        x: 0,
        y: 0,
        width: picture_width,
        height: picture_height,
    };
    if picture_width == 0 || picture_height == 0 || width == 0 || height == 0 {
        return crop;
    }
    let wide = u64::from(picture_width) * u64::from(height);
    let tall = u64::from(picture_height) * u64::from(width);
    if wide > tall {
        crop.width = ((tall / u64::from(height)) as u32).max(1);
    } else if tall > wide {
        crop.height = ((wide / u64::from(width)) as u32).max(1);
    }
    crop.x = ((picture_width - crop.width) / 2) & !1;
    crop.y = ((picture_height - crop.height) / 2) & !1;
    crop
}

/// `frame` scaled to `width` by `height` (each even and at least 2) by taking the nearest
/// pixel, which is what a still or a smaller stream needs from a camera's picture. A size of
/// another shape is cut from the centre first ([`center_crop`]).
pub fn scale_nv12(frame: &Frame, width: u32, height: u32) -> Option<Frame> {
    if !frame.is_whole() || width < 2 || height < 2 || width % 2 != 0 || height % 2 != 0 {
        return None;
    }
    if width == frame.width && height == frame.height {
        return Some(frame.clone());
    }
    let crop = center_crop(frame.width, frame.height, width, height);
    let (sw, sh, ss) = (
        frame.width as usize,
        frame.height as usize,
        frame.stride as usize,
    );
    let (cx, cy, cw, ch) = (
        crop.x as usize,
        crop.y as usize,
        crop.width as usize,
        crop.height as usize,
    );
    let (dw, dh) = (width as usize, height as usize);
    let mut nv12 = vec![0u8; dw * (dh + dh / 2)];
    for y in 0..dh {
        let sy = cy + y * ch / dh;
        let src = &frame.nv12[sy * ss..sy * ss + sw];
        let dst = &mut nv12[y * dw..(y + 1) * dw];
        for (x, out) in dst.iter_mut().enumerate() {
            *out = src[cx + x * cw / dw];
        }
    }
    let chroma = ss * sh;
    let (scw, sch) = (sw.div_ceil(2), sh.div_ceil(2));
    let (ccx, ccy, ccw, cch) = (cx / 2, cy / 2, cw.div_ceil(2), ch.div_ceil(2));
    for y in 0..dh / 2 {
        let sy = (ccy + y * cch / (dh / 2)).min(sch - 1);
        let row = chroma + sy * ss;
        let out = dw * dh + y * dw;
        for x in 0..dw / 2 {
            let sx = (ccx + x * ccw / (dw / 2)).min(scw - 1);
            nv12[out + 2 * x] = frame.nv12[row + 2 * sx];
            nv12[out + 2 * x + 1] = frame.nv12[row + 2 * sx + 1];
        }
    }
    Some(Frame {
        width,
        height,
        stride: width,
        nv12,
        timestamp_ns: frame.timestamp_ns,
    })
}

/// The stride a frame of `width` gets: the width, rounded up to an even number of bytes so
/// the chroma pairs line up.
pub fn stride(width: u32) -> u32 {
    width + (width & 1)
}

/// One plane of a picture in a host's buffer: its bytes and the length of each row in them.
#[derive(Debug, Clone, Copy)]
pub struct Plane<'a> {
    pub bytes: &'a [u8],
    pub bytes_per_row: usize,
}

/// A frame from the two planes of a bi-planar 4:2:0 buffer of `width` by `height`. `None`
/// when a plane is shorter than its size says.
pub fn pack_nv12(
    width: u32,
    height: u32,
    luma: Plane<'_>,
    chroma: Plane<'_>,
    timestamp_ns: u64,
) -> Option<Frame> {
    let stride = stride(width);
    let mut nv12 = vec![0u8; Frame::nv12_len(width, height, stride)?];
    pack_nv12_into(&mut nv12, width, height, luma, chroma).then_some(Frame {
        width,
        height,
        stride,
        nv12,
        timestamp_ns,
    })
}

/// [`pack_nv12`] into `out`, whose rows are [`stride`] bytes. False when a plane, or `out`, is
/// shorter than the size says.
pub fn pack_nv12_into(
    out: &mut [u8],
    width: u32,
    height: u32,
    luma: Plane<'_>,
    chroma: Plane<'_>,
) -> bool {
    let stride = stride(width);
    if Frame::nv12_len(width, height, stride).is_none_or(|len| out.len() < len) {
        return false;
    }
    let (w, h, s) = (width as usize, height as usize, stride as usize);
    let chroma_rows = h.div_ceil(2);
    if luma.bytes_per_row < w
        || chroma.bytes_per_row < s
        || luma.bytes.len() < luma.bytes_per_row * (h - 1) + w
        || chroma.bytes.len() < chroma.bytes_per_row * (chroma_rows - 1) + s
    {
        return false;
    }
    for row in 0..h {
        let from = &luma.bytes[row * luma.bytes_per_row..][..w];
        out[row * s..][..w].copy_from_slice(from);
    }
    let base = s * h;
    for row in 0..chroma_rows {
        let from = &chroma.bytes[row * chroma.bytes_per_row..][..s];
        out[base + row * s..][..s].copy_from_slice(from);
    }
    true
}

/// `frame` as 8-bit RGB, three bytes a pixel, from BT.601 video range.
pub fn nv12_to_rgb(frame: &Frame) -> Vec<u8> {
    let (w, h, s) = (
        frame.width as usize,
        frame.height as usize,
        frame.stride as usize,
    );
    let mut rgb = Vec::with_capacity(w * h * 3);
    let chroma = &frame.nv12[s * h..];
    for y in 0..h {
        for x in 0..w {
            let luma = f32::from(frame.nv12[y * s + x]) - 16.0;
            let at = (y / 2) * s + (x / 2) * 2;
            let u = f32::from(chroma[at]) - 128.0;
            let v = f32::from(chroma[at + 1]) - 128.0;
            let c = 1.164 * luma;
            let clamp = |value: f32| value.round().clamp(0.0, 255.0) as u8;
            rgb.push(clamp(c + 1.596 * v));
            rgb.push(clamp(c - 0.392 * u - 0.813 * v));
            rgb.push(clamp(c + 2.017 * u));
        }
    }
    rgb
}

/// Whether a frame taken `since_last_ns` after the last one passed on is due at `fps`. A
/// camera runs at the rates its mode offers, and frames above what the guest asked for are
/// dropped here; a little early still counts, so 30 a second from a camera at 30 all pass.
pub fn frame_due(since_last_ns: u64, fps: u32) -> bool {
    if fps == 0 {
        return true;
    }
    let period = 1_000_000_000 / u64::from(fps);
    since_last_ns >= period - period / 5
}

/// `frame` as 24-bit pixels, blue, green and red in each, rows `3 * width` bytes long, with
/// the limited range BT.601 colours a camera's YUV carries. What a JPEG encoder takes.
pub fn nv12_to_bgr(frame: &Frame) -> Option<Vec<u8>> {
    if !frame.is_whole() {
        return None;
    }
    let (w, h, s) = (
        frame.width as usize,
        frame.height as usize,
        frame.stride as usize,
    );
    let chroma = s * h;
    let mut out = Vec::with_capacity(w * h * 3);
    for y in 0..h {
        for x in 0..w {
            let luma = i32::from(frame.nv12[y * s + x]);
            let at = chroma + (y / 2) * s + (x / 2) * 2;
            let u = i32::from(frame.nv12[at]) - 128;
            let v = i32::from(frame.nv12[at + 1]) - 128;
            let c = 298 * (luma - 16);
            let clamp = |n: i32| ((n + 128) >> 8).clamp(0, 255) as u8;
            out.push(clamp(c + 516 * u));
            out.push(clamp(c - 100 * u - 208 * v));
            out.push(clamp(c + 409 * v));
        }
    }
    Some(out)
}

/// An empty NV12 picture of `width` by `height`.
fn blank(width: u32, height: u32) -> Result<Frame, String> {
    let stride = width + (width & 1);
    let len = Frame::nv12_len(width, height, stride)
        .ok_or_else(|| format!("a picture of {width}x{height} cannot be made"))?;
    Ok(Frame {
        width,
        height,
        stride,
        nv12: vec![0; len],
        timestamp_ns: 0,
    })
}

fn short(what: &str) -> String {
    format!("the camera sent a {what} picture shorter than its size")
}

/// NV12 from an NV12 picture whose rows are `line` bytes apart, as a camera driver pads them.
pub fn nv12_from_nv12(width: u32, height: u32, line: u32, bytes: &[u8]) -> Result<Frame, String> {
    // Rows are never shorter than the picture is wide.
    let line = line.max(width);
    let mut frame = blank(width, height)?;
    let (w, h, line, stride) = (
        width as usize,
        height as usize,
        line as usize,
        frame.stride as usize,
    );
    let chroma_rows = h.div_ceil(2);
    if bytes.len() < line * (h + chroma_rows) - (line - w) {
        return Err(short("NV12"));
    }
    for row in 0..h + chroma_rows {
        let from = row * line;
        frame.nv12[row * stride..row * stride + w].copy_from_slice(&bytes[from..from + w]);
    }
    Ok(frame)
}

/// NV12 from a YUYV (4:2:2, packed) picture whose rows are `line` bytes apart.
pub fn nv12_from_yuyv(width: u32, height: u32, line: u32, bytes: &[u8]) -> Result<Frame, String> {
    // Rows are never shorter than the picture is wide.
    let line = line.max(width * 2);
    let mut frame = blank(width, height)?;
    let (w, h, line, stride) = (
        width as usize,
        height as usize,
        line as usize,
        frame.stride as usize,
    );
    if bytes.len() < line * (h - 1) + w * 2 {
        return Err(short("YUYV"));
    }
    let chroma = stride * h;
    for y in 0..h {
        let row = &bytes[y * line..y * line + w * 2];
        for x in 0..w {
            frame.nv12[y * stride + x] = row[x * 2];
        }
        if y % 2 == 0 {
            // Each chroma sample is the mean of the two rows it stands for.
            let below = if y + 1 < h {
                &bytes[(y + 1) * line..(y + 1) * line + w * 2]
            } else {
                row
            };
            for pair in 0..w / 2 {
                let at = pair * 4;
                let u = (u16::from(row[at + 1]) + u16::from(below[at + 1])) / 2;
                let v = (u16::from(row[at + 3]) + u16::from(below[at + 3])) / 2;
                let to = chroma + (y / 2) * stride + pair * 2;
                frame.nv12[to] = u as u8;
                frame.nv12[to + 1] = v as u8;
            }
        }
    }
    Ok(frame)
}

/// NV12 from an I420 (4:2:0, three planes) picture whose luma rows are `line` bytes apart.
pub fn nv12_from_i420(width: u32, height: u32, line: u32, bytes: &[u8]) -> Result<Frame, String> {
    // Rows are never shorter than the picture is wide.
    let line = line.max(width);
    let mut frame = blank(width, height)?;
    let (w, h, line, stride) = (
        width as usize,
        height as usize,
        line as usize,
        frame.stride as usize,
    );
    let (cw, ch, cline) = (w.div_ceil(2), h.div_ceil(2), line.div_ceil(2));
    let u_at = line * h;
    let v_at = u_at + cline * ch;
    if bytes.len() < v_at + cline * ch {
        return Err(short("I420"));
    }
    for y in 0..h {
        frame.nv12[y * stride..y * stride + w].copy_from_slice(&bytes[y * line..y * line + w]);
    }
    let chroma = stride * h;
    for y in 0..ch {
        for x in 0..cw {
            let to = chroma + y * stride + x * 2;
            frame.nv12[to] = bytes[u_at + y * cline + x];
            frame.nv12[to + 1] = bytes[v_at + y * cline + x];
        }
    }
    Ok(frame)
}

/// The BT.601 limited-range Y, U and V of an RGB pixel.
fn yuv(r: u8, g: u8, b: u8) -> (u8, u8, u8) {
    let (r, g, b) = (i32::from(r), i32::from(g), i32::from(b));
    let y = ((66 * r + 129 * g + 25 * b + 128) >> 8) + 16;
    let u = ((-38 * r - 74 * g + 112 * b + 128) >> 8) + 128;
    let v = ((112 * r - 94 * g - 18 * b + 128) >> 8) + 128;
    (
        y.clamp(0, 255) as u8,
        u.clamp(0, 255) as u8,
        v.clamp(0, 255) as u8,
    )
}

/// NV12 from tightly packed RGB pixels.
pub fn nv12_from_rgb(width: u32, height: u32, rgb: &[u8]) -> Result<Frame, String> {
    let mut frame = blank(width, height)?;
    let (w, h, stride) = (width as usize, height as usize, frame.stride as usize);
    if rgb.len() < w * h * 3 {
        return Err(short("RGB"));
    }
    let chroma = stride * h;
    for y in 0..h {
        for x in 0..w {
            let at = (y * w + x) * 3;
            let (luma, u, v) = yuv(rgb[at], rgb[at + 1], rgb[at + 2]);
            frame.nv12[y * stride + x] = luma;
            if y % 2 == 0 && x % 2 == 0 {
                let to = chroma + (y / 2) * stride + x;
                frame.nv12[to] = u;
                frame.nv12[to + 1] = v;
            }
        }
    }
    Ok(frame)
}

/// Why a connection ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CameraEnd {
    /// The guest closed it.
    Closed,
    /// It ended on an error; the detail says what.
    Failed(String),
}

/// How a connection ends when sending `what` failed: closed when the guest went away first.
fn send_failed(what: &str, error: TransportError) -> CameraEnd {
    match error {
        TransportError::Closed => CameraEnd::Closed,
        error => CameraEnd::Failed(format!("{what} did not go out: {error}")),
    }
}

/// The cameras the guest may use now: every one not blocked that has a mode to offer.
fn listed(cameras: &dyn Cameras) -> Vec<Camera> {
    cameras
        .list()
        .into_iter()
        .filter(|camera| !camera.blocked && !offered_modes(&camera.modes).is_empty())
        .collect()
}

fn device_of(camera: &Camera) -> CameraDevice {
    CameraDevice {
        id: camera.id.clone(),
        name: camera.name.clone(),
        facing: camera.facing.to_control() as i32,
        sensor_orientation: camera.sensor_orientation,
        modes: offered_modes(&camera.modes)
            .into_iter()
            .map(|mode| CameraMode {
                width: mode.width,
                height: mode.height,
                max_fps: mode.max_fps,
                min_fps: mode.min_fps,
            })
            .collect(),
    }
}

fn refused(why: String) -> Body {
    Body::CameraOpened(CameraOpened {
        ok: false,
        error: why,
        ..CameraOpened::default()
    })
}

/// The sending half of a connection, shared by the connection's thread (answers) and its
/// camera's thread (pictures), so their frames never interleave.
type SharedSender = Arc<Mutex<Box<dyn FrameSender>>>;

fn lock<T: ?Sized>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn send_shared(sender: &SharedSender, body: Body) -> Result<(), TransportError> {
    lock(sender).send(&encode(&Envelope { body: Some(body) }))
}

/// The running camera of a connection, on a thread of its own that takes its pictures and
/// sends them to the guest. The connection's thread keeps reading the guest's messages
/// meanwhile, so a stop or a closed connection lets the camera go at once, even while the
/// camera waits for a picture or a picture waits to go out.
///
/// Dropping it lets the camera go: through the stream's releaser at once when it has one, and
/// in any case when its thread ends and drops the stream, which is waited for up to
/// [`RELEASE_WAIT`].
struct Running {
    stop: Arc<AtomicBool>,
    release: Option<Box<dyn Fn() + Send>>,
    /// The newest picture, from which a still is made.
    last: Arc<Mutex<Option<Frame>>>,
    /// Disconnected once the camera's thread has dropped the stream.
    done: mpsc::Receiver<()>,
}

impl Drop for Running {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(release) = &self.release {
            release();
        }
        let _ = self.done.recv_timeout(RELEASE_WAIT);
    }
}

/// Starts `stream` on a thread of its own that sends its pictures through `sender`, numbered
/// from `sequence`.
fn start_capture(
    stream: Box<dyn CameraStream>,
    sender: &SharedSender,
    sequence: &Arc<AtomicU64>,
) -> Result<Running, String> {
    let stop = Arc::new(AtomicBool::new(false));
    let last = Arc::new(Mutex::new(None));
    let (done_tx, done) = mpsc::channel::<()>();
    let release = stream.releaser();
    let (thread_stop, thread_last, thread_sender, thread_sequence) = (
        Arc::clone(&stop),
        Arc::clone(&last),
        Arc::clone(sender),
        Arc::clone(sequence),
    );
    thread::Builder::new()
        .name("camera-capture".into())
        .spawn(move || {
            capture(
                stream,
                &thread_sender,
                &thread_stop,
                &thread_last,
                &thread_sequence,
            );
            drop(done_tx);
        })
        .map_err(|error| format!("the camera's thread did not start: {error}"))?;
    Ok(Running {
        stop,
        release,
        last,
        done,
    })
}

/// Takes the pictures of `stream` and sends them until `stop` is set, the connection goes or
/// the camera fails, which is reported to the guest. The stream is dropped, letting the
/// camera go, before the thread ends and before a failure is reported.
fn capture(
    mut stream: Box<dyn CameraStream>,
    sender: &SharedSender,
    stop: &AtomicBool,
    last: &Mutex<Option<Frame>>,
    sequence: &AtomicU64,
) {
    let failure = loop {
        if stop.load(Ordering::SeqCst) {
            break None;
        }
        match stream.next() {
            Ok(frame) if frame.is_whole() => {
                let mut out = lock(sender);
                // Checked while holding the sender: once a stop is set, no picture of this
                // camera follows what the connection's thread sends next.
                if stop.load(Ordering::SeqCst) {
                    break None;
                }
                let sequence = sequence.fetch_add(1, Ordering::SeqCst);
                let (sent, frame) = send_frame(out.as_mut(), frame, sequence);
                *lock(last) = Some(frame);
                if sent.is_err() {
                    // The connection is gone; its thread sees that and ends.
                    break None;
                }
            }
            // A picture whose size does not match its bytes is dropped.
            Ok(_) => {}
            Err(why) => break Some(why),
        }
    };
    drop(stream);
    if let Some(why) = failure {
        *lock(last) = None;
        let mut out = lock(sender);
        if !stop.load(Ordering::SeqCst) {
            let failed = Body::CameraError(CameraError { error: why });
            let _ = out.send(&encode(&Envelope { body: Some(failed) }));
        }
    }
}

/// Sends `frame` to the guest, and gives it back to be kept as the newest picture. The picture
/// goes from where the camera's frame has it straight to where the transport puts it (memory
/// both sides map, when the connection has some), not through an encoded message: the
/// generated encoder writes the message's other bytes around it.
fn send_frame(
    sender: &mut dyn FrameSender,
    frame: Frame,
    sequence: u64,
) -> (Result<(), TransportError>, Frame) {
    let sent = with_borrowed(&frame.nv12, |nv12| {
        let parts = encode_parts(&Envelope {
            body: Some(Body::CameraFrame(CameraFrame {
                sequence,
                timestamp_ns: frame.timestamp_ns,
                width: frame.width,
                height: frame.height,
                stride: frame.stride,
                nv12,
            })),
        });
        sender.send_parts(&parts.slices())
    });
    (sent, frame)
}

/// One connection that hears of changes to the cameras, and the list it was sent last.
struct Follower {
    sender: SharedSender,
    sent: Vec<CameraDevice>,
}

/// The connections that have not opened a camera, which the host tells of every change to
/// its cameras with a new [`CameraList`]: the guest's camera provider keeps one such
/// connection to follow the cameras, and asks for nothing. Each change is listed once, when
/// the platform reports it ([`CameraNews::changed`]), and a connection is sent the list only
/// when it differs from the one it has.
#[derive(Default)]
pub struct CameraNews {
    followers: Mutex<Vec<Follower>>,
}

impl CameraNews {
    pub fn new() -> CameraNews {
        CameraNews::default()
    }

    /// The cameras may have changed: lists them once and sends the list to each following
    /// connection that was sent another. A connection that cannot take it stops following.
    pub fn changed(&self, cameras: &dyn Cameras) {
        let mut followers = lock(&self.followers);
        if followers.is_empty() {
            return;
        }
        let now: Vec<CameraDevice> = listed(cameras).iter().map(device_of).collect();
        followers.retain_mut(|follower| {
            if follower.sent == now {
                return true;
            }
            let list = Body::CameraList(CameraList {
                cameras: now.clone(),
            });
            if send_shared(&follower.sender, list).is_err() {
                return false;
            }
            follower.sent = now.clone();
            true
        });
    }

    /// How many connections follow the cameras now.
    pub fn following(&self) -> usize {
        lock(&self.followers).len()
    }

    /// Sends the cameras present now on `sender`, and has it follow them from then on. Held
    /// under the followers' lock, so no change falls between the list and the following.
    fn follow(&self, cameras: &dyn Cameras, sender: &SharedSender) -> Result<(), TransportError> {
        let mut followers = lock(&self.followers);
        let now: Vec<CameraDevice> = listed(cameras).iter().map(device_of).collect();
        send_shared(
            sender,
            Body::CameraList(CameraList {
                cameras: now.clone(),
            }),
        )?;
        followers.push(Follower {
            sender: Arc::clone(sender),
            sent: now,
        });
        Ok(())
    }

    /// `sender` stops following the cameras: its connection opened a camera or ended.
    fn unfollow(&self, sender: &SharedSender) {
        lock(&self.followers).retain(|follower| !Arc::ptr_eq(&follower.sender, sender));
    }
}

/// Ends a connection's following of the cameras when the connection ends.
struct Unfollow<'a> {
    news: &'a CameraNews,
    sender: SharedSender,
}

impl Drop for Unfollow<'_> {
    fn drop(&mut self) {
        self.news.unfollow(&self.sender);
    }
}

/// Runs one connection on the camera port to its end. `build` names this host in its Hello.
/// Until the guest opens a camera on it, the connection follows the cameras through `news`:
/// each change the platform reports comes to it as a new [`CameraList`].
pub fn serve_connection(
    mut connection: Box<dyn Connection>,
    cameras: &dyn Cameras,
    news: &CameraNews,
    build: &str,
) -> CameraEnd {
    let local = local_hello(Role::Host, build);
    let accepted = host_accept_open(connection.as_mut(), &local, Role::GuestCamera, OPEN_TIMEOUT);
    if let Err(error) = accepted {
        return CameraEnd::Failed(format!("the handshake failed: {error}"));
    }
    let Some(sender) = connection.try_clone_sender() else {
        return CameraEnd::Failed("the connection gives no second handle to send on".into());
    };
    let sender: SharedSender = Arc::new(Mutex::new(sender));
    if let Err(error) = news.follow(cameras, &sender) {
        return send_failed("the camera list", error);
    }
    let _unfollow = Unfollow {
        news,
        sender: Arc::clone(&sender),
    };

    // Declared after the sender, so it is dropped (the camera let go) first on every return.
    let mut running: Option<Running> = None;
    let sequence = Arc::new(AtomicU64::new(0));
    loop {
        let frame = match connection.recv(None) {
            Ok(frame) => frame,
            Err(TransportError::Timeout) => continue,
            Err(TransportError::Closed) => return CameraEnd::Closed,
            Err(error) => return CameraEnd::Failed(format!("the connection failed: {error}")),
        };
        let sent = match decode(&frame).ok().and_then(|e| e.body) {
            Some(Body::CameraOpen(open)) => {
                // A connection that runs a camera has no use for the list.
                news.unfollow(&sender);
                // The camera running before is let go first, so a new size never needs the
                // camera twice.
                running = None;
                let (answer, stream) = open_camera(cameras, &open);
                let sent = send_shared(&sender, answer);
                if let (Ok(()), Some(stream)) = (&sent, stream) {
                    match start_capture(stream, &sender, &sequence) {
                        Ok(started) => running = Some(started),
                        Err(why) => {
                            let failed = Body::CameraError(CameraError { error: why });
                            if let Err(error) = send_shared(&sender, failed) {
                                return send_failed("the error", error);
                            }
                        }
                    }
                }
                sent
            }
            Some(Body::CameraStop(_)) => {
                running = None;
                Ok(())
            }
            Some(Body::CameraStill(still)) => {
                // Read while holding the sender, which the camera's thread holds from sending
                // a picture until it is kept: the newest picture the guest has is the one here.
                let last = {
                    let _sending = lock(&sender);
                    running.as_ref().and_then(|r| lock(&r.last).clone())
                };
                let answer = still_of(cameras, last.as_ref(), &still);
                send_shared(&sender, Body::CameraStillTaken(answer))
            }
            _ => {
                let why = "the guest sent a message the camera port does not take";
                return CameraEnd::Failed(why.into());
            }
        };
        if let Err(error) = sent {
            return send_failed("a message to the guest", error);
        }
    }
}

/// The answer to the guest's `open`, and the camera's stream when it opened.
fn open_camera(
    cameras: &dyn Cameras,
    open: &dsx_protocol::control::CameraOpen,
) -> (Body, Option<Box<dyn CameraStream>>) {
    // Listed again, so a camera blocked since the list does not open.
    let present = listed(cameras);
    let Some(camera) = present.iter().find(|c| c.id == open.id) else {
        let why = format!(
            "the camera {:?} is not there or the user has blocked it in the computer's \
             privacy settings",
            open.id
        );
        return (refused(why), None);
    };
    let Some((mode, fps)) = choose_mode(&camera.modes, open.width, open.height, open.fps) else {
        return (refused(format!("{} has no mode to run", camera.name)), None);
    };
    match cameras.open(&camera.id, mode, fps) {
        Ok(stream) => {
            let opened = Body::CameraOpened(CameraOpened {
                ok: true,
                error: String::new(),
                width: mode.width,
                height: mode.height,
                fps,
            });
            (opened, Some(stream))
        }
        Err(why) => (refused(why), None),
    }
}

fn still_of(
    cameras: &dyn Cameras,
    last: Option<&Frame>,
    still: &dsx_protocol::control::CameraStill,
) -> CameraStillTaken {
    let fail = |why: String| CameraStillTaken {
        request_id: still.request_id,
        jpeg: Vec::new(),
        error: why,
    };
    let Some(last) = last else {
        return fail("the camera has no picture yet".into());
    };
    let (width, height) = (still.width, still.height);
    if width == 0 || height == 0 || width > MAX_SIDE || height > MAX_SIDE {
        return fail(format!(
            "a still of {width}x{height} is not one the host makes"
        ));
    }
    // An odd size is made one pixel smaller, as 4:2:0 needs even sides.
    let Some(picture) = scale_nv12(last, width & !1, height & !1) else {
        return fail(format!(
            "a still of {width}x{height} is not one the host makes"
        ));
    };
    let quality = still.quality.clamp(1, 100) as u8;
    match cameras.encode_jpeg(&picture, quality) {
        Ok(jpeg) => CameraStillTaken {
            request_id: still.request_id,
            jpeg,
            error: String::new(),
        },
        Err(why) => fail(why),
    }
}

/// Accepts connections on `listener` until `stop` is set, and runs each on a thread of its
/// own, at most [`MAX_CONNECTIONS`] at once. `log` takes a line for each connection that ends
/// on an error. A listener that fails sleeps until it can accept again
/// ([`dsx_transport::accept_wait::accept_until_stopped`]): for the guest's VM, until the VM changes;
/// otherwise until one of its connections ends.
///
/// The platform's watch ([`Cameras::watch`]) runs as long as this does. Each change it
/// reports wakes one thread of the camera port's, which lists the cameras once and tells the
/// connections that follow them ([`CameraNews`]); with no change, nothing lists the cameras.
/// `guest` is the guest's name, for the lines in `log` that speak of it.
pub fn serve(
    mut listener: Box<dyn Listener>,
    cameras: Arc<dyn Cameras>,
    build: String,
    guest: &str,
    stop: Stop,
    log: Arc<dyn Fn(&str) + Send + Sync>,
) {
    let news = Arc::new(CameraNews::new());
    let _watch = follow_changes(&cameras, &news, guest, &log);
    let running = Arc::new(AtomicUsize::new(0));
    let ended = dsx_transport::accept_wait::accept_until_stopped(
        &mut *listener,
        &stop,
        |error| {
            log(&format!(
                "camera: the camera port took no connection: {error}"
            ))
        },
        |mut connection, hold| {
            if running.load(Ordering::SeqCst) >= MAX_CONNECTIONS {
                log(&format!(
                    "camera: refused a connection; {MAX_CONNECTIONS} are already open"
                ));
                connection.close();
                return;
            }
            running.fetch_add(1, Ordering::SeqCst);
            let (cameras, news, build, counter, log) = (
                Arc::clone(&cameras),
                Arc::clone(&news),
                build.clone(),
                Arc::clone(&running),
                Arc::clone(&log),
            );
            let spawned = thread::Builder::new().name("camera".into()).spawn(move || {
                let _hold = hold;
                let end = serve_connection(connection, cameras.as_ref(), &news, &build);
                if let CameraEnd::Failed(why) = end {
                    log(&format!("camera: a connection ended: {why}"));
                }
                counter.fetch_sub(1, Ordering::SeqCst);
            });
            if spawned.is_err() {
                running.fetch_sub(1, Ordering::SeqCst);
            }
        },
    );
    if let Err(error) = ended {
        log(&format!(
            "camera: the camera port takes no more connections: none is open whose end could \
             give back what it lacks ({error})"
        ));
    }
}

/// Starts the platform's watch of `cameras`, and a thread that waits for its reports and
/// tells `news` of each. Reports that come while one is handled are taken as one. The thread
/// ends when the watch ends, which dropping what this returns does. `None`, with a line in
/// `log`, when the platform cannot watch or the thread cannot start; that line calls the guest
/// `guest`.
pub fn follow_changes(
    cameras: &Arc<dyn Cameras>,
    news: &Arc<CameraNews>,
    guest: &str,
    log: &Arc<dyn Fn(&str) + Send + Sync>,
) -> Option<CameraWatch> {
    let (tx, rx) = mpsc::channel::<()>();
    let tx = Mutex::new(tx);
    let changed: Box<dyn Fn() + Send + Sync> = Box::new(move || {
        let _ = lock(&tx).send(());
    });
    let watch = match cameras.watch(changed) {
        Ok(watch) => watch,
        Err(why) => {
            log(&format!(
                "camera: the cameras cannot be followed, so a camera plugged in later is not \
                 offered until {guest}'s camera service starts again: {why}"
            ));
            return None;
        }
    };
    let (cameras, news) = (Arc::clone(cameras), Arc::clone(news));
    let spawned = thread::Builder::new()
        .name("camera-news".into())
        .spawn(move || {
            // Ends once the watch drops its callback, which holds the only sender.
            while rx.recv().is_ok() {
                while rx.try_recv().is_ok() {}
                news.changed(cameras.as_ref());
            }
        });
    match spawned {
        Ok(_) => Some(watch),
        Err(why) => {
            log(&format!(
                "camera: the thread that follows the cameras did not start: {why}"
            ));
            None
        }
    }
}

/// A frame rate given as a fraction, rounded to whole frames a second; 0 when it is not one.
pub fn frame_rate(numerator: u32, denominator: u32) -> u32 {
    if denominator == 0 {
        return 0;
    }
    ((u64::from(numerator) + u64::from(denominator) / 2) / u64::from(denominator)) as u32
}

/// The argument that makes the host program list the computer's cameras and print them
/// ([`list_text`]), then end. The host program runs itself with it, so the camera stack and
/// the camera drivers load in a process that ends, and into the host program only once an app
/// opens a camera. The links that follow it are cameras whose modes the host program already
/// knows, which the child does not open again.
pub const LIST_ARGUMENT: &str = "--list-cameras";

/// The links given after [`LIST_ARGUMENT`] in `args`; empty when it is not there.
pub fn known_links(args: &[String]) -> Vec<String> {
    args.iter()
        .skip_while(|arg| arg.as_str() != LIST_ARGUMENT)
        .skip(1)
        .cloned()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fr26_both_planes_are_copied_into_one_nv12_picture() {
        // 3x2 with padded rows: luma rows of 8 bytes, one chroma row of 8.
        let luma: Vec<u8> = (0..16).collect();
        let chroma: Vec<u8> = (100..108).collect();
        let frame = pack_nv12(
            3,
            2,
            Plane {
                bytes: &luma,
                bytes_per_row: 8,
            },
            Plane {
                bytes: &chroma,
                bytes_per_row: 8,
            },
            42,
        )
        .unwrap();
        assert_eq!(frame.stride, 4);
        assert_eq!(frame.nv12.len(), 4 * 3);
        assert_eq!(&frame.nv12[..3], &[0, 1, 2]);
        assert_eq!(&frame.nv12[4..7], &[8, 9, 10]);
        assert_eq!(&frame.nv12[8..12], &[100, 101, 102, 103]);
        assert_eq!(frame.timestamp_ns, 42);
    }

    #[test]
    fn fr26_a_plane_shorter_than_its_size_is_refused() {
        let short = [0u8; 4];
        let plane = Plane {
            bytes: &short,
            bytes_per_row: 4,
        };
        assert!(pack_nv12(4, 4, plane, plane, 0).is_none());
    }

    #[test]
    fn fr26_grey_stays_grey_in_rgb() {
        let frame = Frame {
            width: 2,
            height: 2,
            stride: 2,
            nv12: vec![126, 126, 126, 126, 128, 128],
            timestamp_ns: 0,
        };
        let rgb = nv12_to_rgb(&frame);
        assert_eq!(rgb.len(), 12);
        assert!(rgb.iter().all(|v| *v == 128));
    }

    #[test]
    fn fr26_frames_beyond_the_rate_asked_for_are_dropped() {
        assert!(frame_due(33_333_333, 30));
        assert!(frame_due(30_000_000, 30));
        assert!(!frame_due(16_666_666, 30));
        assert!(frame_due(1, 0));
    }
}
