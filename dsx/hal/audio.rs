//! The guest's sound, played on the host: the audio port's streams, the jitter buffer that
//! absorbs late deliveries, and the conversion to the output device's format.
//!
//! The guest's audio HAL opens one connection to the audio port for each output stream. It
//! sends sound in the one format the guest uses (48 kHz, stereo, 16-bit), paced by its own
//! clock, and never waits for the host. The host keeps a short queue of it ([`JitterBuffer`]),
//! so a delivery that comes a little late still plays on time, and the platform's player pulls
//! from that queue at the device's pace through a [`Renderer`], which converts to the device's
//! format. When the queue runs dry the device plays silence; nothing ever waits on the guest.
//!
//! The same port carries the microphone. A connection that opens with AudioInputOpen is an
//! input stream: the host opens the default capture device for as long as the connection is
//! open, and sends what it records to the guest as it comes ([`serve_stream`]). When the host
//! lets no program record, the guest is told why and the stream does not open.
//!
//! The guest sends every output at full scale, whatever the guest's media volume is; the host's
//! volume is the only one applied (each host plays an app's output at that app's volume).
//! Nothing here changes a sample's level, and [`BufferStats::peak`] records how loud the
//! guest's sound arrived.
//!
//! Nothing here names a host operating system API. The platform supplies the devices through
//! [`AudioDevice`].

// Each host's `AudioDevice`: its default output and capture devices.
#[cfg(windows)]
#[path = "audio.mingw.rs"]
pub mod host;
#[cfg(target_os = "linux")]
#[path = "audio.linux.rs"]
pub mod host;
#[cfg(target_os = "macos")]
#[path = "audio.macos.rs"]
pub mod host;

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Mutex, MutexGuard};
use std::thread;
use std::time::Duration;

use dsx_protocol::control::envelope::Body;
use dsx_protocol::control::{
    AudioInputOpen, AudioInputOpened, AudioOutputCommand, AudioOutputOpen, AudioOutputReady,
    AudioPcm, AudioSampleFormat, Envelope, Role,
};
use dsx_protocol::handshake::{host_accept_open, local_hello};
use dsx_protocol::{decode, decode_bytes, encode, encode_parts, with_borrowed};
use dsx_transport::{Bytes, Connection, Listener, Stop, TransportError};

/// The vsock port the guest's audio HAL connects to.
pub const AUDIO_PORT: u32 = 5568;

/// The one rate the guest sends, in frames per second.
pub const SAMPLE_RATE: u32 = 48_000;

/// The one channel count the guest sends (left, right).
pub const CHANNELS: u16 = 2;

/// Bytes in one frame of the guest's format (two 16-bit samples).
pub const BYTES_PER_FRAME: usize = 4;

/// How much sound the host queues before it starts playing, and again after the queue ran
/// dry: 40 ms. The guest sends 20 ms at a time on its own clock, so a delivery may come up to
/// one burst late from the guest's scheduling alone, and the host's own thread may wake one
/// Windows timer tick (15.6 ms) late. 40 ms covers both with a little to spare, and keeps the
/// whole path (the guest's mixer, this queue and the device) near 100 ms, under the point
/// where a click and its sound feel apart.
pub const TARGET_BUFFER_FRAMES: usize = (SAMPLE_RATE as usize) * 40 / 1000;

/// The most the queue holds: twice the target. The guest's clock and the device's drift
/// apart by a few frames a second; when the queue reaches this, the oldest sound goes and the
/// queue is back at the target, so the delay never grows past 80 ms.
pub const MAX_BUFFER_FRAMES: usize = TARGET_BUFFER_FRAMES * 2;

/// The largest AudioPcm the host takes, in frames: one second. The guest sends 20 ms.
pub const MAX_PCM_FRAMES: usize = SAMPLE_RATE as usize;

/// How long the host waits for the guest's Hello and its AudioOutputOpen.
pub const OPEN_TIMEOUT: Duration = Duration::from_secs(5);

/// What happened to the sound of one stream, for the log.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct BufferStats {
    /// Frames of silence played because the queue was empty while the stream played.
    pub underrun_frames: u64,
    /// Frames dropped because the queue was full.
    pub dropped_frames: u64,
    /// Frames of silence put in for frames the guest skipped (its own underruns).
    pub gap_frames: u64,
    /// Frames the guest sent.
    pub received_frames: u64,
    /// The largest magnitude of any sample the guest sent, out of 32768. The guest sends at
    /// full scale whatever the guest's media volume is, so this is how loud the app itself
    /// played: the host's own volume is the only one applied after it.
    pub peak: u16,
}

/// A stretch of one stream's queued sound: the guest's own bytes, where they came (in memory
/// both sides map, when the connection has some), or silence for frames the guest skipped.
#[derive(Debug)]
enum Stretch {
    /// Whole frames of little-endian 16-bit stereo, of which those from `at` (a byte offset)
    /// are still to play.
    Sound { bytes: Bytes, at: usize },
    /// So many frames of silence.
    Silence(usize),
}

impl Stretch {
    fn frames(&self) -> usize {
        match self {
            Stretch::Sound { bytes, at } => (bytes.len() - at) / BYTES_PER_FRAME,
            Stretch::Silence(frames) => *frames,
        }
    }
}

/// The host's queue of one stream's sound, in the guest's format.
///
/// Sound goes in at the guest's pace ([`JitterBuffer::push_bytes`]) and comes out at the
/// device's ([`JitterBuffer::pull`], or frame by frame for a [`Renderer`]). It starts playing
/// once it holds [`JitterBuffer::target`] frames, and after it runs dry it waits to hold that
/// many again, so one late delivery costs one short silence instead of a crackle on every burst
/// after it.
///
/// The queue keeps the guest's bytes as they came, not a copy of them: each sample is read once,
/// when the device's sound is made from it.
#[derive(Debug)]
pub struct JitterBuffer {
    stretches: VecDeque<Stretch>,
    /// The frames queued.
    queued: usize,
    target_frames: usize,
    max_frames: usize,
    /// Whether the stream was started and not paused or put in standby.
    playing: bool,
    /// Whether the queue reached the target since it last ran dry.
    primed: bool,
    /// The position of the frame after the last one received, once one was.
    next_position: Option<u64>,
    /// The frames of the device's current pull still to come from the queue, and those after
    /// them that are silence.
    pulling: (usize, usize),
    stats: BufferStats,
}

impl Default for JitterBuffer {
    fn default() -> Self {
        JitterBuffer::new(TARGET_BUFFER_FRAMES, MAX_BUFFER_FRAMES)
    }
}

impl JitterBuffer {
    /// A queue that starts playing at `target_frames` and holds at most `max_frames`
    /// (at least the target).
    pub fn new(target_frames: usize, max_frames: usize) -> JitterBuffer {
        JitterBuffer {
            stretches: VecDeque::new(),
            queued: 0,
            target_frames,
            max_frames: max_frames.max(target_frames),
            playing: false,
            primed: false,
            next_position: None,
            pulling: (0, 0),
            stats: BufferStats::default(),
        }
    }

    /// The frames queued before playing starts.
    pub fn target(&self) -> usize {
        self.target_frames
    }

    /// The frames queued now.
    pub fn buffered_frames(&self) -> usize {
        self.queued
    }

    /// What happened so far.
    pub fn stats(&self) -> BufferStats {
        self.stats
    }

    /// Whether the stream plays (started, and not paused or in standby).
    pub fn is_playing(&self) -> bool {
        self.playing
    }

    /// Queues a copy of `pcm`, as [`JitterBuffer::push_bytes`] queues bytes.
    pub fn push(&mut self, position: u64, pcm: &[u8]) -> bool {
        self.push_bytes(position, Bytes::copy_from_slice(pcm))
    }

    /// Queues the frames of `pcm` (whole frames of little-endian 16-bit stereo), which start
    /// at `position` in the stream, keeping the bytes themselves. Frames the guest skipped
    /// since the last push become silence; frames it sends again are dropped. Returns false,
    /// queuing nothing, when `pcm` is not whole frames.
    pub fn push_bytes(&mut self, position: u64, pcm: Bytes) -> bool {
        if pcm.len() % BYTES_PER_FRAME != 0 {
            return false;
        }
        let frames = pcm.len() / BYTES_PER_FRAME;
        let mut skip = 0usize;
        if let Some(next) = self.next_position {
            if position > next {
                // The guest skipped frames: keep the timeline with silence, but never more
                // than the queue can hold.
                let gap = ((position - next) as usize).min(self.max_frames);
                self.stretches.push_back(Stretch::Silence(gap));
                self.queued += gap;
                self.stats.gap_frames += gap as u64;
            } else if position < next {
                // Frames already queued, sent again.
                skip = ((next - position) as usize).min(frames);
            }
        }
        self.stats.received_frames += frames as u64;
        let end = position + frames as u64;
        self.next_position = Some(self.next_position.map_or(end, |next| next.max(end)));
        let at = skip * BYTES_PER_FRAME;
        let mut peak = self.stats.peak;
        for sample in pcm[at..].chunks_exact(2) {
            peak = peak.max(i16::from_le_bytes([sample[0], sample[1]]).unsigned_abs());
        }
        self.stats.peak = peak;
        if at < pcm.len() {
            self.queued += frames - skip;
            self.stretches.push_back(Stretch::Sound { bytes: pcm, at });
        }
        if self.queued > self.max_frames {
            let drop = self.queued - self.target_frames;
            self.drop_frames(drop);
            self.stats.dropped_frames += drop as u64;
        }
        if self.queued >= self.target_frames {
            self.primed = true;
        }
        true
    }

    /// Drops the oldest `count` frames; the bytes of a stretch go once none of it is left.
    fn drop_frames(&mut self, mut count: usize) {
        while count > 0 {
            let Some(first) = self.stretches.front_mut() else {
                break;
            };
            let frames = first.frames();
            if frames <= count {
                count -= frames;
                self.queued -= frames;
                self.stretches.pop_front();
                continue;
            }
            match first {
                Stretch::Sound { at, .. } => *at += count * BYTES_PER_FRAME,
                Stretch::Silence(left) => *left -= count,
            }
            self.queued -= count;
            count = 0;
        }
    }

    /// The oldest queued frame, taken from the queue.
    fn take_frame(&mut self) -> [i16; 2] {
        loop {
            let Some(first) = self.stretches.front_mut() else {
                return [0; 2];
            };
            let frame = match first {
                Stretch::Silence(0) => None,
                Stretch::Silence(left) => {
                    *left -= 1;
                    Some([0; 2])
                }
                Stretch::Sound { bytes, at } if *at + BYTES_PER_FRAME <= bytes.len() => {
                    let b = &bytes[*at..*at + BYTES_PER_FRAME];
                    *at += BYTES_PER_FRAME;
                    Some([
                        i16::from_le_bytes([b[0], b[1]]),
                        i16::from_le_bytes([b[2], b[3]]),
                    ])
                }
                Stretch::Sound { .. } => None,
            };
            if first.frames() == 0 {
                self.stretches.pop_front();
            }
            if let Some(frame) = frame {
                self.queued -= 1;
                return frame;
            }
        }
    }

    /// Starts a pull of `wanted` frames, which [`JitterBuffer::next_frame`] then gives one by
    /// one: as many as the queue holds come from it, and the rest are silence. Whatever the
    /// queue cannot give is counted as an underrun once, here, and the queue waits for the
    /// target again.
    fn start_pull(&mut self, wanted: usize) {
        if !self.playing || !self.primed {
            self.pulling = (0, wanted);
            return;
        }
        let have = self.queued.min(wanted);
        self.pulling = (have, wanted - have);
        if have < wanted {
            self.stats.underrun_frames += (wanted - have) as u64;
            self.primed = false;
        }
    }

    /// The next frame of the pull [`JitterBuffer::start_pull`] started.
    fn next_frame(&mut self) -> [i16; 2] {
        match self.pulling {
            (0, silent) => {
                self.pulling.1 = silent.saturating_sub(1);
                [0; 2]
            }
            (from_queue, _) => {
                self.pulling.0 = from_queue - 1;
                self.take_frame()
            }
        }
    }

    /// Fills `out` (interleaved stereo) with the next frames to play. Whatever the queue
    /// cannot give is silence; this never waits.
    pub fn pull(&mut self, out: &mut [i16]) {
        self.start_pull(out.len() / CHANNELS as usize);
        for frame in out.chunks_exact_mut(CHANNELS as usize) {
            frame.copy_from_slice(&self.next_frame());
        }
    }

    /// Plays what is queued and what comes.
    pub fn start(&mut self) {
        self.playing = true;
    }

    /// Keeps what is queued but plays nothing.
    pub fn pause(&mut self) {
        self.playing = false;
    }

    /// Drops what is queued. The next push starts a new timeline.
    pub fn flush(&mut self) {
        self.stretches.clear();
        self.queued = 0;
        self.pulling = (0, 0);
        self.primed = false;
        self.next_position = None;
    }

    /// Drops what is queued and plays nothing.
    pub fn standby(&mut self) {
        self.flush();
        self.playing = false;
    }
}

/// A [`JitterBuffer`] shared between the thread that receives the stream and the device's.
#[derive(Debug, Clone, Default)]
pub struct SharedBuffer(Arc<Mutex<JitterBuffer>>);

impl SharedBuffer {
    pub fn new(buffer: JitterBuffer) -> SharedBuffer {
        SharedBuffer(Arc::new(Mutex::new(buffer)))
    }

    /// The queue. A thread that panicked while holding it left it usable.
    pub fn lock(&self) -> MutexGuard<'_, JitterBuffer> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// How the device takes each sample.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SampleType {
    /// 32-bit float, -1.0 to 1.0.
    F32,
    /// Signed 16-bit.
    I16,
}

/// The format the output device plays, which the [`Renderer`] converts to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeviceFormat {
    pub sample_rate: u32,
    pub channels: u16,
    pub sample: SampleType,
}

impl DeviceFormat {
    /// Bytes in one frame.
    pub fn bytes_per_frame(&self) -> usize {
        self.channels as usize
            * match self.sample {
                SampleType::F32 => 4,
                SampleType::I16 => 2,
            }
    }
}

/// Converts the guest's stereo 16-bit 48 kHz sound into the device's format as the device
/// asks for it: to its rate (linear interpolation), its channels (left and right go to the
/// first two, a single channel gets their mean, any others are silent) and its sample type.
/// It reads the guest's samples where the queue keeps them and writes the device's straight
/// into the device's buffer, so the sound is copied nowhere between them.
#[derive(Debug)]
pub struct Renderer {
    format: DeviceFormat,
    source: SharedBuffer,
    /// The source frames being interpolated between, as left, right.
    previous: [i16; 2],
    next: [i16; 2],
    /// How far the output is from `previous` toward `next`, in units of 1/device rate.
    phase: u64,
    /// The frames of the current pull from the queue still to be used.
    pull_left: usize,
}

/// Frames the renderer takes from the queue at a time: 5 ms.
const PULL_FRAMES: usize = (SAMPLE_RATE as usize) / 200;

impl Renderer {
    /// A renderer for `format` playing what `source` holds. Fails for a format it cannot
    /// play: no channels or no rate.
    pub fn new(format: DeviceFormat, source: SharedBuffer) -> Result<Renderer, String> {
        if format.channels == 0 || format.sample_rate == 0 {
            return Err(format!(
                "the output device's format has {} channels at {} Hz, which cannot be played",
                format.channels, format.sample_rate
            ));
        }
        Ok(Renderer {
            format,
            source,
            previous: [0; 2],
            next: [0; 2],
            phase: 0,
            pull_left: 0,
        })
    }

    /// The device format this renders.
    pub fn format(&self) -> DeviceFormat {
        self.format
    }

    fn next_source_frame(pull_left: &mut usize, queue: &mut JitterBuffer) -> [i16; 2] {
        if *pull_left == 0 {
            // In pieces no larger than a few milliseconds, so the queue does not lose its
            // margin all at once.
            queue.start_pull(PULL_FRAMES);
            *pull_left = PULL_FRAMES;
        }
        *pull_left -= 1;
        queue.next_frame()
    }

    /// Fills `out` with whole frames of the device's format. Bytes past the last whole frame
    /// are left as they are.
    pub fn render(&mut self, out: &mut [u8]) {
        let frame_bytes = self.format.bytes_per_frame();
        let rate = self.format.sample_rate as u64;
        let source = self.source.clone();
        let mut queue = source.lock();
        for frame in out.chunks_exact_mut(frame_bytes) {
            let [left, right] = if self.phase == 0 {
                self.previous.map(f32::from)
            } else {
                let t = self.phase as f32 / rate as f32;
                [0, 1].map(|c| {
                    let a = f32::from(self.previous[c]);
                    let b = f32::from(self.next[c]);
                    a + (b - a) * t
                })
            };
            self.write_frame(frame, left, right);
            self.phase += SAMPLE_RATE as u64;
            while self.phase >= rate {
                self.phase -= rate;
                self.previous = self.next;
                self.next = Self::next_source_frame(&mut self.pull_left, &mut queue);
            }
        }
    }

    fn write_frame(&self, frame: &mut [u8], left: f32, right: f32) {
        let channels = self.format.channels as usize;
        for channel in 0..channels {
            let value = match (channels, channel) {
                (1, _) => (left + right) / 2.0,
                (_, 0) => left,
                (_, 1) => right,
                _ => 0.0,
            };
            match self.format.sample {
                SampleType::F32 => {
                    let v = (value / 32768.0).to_le_bytes();
                    frame[channel * 4..channel * 4 + 4].copy_from_slice(&v);
                }
                SampleType::I16 => {
                    let v = (value.round().clamp(-32768.0, 32767.0) as i16).to_le_bytes();
                    frame[channel * 2..channel * 2 + 2].copy_from_slice(&v);
                }
            }
        }
    }
}

/// One stream playing on the output device. Dropping it stops the playback and lets the
/// device go idle.
pub trait Playback: Send {
    /// The device's own delay, in frames at the guest's rate, when known.
    fn device_frames(&self) -> u32 {
        0
    }
}

/// Takes what the capture device records: whole frames of the guest's format (48 kHz, stereo,
/// little-endian 16-bit). It runs on the device's thread and never waits.
pub type CaptureSink = Box<dyn FnMut(&[u8]) + Send>;

/// One stream recording from the capture device. Dropping it stops the recording and closes
/// the device.
pub trait Recording: Send {
    /// The device's own delay, in frames at the guest's rate, when known.
    fn device_frames(&self) -> u32 {
        0
    }
}

/// The host's output and capture devices.
pub trait AudioDevice: Send + Sync {
    /// Starts playing what `source` holds on the user's default output device, following it
    /// when the user picks another. `name` names the stream in the log.
    fn play(&self, name: &str, source: SharedBuffer) -> Result<Box<dyn Playback>, String>;

    /// Opens the user's default capture device and hands what it records to `sink` until the
    /// returned recording is dropped. Fails, with the reason in words, when the host lets no
    /// program record (the user turned the microphone off in the privacy settings) or has no
    /// capture device.
    fn record(&self, name: &str, sink: CaptureSink) -> Result<Box<dyn Recording>, String> {
        let _ = (name, sink);
        Err("this host has no capture device".into())
    }
}

/// How one stream on the audio port ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StreamEnd {
    /// The stream's name, as the guest gave it.
    pub name: String,
    pub stats: BufferStats,
    /// Why it ended, in words for the log.
    pub reason: String,
}

fn refuse_format(sample_rate: u32, channel_count: u32, format: i32) -> Option<String> {
    if sample_rate != SAMPLE_RATE
        || channel_count != u32::from(CHANNELS)
        || format != AudioSampleFormat::S16le as i32
    {
        return Some(format!(
            "the guest asked for {sample_rate} Hz, {channel_count} channels, sample format \
             {format}; the host takes only {SAMPLE_RATE} Hz, {CHANNELS} channels, 16-bit"
        ));
    }
    None
}

fn stream_name(name: &str) -> String {
    if name.is_empty() {
        "unnamed".to_string()
    } else {
        name.chars().take(64).collect()
    }
}

/// Serves one connection on the audio port until the guest closes it: the handshake, then
/// either an output stream (its format, its sound and its state) or an input stream (its
/// format, then the capture device's sound sent back). What the guest sends never makes
/// this wait or panic: a bad message ends this stream, and nothing else. `log` takes lines
/// for the host's log.
pub fn serve_stream(
    connection: &mut dyn Connection,
    device: &dyn AudioDevice,
    build: &str,
    log: &dyn Fn(&str),
) -> Result<StreamEnd, String> {
    let local = local_hello(Role::Host, build);
    host_accept_open(connection, &local, Role::GuestAudio, OPEN_TIMEOUT)
        .map_err(|e| format!("audio stream refused: {e}"))?;
    match connection.recv(Some(OPEN_TIMEOUT)).map(|f| decode(&f)) {
        Ok(Ok(Envelope {
            body: Some(Body::AudioOutputOpen(open)),
        })) => serve_output(connection, open, device, log),
        Ok(Ok(Envelope {
            body: Some(Body::AudioInputOpen(open)),
        })) => serve_input(connection, open, device, log),
        Ok(_) => {
            connection.close();
            Err("the audio stream did not start with its format".into())
        }
        Err(e) => Err(format!("the audio stream ended before its format: {e}")),
    }
}

/// How long the input stream waits for the capture device before it looks at the connection.
const INPUT_POLL: Duration = Duration::from_millis(10);

/// The recorded pieces the host holds while the connection does not take them: about half a
/// second of the 10 ms pieces a shared-mode device delivers. Past this the newest is dropped,
/// so the capture device never waits.
const INPUT_QUEUE: usize = 50;

/// An input stream: opens the capture device for as long as the connection is open, and
/// sends each piece it records to the guest. A device that does not open is the guest's
/// error to report: the host says why in AudioInputOpened, closes the connection and goes on.
fn serve_input(
    connection: &mut dyn Connection,
    open: AudioInputOpen,
    device: &dyn AudioDevice,
    log: &dyn Fn(&str),
) -> Result<StreamEnd, String> {
    if let Some(why) = refuse_format(open.sample_rate, open.channel_count, open.format) {
        connection.close();
        return Err(why);
    }
    let name = stream_name(&open.name);
    // Where the connection has memory both sides map, the capture device's thread writes each
    // piece straight into it.
    if connection.shared_memory().is_some() {
        if let Some(sender) = connection.try_clone_sender() {
            return serve_input_shared(connection, sender, name, device, log);
        }
    }
    let (tx, rx) = mpsc::sync_channel::<Vec<u8>>(INPUT_QUEUE);
    let dropped = Arc::new(AtomicU64::new(0));
    let sink: CaptureSink = {
        let dropped = Arc::clone(&dropped);
        Box::new(move |pcm: &[u8]| {
            let whole = pcm.len() / BYTES_PER_FRAME * BYTES_PER_FRAME;
            if whole == 0 {
                return;
            }
            if tx.try_send(pcm[..whole].to_vec()).is_err() {
                dropped.fetch_add((whole / BYTES_PER_FRAME) as u64, Ordering::Relaxed);
            }
        })
    };
    let recording = match device.record(&name, sink) {
        Ok(recording) => recording,
        Err(why) => {
            let _ = connection.send(&encode(&Envelope {
                body: Some(Body::AudioInputOpened(AudioInputOpened {
                    error: why.clone(),
                    device_frames: 0,
                })),
            }));
            connection.close();
            return Err(format!("audio input {name} did not open: {why}"));
        }
    };
    let device_frames = recording.device_frames();
    connection
        .send(&encode(&Envelope {
            body: Some(Body::AudioInputOpened(AudioInputOpened {
                error: String::new(),
                device_frames,
            })),
        }))
        .map_err(|e| format!("audio input {name}: {e}"))?;
    log(&format!("audio input {name} opened"));
    let mut position = 0u64;
    let mut stats = BufferStats::default();
    let reason = 'serve: loop {
        let mut pieces = Vec::new();
        match rx.recv_timeout(INPUT_POLL) {
            Ok(piece) => pieces.push(piece),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                break "the capture device stopped".to_string()
            }
        }
        pieces.extend(rx.try_iter());
        for data in pieces {
            let frames = (data.len() / BYTES_PER_FRAME) as u64;
            let pcm = AudioPcm {
                position,
                data: data.into(),
            };
            if let Err(e) = connection.send(&encode(&Envelope {
                body: Some(Body::AudioPcm(pcm)),
            })) {
                break 'serve e.to_string();
            }
            position += frames;
            stats.received_frames += frames;
        }
        // The guest sends nothing more on an input stream; this only notices it closing.
        match connection.recv(Some(Duration::from_millis(1))) {
            Ok(frame) => match decode(&frame) {
                Ok(Envelope { body: Some(other) }) => log(&format!(
                    "audio input {name}: ignored a message that is not for an input stream ({})",
                    body_name(&other)
                )),
                Ok(Envelope { body: None }) => {}
                Err(e) => break e.to_string(),
            },
            Err(TransportError::Timeout) => {}
            Err(TransportError::Closed) => break "the guest closed it".to_string(),
            Err(e) => break e.to_string(),
        }
    };
    // The capture device closes before the connection does, so it is open only while the
    // guest's stream is.
    drop(recording);
    connection.close();
    // What was recorded and not yet sent when the stream ended.
    let unsent: usize = rx
        .try_iter()
        .map(|piece| piece.len() / BYTES_PER_FRAME)
        .sum();
    stats.dropped_frames = dropped.load(Ordering::Relaxed) + unsent as u64;
    log(&format!(
        "audio input {name} closed ({reason}): {} frames sent, {} dropped, device delay \
         {device_frames} frames",
        stats.received_frames, stats.dropped_frames
    ));
    Ok(StreamEnd {
        name,
        stats,
        reason,
    })
}

/// An input stream whose connection has memory both sides map: the capture device's thread
/// encodes each piece it records around the device's own buffer and writes it from there into
/// that memory, so the sound is copied once on its way to the guest, and nothing on the host
/// queues it. A piece the guest has no room for is dropped, so the device never waits. This
/// thread sleeps on the connection until the guest closes it, or until the device stops, which
/// closes it.
fn serve_input_shared(
    connection: &mut dyn Connection,
    mut sender: Box<dyn dsx_transport::FrameSender>,
    name: String,
    device: &dyn AudioDevice,
    log: &dyn Fn(&str),
) -> Result<StreamEnd, String> {
    /// Ends the wait for the guest once the capture device has stopped and dropped its sink.
    struct Stopped(
        Option<dsx_transport::Closer>,
        Arc<std::sync::atomic::AtomicBool>,
    );
    impl Drop for Stopped {
        fn drop(&mut self) {
            self.1.store(true, Ordering::SeqCst);
            if let Some(closer) = self.0.take() {
                closer.close();
            }
        }
    }
    let opened = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let stopped = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let sent = Arc::new(AtomicU64::new(0));
    let dropped = Arc::new(AtomicU64::new(0));
    let closer = connection.closer().ok();
    let sink: CaptureSink = {
        let (opened, sent, dropped) =
            (Arc::clone(&opened), Arc::clone(&sent), Arc::clone(&dropped));
        let watch = Stopped(closer, Arc::clone(&stopped));
        let mut position = 0u64;
        Box::new(move |pcm: &[u8]| {
            let _ = &watch;
            let whole = pcm.len() / BYTES_PER_FRAME * BYTES_PER_FRAME;
            let frames = (whole / BYTES_PER_FRAME) as u64;
            // Before the guest heard the stream opened, a piece would come before that answer.
            if frames == 0 || !opened.load(Ordering::SeqCst) {
                dropped.fetch_add(frames, Ordering::Relaxed);
                return;
            }
            let went = with_borrowed(&pcm[..whole], |data| {
                let parts = encode_parts(&Envelope {
                    body: Some(Body::AudioPcm(AudioPcm { position, data })),
                });
                sender.try_send_parts(&parts.slices())
            });
            match went {
                Ok(true) => {
                    position += frames;
                    sent.fetch_add(frames, Ordering::Relaxed);
                }
                // The guest has no room: the piece goes, and the device goes on.
                Ok(false) | Err(_) => {
                    dropped.fetch_add(frames, Ordering::Relaxed);
                }
            }
        })
    };
    let recording = match device.record(&name, sink) {
        Ok(recording) => recording,
        Err(why) => {
            let _ = connection.send(&encode(&Envelope {
                body: Some(Body::AudioInputOpened(AudioInputOpened {
                    error: why.clone(),
                    device_frames: 0,
                })),
            }));
            connection.close();
            return Err(format!("audio input {name} did not open: {why}"));
        }
    };
    let device_frames = recording.device_frames();
    connection
        .send(&encode(&Envelope {
            body: Some(Body::AudioInputOpened(AudioInputOpened {
                error: String::new(),
                device_frames,
            })),
        }))
        .map_err(|e| format!("audio input {name}: {e}"))?;
    opened.store(true, Ordering::SeqCst);
    log(&format!("audio input {name} opened"));
    // The guest sends nothing more on an input stream; this only hears it close.
    let reason = loop {
        match connection.recv(None) {
            Ok(frame) => match decode(&frame) {
                Ok(Envelope { body: Some(other) }) => log(&format!(
                    "audio input {name}: ignored a message that is not for an input stream ({})",
                    body_name(&other)
                )),
                Ok(Envelope { body: None }) => {}
                Err(e) => break e.to_string(),
            },
            Err(TransportError::Timeout) => {}
            Err(TransportError::Closed) if stopped.load(Ordering::SeqCst) => {
                break "the capture device stopped".to_string()
            }
            Err(TransportError::Closed) => break "the guest closed it".to_string(),
            Err(e) => break e.to_string(),
        }
    };
    drop(recording);
    connection.close();
    let stats = BufferStats {
        received_frames: sent.load(Ordering::Relaxed),
        dropped_frames: dropped.load(Ordering::Relaxed),
        ..BufferStats::default()
    };
    log(&format!(
        "audio input {name} closed ({reason}): {} frames sent, {} dropped, device delay \
         {device_frames} frames",
        stats.received_frames, stats.dropped_frames
    ));
    Ok(StreamEnd {
        name,
        stats,
        reason,
    })
}

/// An output stream: plays what the guest sends while it is started.
fn serve_output(
    connection: &mut dyn Connection,
    open: AudioOutputOpen,
    device: &dyn AudioDevice,
    log: &dyn Fn(&str),
) -> Result<StreamEnd, String> {
    if let Some(why) = refuse_format(open.sample_rate, open.channel_count, open.format) {
        connection.close();
        return Err(why);
    }
    let name = stream_name(&open.name);
    let source = SharedBuffer::default();
    let mut playback: Option<Box<dyn Playback>> = None;
    let mut device_frames = 0;
    // The frames received when the stream last went idle, so each idle is logged once.
    let mut logged_frames = 0u64;
    let ready = AudioOutputReady {
        buffered_frames: TARGET_BUFFER_FRAMES as u32,
        device_frames,
    };
    connection
        .send(&encode(&Envelope {
            body: Some(Body::AudioOutputReady(ready)),
        }))
        .map_err(|e| format!("audio stream {name}: {e}"))?;
    log(&format!("audio stream {name} opened"));
    let reason = loop {
        // The sound stays where it came: in the memory both sides map, when the connection
        // has some, until the device has played it.
        let frame = match connection.recv_bytes(None) {
            Ok(frame) => frame,
            Err(TransportError::Timeout) => continue,
            Err(TransportError::Closed) => break "the guest closed it".to_string(),
            Err(e) => break e.to_string(),
        };
        let body = match decode_bytes(frame) {
            Ok(Envelope { body: Some(body) }) => body,
            Ok(Envelope { body: None }) => continue,
            Err(e) => break e.to_string(),
        };
        match body {
            Body::AudioPcm(pcm) => {
                if pcm.data.len() > MAX_PCM_FRAMES * BYTES_PER_FRAME {
                    break format!("a piece of {} bytes is too large", pcm.data.len());
                }
                if !source.lock().push_bytes(pcm.position, pcm.data.clone()) {
                    break format!("a piece of {} bytes is not whole frames", pcm.data.len());
                }
            }
            Body::AudioOutputControl(control) => {
                match AudioOutputCommand::try_from(control.command) {
                    Ok(AudioOutputCommand::Start) => {
                        source.lock().start();
                        if playback.is_none() {
                            match device.play(&name, source.clone()) {
                                Ok(p) => {
                                    device_frames = p.device_frames();
                                    playback = Some(p);
                                }
                                // The stream goes on, unheard, so the guest is never held up.
                                Err(e) => log(&format!("audio stream {name}: {e}")),
                            }
                        }
                    }
                    Ok(AudioOutputCommand::Pause) => source.lock().pause(),
                    Ok(AudioOutputCommand::Flush) => source.lock().flush(),
                    Ok(AudioOutputCommand::Standby) => {
                        let stats = {
                            let mut source = source.lock();
                            source.standby();
                            source.stats()
                        };
                        // The device goes idle until the next start.
                        playback = None;
                        // Once for each stretch of sound, whether or not a device played it.
                        if stats.received_frames > logged_frames {
                            logged_frames = stats.received_frames;
                            log(&format!(
                                "audio stream {name} is idle: {} frames received, peak {}",
                                stats.received_frames, stats.peak
                            ));
                        }
                    }
                    _ => log(&format!(
                        "audio stream {name}: unknown command {}",
                        control.command
                    )),
                }
            }
            other => log(&format!(
                "audio stream {name}: ignored a message that is not for the audio port ({})",
                body_name(&other)
            )),
        }
    };
    drop(playback);
    connection.close();
    let stats = source.lock().stats();
    log(&format!(
        "audio stream {name} closed ({reason}): {} frames received, peak {}, {} frames of \
         underrun, {} dropped, {} skipped by the guest, device delay {device_frames} frames",
        stats.received_frames,
        stats.peak,
        stats.underrun_frames,
        stats.dropped_frames,
        stats.gap_frames
    ));
    Ok(StreamEnd {
        name,
        stats,
        reason,
    })
}

fn body_name(body: &Body) -> &'static str {
    match body {
        Body::Hello(_) => "Hello",
        Body::AudioOutputOpen(_) => "AudioOutputOpen",
        Body::AudioOutputReady(_) => "AudioOutputReady",
        Body::AudioInputOpen(_) => "AudioInputOpen",
        Body::AudioPcm(_) => "AudioPcm",
        Body::AudioOutputControl(_) => "AudioOutputControl",
        _ => "another message",
    }
}

/// The streams that may play at once. Each one costs a thread, and a device stream while it
/// plays. The guest opens its shared output, one output for each app with a window (eight)
/// and the microphone's input; more is a misbehaving process in the guest.
pub const MAX_STREAMS: usize = 16;

/// Serves the audio port until `stop` is set: each connection is a stream, served on a
/// thread of its own by [`serve_stream`], so the platform's mixer sums them. A connection
/// past [`MAX_STREAMS`] is closed at once, and the streams already playing go on. A listener
/// that fails sleeps until it can accept again ([`dsx_transport::accept_wait::accept_until_stopped`]): for the
/// guest's VM, until the VM changes; otherwise until one of its streams ends.
pub fn serve_port(
    listener: &mut dyn Listener,
    device: Arc<dyn AudioDevice>,
    build: &str,
    stop: &Stop,
    log: Arc<dyn Fn(&str) + Send + Sync>,
) {
    let active = Arc::new(AtomicUsize::new(0));
    let ended = dsx_transport::accept_wait::accept_until_stopped(
        listener,
        stop,
        |e| log(&format!("audio port: {e}")),
        |mut connection, hold| {
            if active.load(Ordering::SeqCst) >= MAX_STREAMS {
                log(&format!(
                    "audio port: refused a stream, {MAX_STREAMS} already play"
                ));
                connection.close();
                return;
            }
            active.fetch_add(1, Ordering::SeqCst);
            let device = Arc::clone(&device);
            let stream_log = Arc::clone(&log);
            let stream_active = Arc::clone(&active);
            let build = build.to_string();
            let spawned = thread::Builder::new()
                .name("audio-stream".into())
                .spawn(move || {
                    // Dropped after the connection, which gives back what it held first.
                    let _hold = hold;
                    let mut connection = connection;
                    if let Err(e) =
                        serve_stream(connection.as_mut(), &*device, &build, &*stream_log)
                    {
                        stream_log(&e);
                    }
                    stream_active.fetch_sub(1, Ordering::SeqCst);
                });
            if let Err(e) = spawned {
                // The connection went with the closure; the guest connects again.
                active.fetch_sub(1, Ordering::SeqCst);
                log(&format!("audio port: no thread for a stream: {e}"));
            }
        },
    );
    if let Err(e) = ended {
        log(&format!(
            "audio port: takes no more streams: none is open whose end could give back what it \
             lacks ({e})"
        ));
    }
}
