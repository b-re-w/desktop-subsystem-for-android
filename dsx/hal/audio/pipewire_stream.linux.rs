//! The guest's outputs and its microphone as streams of PipeWire's own API, with no other sound
//! server's protocol between.
//!
//! Each output plays as its app, with the app's name and icon in the desktop's sound mixer, at
//! the volume the guest gives the app, and hears the user's own changes of its volume and mute
//! there ([`AppVolumes::host_changed`]). The guest sends every output at full scale, so the
//! stream's volume is the only one its sound has. No device is named, so a stream goes to the
//! user's default device and follows it.
//!
//! PipeWire asks for sound, and gives what was recorded, on the stream's own loop
//! (`pw_thread_loop`), which renders and takes it there. The stream's thread sleeps until
//! something else happens: what the output plays changes, the server goes away or the stream
//! stops. Nothing wakes it on a timer.
//!
//! Whether PipeWire has the user's sound it says itself: its registry lists every node it has, and
//! the answer to a `sync` sent after that says the list is whole. One that carries only the
//! screen has no output device in it, nor has a computer without one. A device that comes later
//! is told of in the same way: the session manager joins the stream with it, or, where it refused
//! the stream for want of one, the stream is opened again then.
//!
//! The library (`libpipewire-0.3.so.0`) is loaded when the first stream opens. A computer
//! without it, or whose PipeWire takes no stream, is one [`super::pulse_stream`] serves.

use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::path::PathBuf;
use std::sync::atomic::{AtomicPtr, AtomicU32, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::thread::{self, JoinHandle};

use crate::app_audio::{same_volume, AppStream, AppVolumes};
use crate::audio::{CaptureSink, Playback, Recording, Renderer, SpeakerLayout};

use super::pulse_stream::properties;
use super::{open_library, symbol, MixerNames, CHANNELS, CHUNK_FRAMES, FRAME_BYTES, RATE};

/// `PW_ID_ANY`: the session manager picks the device.
const ANY: u32 = u32::MAX;
/// `PW_DIRECTION_INPUT`, `PW_DIRECTION_OUTPUT`.
const INPUT: c_int = 0;
const OUTPUT: c_int = 1;
/// `PW_STREAM_FLAG_AUTOCONNECT | PW_STREAM_FLAG_MAP_BUFFERS`.
const FLAGS: c_int = 1 | 1 << 2;
/// The states of a stream (`enum pw_stream_state`).
const ERROR: c_int = -1;
const UNCONNECTED: c_int = 0;
const PAUSED: c_int = 2;
const STREAMING: c_int = 3;
/// `SPA_PROP_mute`, `SPA_PROP_channelVolumes`.
const MUTE: u32 = 0x10004;
const CHANNEL_VOLUMES: u32 = 0x10008;

/// `struct pw_buffer`, up to `requested`.
#[repr(C)]
struct Buffer {
    buffer: *mut SpaBuffer,
    user_data: *mut c_void,
    size: u64,
    requested: u64,
}

/// `struct spa_buffer`.
#[repr(C)]
struct SpaBuffer {
    metas: u32,
    datas: u32,
    meta: *mut c_void,
    data: *mut Data,
}

/// `struct spa_data`.
#[repr(C)]
struct Data {
    kind: u32,
    flags: u32,
    fd: i64,
    offset: u32,
    size: u32,
    data: *mut c_void,
    chunk: *mut Chunk,
}

/// `struct spa_chunk`.
#[repr(C)]
struct Chunk {
    offset: u32,
    size: u32,
    stride: i32,
    flags: i32,
}

/// `struct pw_stream_control`.
#[repr(C)]
struct Control {
    name: *const c_char,
    flags: u32,
    default: f32,
    min: f32,
    max: f32,
    values: *const f32,
    count: u32,
    room: u32,
}

/// `struct pw_time`, up to the counts of buffers.
#[repr(C)]
#[derive(Default)]
struct Time {
    now: i64,
    rate: [u32; 2],
    ticks: u64,
    delay: i64,
    queued: u64,
    buffered: u64,
    buffers: [u32; 2],
}

/// `struct pw_stream_events`, of its version 0.
#[repr(C)]
struct Events {
    version: u32,
    destroy: Option<extern "C" fn(*mut c_void)>,
    state_changed: Option<extern "C" fn(*mut c_void, c_int, c_int, *const c_char)>,
    control_info: Option<extern "C" fn(*mut c_void, u32, *const Control)>,
    io_changed: Option<extern "C" fn(*mut c_void, u32, *mut c_void, u32)>,
    param_changed: Option<extern "C" fn(*mut c_void, u32, *const c_void)>,
    add_buffer: Option<extern "C" fn(*mut c_void, *mut Buffer)>,
    remove_buffer: Option<extern "C" fn(*mut c_void, *mut Buffer)>,
    process: Option<extern "C" fn(*mut c_void)>,
    drained: Option<extern "C" fn(*mut c_void)>,
}

/// `struct spa_interface`, which every object of the server's begins with: the functions it is
/// called by, and what they are given.
#[repr(C)]
struct Interface {
    kind: *const c_char,
    version: u32,
    methods: *const c_void,
    data: *mut c_void,
}

/// `struct spa_hook`: a listener's place in the library's list, which writes it.
#[repr(C)]
struct Hook([*mut c_void; 6]);

/// `struct pw_core_methods`, up to `get_registry`.
#[repr(C)]
struct CoreMethods {
    version: u32,
    add_listener:
        unsafe extern "C" fn(*mut c_void, *mut Hook, *const CoreEvents, *mut c_void) -> c_int,
    hello: *const c_void,
    sync: unsafe extern "C" fn(*mut c_void, u32, c_int) -> c_int,
    pong: *const c_void,
    error: *const c_void,
    get_registry: unsafe extern "C" fn(*mut c_void, u32, usize) -> *mut Interface,
}

/// `struct pw_core_events`, of its version 0.
#[repr(C)]
struct CoreEvents {
    version: u32,
    info: Option<extern "C" fn(*mut c_void, *const c_void)>,
    done: Option<extern "C" fn(*mut c_void, u32, c_int)>,
    ping: Option<extern "C" fn(*mut c_void, u32, c_int)>,
    error: Option<extern "C" fn(*mut c_void, u32, c_int, c_int, *const c_char)>,
    remove_id: Option<extern "C" fn(*mut c_void, u32)>,
    bound_id: Option<extern "C" fn(*mut c_void, u32, u32)>,
    add_mem: Option<extern "C" fn(*mut c_void, u32, u32, c_int, u32)>,
    remove_mem: Option<extern "C" fn(*mut c_void, u32)>,
}

static CORE_EVENTS: CoreEvents = CoreEvents {
    version: 0,
    info: None,
    done: Some(core_done),
    ping: None,
    error: None,
    remove_id: None,
    bound_id: None,
    add_mem: None,
    remove_mem: None,
};

/// `struct pw_registry_methods`, up to `add_listener`.
#[repr(C)]
struct RegistryMethods {
    version: u32,
    add_listener:
        unsafe extern "C" fn(*mut c_void, *mut Hook, *const RegistryEvents, *mut c_void) -> c_int,
}

/// `struct pw_registry_events`.
#[repr(C)]
struct RegistryEvents {
    version: u32,
    global: Option<extern "C" fn(*mut c_void, u32, u32, *const c_char, u32, *const Dict)>,
    global_remove: Option<extern "C" fn(*mut c_void, u32)>,
}

static REGISTRY_EVENTS: RegistryEvents = RegistryEvents {
    version: 0,
    global: Some(listed),
    global_remove: None,
};

/// `struct spa_dict`: keys, each with its value.
#[repr(C)]
struct Dict {
    flags: u32,
    count: u32,
    items: *const [*const c_char; 2],
}

/// What the class of a node begins with that plays, or that records.
const PLAYS: &str = "Audio/Sink";
const RECORDS: &str = "Audio/Source";
/// `PW_VERSION_REGISTRY`, and `PW_ID_CORE`.
const REGISTRY_VERSION: u32 = 3;
const CORE: u32 = 0;

static EVENTS: Events = Events {
    version: 0,
    destroy: None,
    state_changed: Some(state_changed),
    control_info: Some(control_info),
    io_changed: None,
    param_changed: None,
    add_buffer: None,
    remove_buffer: None,
    process: Some(process),
    drained: None,
};

/// The functions of the library this uses.
struct Api {
    loop_new: unsafe extern "C" fn(*const c_char, *const c_void) -> *mut c_void,
    loop_destroy: unsafe extern "C" fn(*mut c_void),
    loop_inner: unsafe extern "C" fn(*mut c_void) -> *mut c_void,
    loop_start: unsafe extern "C" fn(*mut c_void) -> c_int,
    loop_stop: unsafe extern "C" fn(*mut c_void),
    loop_lock: unsafe extern "C" fn(*mut c_void),
    loop_unlock: unsafe extern "C" fn(*mut c_void),
    properties_new: unsafe extern "C" fn(*const c_char, ...) -> *mut c_void,
    properties_set: unsafe extern "C" fn(*mut c_void, *const c_char, *const c_char) -> c_int,
    stream_new: unsafe extern "C" fn(
        *mut c_void,
        *const c_char,
        *mut c_void,
        *const Events,
        *mut c_void,
    ) -> *mut c_void,
    stream_connect:
        unsafe extern "C" fn(*mut c_void, c_int, u32, c_int, *mut *const c_void, u32) -> c_int,
    stream_destroy: unsafe extern "C" fn(*mut c_void),
    stream_dequeue: unsafe extern "C" fn(*mut c_void) -> *mut Buffer,
    stream_queue: unsafe extern "C" fn(*mut c_void, *mut Buffer) -> c_int,
    stream_control: unsafe extern "C" fn(*mut c_void, u32, u32, *mut f32, ...) -> c_int,
    stream_time: unsafe extern "C" fn(*mut c_void, *mut Time, usize) -> c_int,
    stream_core: unsafe extern "C" fn(*mut c_void) -> *mut Interface,
}

/// The library, loaded and begun once.
fn api() -> Result<&'static Api, String> {
    static API: OnceLock<Result<Api, String>> = OnceLock::new();
    API.get_or_init(|| {
        let library = open_library(c"libpipewire-0.3.so.0");
        if library.is_null() {
            return Err("this computer has no PipeWire client library".into());
        }
        // SAFETY: each symbol is looked up with the type the library declares for it. The last
        // came with 0.3.50, and by then a buffer says how much sound is wanted.
        unsafe {
            let missing = || "this computer's PipeWire is older than 0.3.50".to_owned();
            let init: unsafe extern "C" fn(*mut c_int, *mut *mut *mut c_char) =
                symbol(library, c"pw_init").ok_or_else(missing)?;
            let api = Api {
                loop_new: symbol(library, c"pw_thread_loop_new").ok_or_else(missing)?,
                loop_destroy: symbol(library, c"pw_thread_loop_destroy").ok_or_else(missing)?,
                loop_inner: symbol(library, c"pw_thread_loop_get_loop").ok_or_else(missing)?,
                loop_start: symbol(library, c"pw_thread_loop_start").ok_or_else(missing)?,
                loop_stop: symbol(library, c"pw_thread_loop_stop").ok_or_else(missing)?,
                loop_lock: symbol(library, c"pw_thread_loop_lock").ok_or_else(missing)?,
                loop_unlock: symbol(library, c"pw_thread_loop_unlock").ok_or_else(missing)?,
                properties_new: symbol(library, c"pw_properties_new").ok_or_else(missing)?,
                properties_set: symbol(library, c"pw_properties_set").ok_or_else(missing)?,
                stream_new: symbol(library, c"pw_stream_new_simple").ok_or_else(missing)?,
                stream_connect: symbol(library, c"pw_stream_connect").ok_or_else(missing)?,
                stream_destroy: symbol(library, c"pw_stream_destroy").ok_or_else(missing)?,
                stream_dequeue: symbol(library, c"pw_stream_dequeue_buffer").ok_or_else(missing)?,
                stream_queue: symbol(library, c"pw_stream_queue_buffer").ok_or_else(missing)?,
                stream_control: symbol(library, c"pw_stream_set_control").ok_or_else(missing)?,
                stream_time: symbol(library, c"pw_stream_get_time_n").ok_or_else(missing)?,
                stream_core: symbol(library, c"pw_stream_get_core").ok_or_else(missing)?,
            };
            init(std::ptr::null_mut(), std::ptr::null_mut());
            Ok(api)
        }
    })
    .as_ref()
    .map_err(Clone::clone)
}

/// The position of each speaker among PipeWire's (`enum spa_audio_channel`), in the order of
/// the speakers' bits.
const POSITIONS: [(u32, u32); 11] = [
    (SpeakerLayout::FRONT_LEFT, 3),
    (SpeakerLayout::FRONT_RIGHT, 4),
    (SpeakerLayout::FRONT_CENTER, 5),
    (SpeakerLayout::LOW_FREQUENCY, 6),
    (SpeakerLayout::BACK_LEFT, 12),
    (SpeakerLayout::BACK_RIGHT, 13),
    (SpeakerLayout::FRONT_LEFT_OF_CENTER, 9),
    (SpeakerLayout::FRONT_RIGHT_OF_CENTER, 10),
    (SpeakerLayout::BACK_CENTER, 11),
    (SpeakerLayout::SIDE_LEFT, 7),
    (SpeakerLayout::SIDE_RIGHT, 8),
];

/// The format of a stream with `speakers`' channels, as the library reads one: an object
/// (`struct spa_pod_object`) of 32-bit words, kept as 64-bit ones, at whose multiples it has to
/// begin.
fn format(speakers: SpeakerLayout) -> Vec<u64> {
    const ID: u32 = 3;
    const INT: u32 = 4;
    const ARRAY: u32 = 13;
    const OBJECT: u32 = 15;
    /// `SPA_TYPE_OBJECT_Format`, `SPA_PARAM_EnumFormat`.
    const FORMAT: [u32; 2] = [0x40003, 3];
    let mask = speakers.mask();
    let mut positions: Vec<u32> = POSITIONS
        .iter()
        .filter(|(speaker, _)| mask & speaker != 0)
        .map(|(_, position)| *position)
        .collect();
    positions.truncate(speakers.channels());

    let mut words = vec![0, OBJECT];
    words.extend(FORMAT);
    let values = [
        // `SPA_FORMAT_mediaType` and `SPA_FORMAT_mediaSubtype`: audio, raw.
        (1, ID, 1),
        (2, ID, 1),
        // `SPA_FORMAT_AUDIO_format`: `SPA_AUDIO_FORMAT_S16_LE`.
        (0x10001, ID, 0x103),
        // `SPA_FORMAT_AUDIO_rate` and `SPA_FORMAT_AUDIO_channels`.
        (0x10003, INT, RATE),
        (0x10004, INT, speakers.channels() as u32),
    ];
    for (key, kind, value) in values {
        words.extend([key, 0, 4, kind, value, 0]);
    }
    // A channel with no place of its own would make the list a wrong one: PipeWire then places
    // them by their number.
    if positions.len() == speakers.channels() {
        // `SPA_FORMAT_AUDIO_position`: a list of IDs.
        let size = 8 + 4 * positions.len() as u32;
        words.extend([0x10005, 0, size, ARRAY, 4, ID]);
        words.extend(&positions);
    }
    if words.len() % 2 != 0 {
        words.push(0);
    }
    words[0] = (words.len() as u32 - 2) * 4;
    words
        .chunks_exact(2)
        .map(|pair| {
            let [a, b] = [pair[0].to_ne_bytes(), pair[1].to_ne_bytes()];
            u64::from_ne_bytes([a[0], a[1], a[2], a[3], b[0], b[1], b[2], b[3]])
        })
        .collect()
}

/// What happens to a stream, for its thread.
enum Event {
    /// The server has the stream.
    Ready,
    /// The stream is joined with a device, and sound goes.
    Streaming,
    /// The server said every node it has.
    Listed(Devices),
    /// The server has a new device the stream can be joined with.
    Arrived,
    /// The session manager has no device for the stream, which the server still has.
    Refused(String),
    /// The server went away.
    Ended(String),
    /// What the output plays, or its volume, changed.
    Changed,
    Stop,
}

/// Whose sound it is.
enum Sound {
    /// Nobody's any more.
    Gone,
    Plays(Box<Renderer>),
    /// What was recorded, and what is left of it until the next whole piece.
    Records(CaptureSink, Vec<u8>),
}

/// The volume and mute the stream has in the mixer.
#[derive(Default)]
struct Mixed {
    volume: Option<f32>,
    muted: bool,
    /// What the guest set last, until the mixer says it has it: what it says before is what was
    /// there, and no change of the user's.
    awaited: Option<(f32, bool)>,
}

/// The devices for sound that the server has.
#[derive(Clone, Copy, Default)]
struct Devices {
    /// There is one the stream can be joined with.
    fits: bool,
    /// There is one that plays: this server has the user's sound.
    plays: bool,
}

/// The server's list of its nodes, while it is read.
#[derive(Default)]
struct Listing {
    /// The number the server answers with once the list is whole.
    asked: c_int,
    /// It is whole: what comes now is new.
    whole: bool,
    found: Devices,
}

/// What the stream's callbacks share with its thread.
struct Shared {
    api: &'static Api,
    stream: AtomicPtr<c_void>,
    sound: Arc<Mutex<Sound>>,
    frame_bytes: usize,
    delay: Arc<AtomicU32>,
    events: Mutex<Sender<Event>>,
    mixed: Mutex<Mixed>,
    listing: Mutex<Listing>,
    /// What the class of a device begins with that the stream can be joined with.
    device_class: &'static str,
    /// Hears the user's changes in the mixer: the volume, and whether it is muted.
    heard: Option<Box<dyn Fn(f32, bool) + Send + Sync>>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Shared {
    fn say(&self, event: Event) {
        // The thread is gone only once the stream is.
        let _ = lock(&self.events).send(event);
    }

    /// The sound between the stream and the device, in frames at the guest's rate.
    fn device_frames(&self, stream: *mut c_void) -> u32 {
        let mut time = Time::default();
        // SAFETY: the stream, and room of the size given.
        let known =
            unsafe { (self.api.stream_time)(stream, &mut time, std::mem::size_of::<Time>()) >= 0 };
        let [num, denom] = time.rate.map(u64::from);
        if !known || denom == 0 {
            return 0;
        }
        let device = u64::try_from(time.delay).unwrap_or(0) * num * u64::from(RATE) / denom;
        u32::try_from(device + time.queued + time.buffered).unwrap_or(u32::MAX)
    }

    /// Fills `buffer` with what is played next, or takes what it has.
    ///
    /// # Safety
    ///
    /// `buffer` is one the stream gave, which nothing else uses until it is queued again.
    unsafe fn pass(&self, buffer: *mut Buffer) {
        // SAFETY: the buffer's own structures, as the server made them for this stream; its
        // memory is mapped, `size` bytes long, and this stream's until it is queued.
        unsafe {
            let inner = (*buffer).buffer;
            if (*inner).datas == 0 || (*(*inner).data).data.is_null() {
                return;
            }
            let data = &*(*inner).data;
            let chunk = &mut *data.chunk;
            match &mut *lock(&self.sound) {
                Sound::Gone => {}
                Sound::Plays(renderer) => {
                    let mut frames = data.size as usize / self.frame_bytes;
                    if (*buffer).requested != 0 {
                        frames = frames.min((*buffer).requested as usize);
                    }
                    let bytes = frames * self.frame_bytes;
                    renderer.render(std::slice::from_raw_parts_mut(data.data.cast(), bytes));
                    chunk.offset = 0;
                    chunk.stride = self.frame_bytes as i32;
                    chunk.size = bytes as u32;
                    (*buffer).size = frames as u64;
                }
                Sound::Records(sink, held) => {
                    let start = (chunk.offset as usize).min(data.size as usize);
                    let length = (chunk.size as usize).min(data.size as usize - start);
                    let from = data.data.cast::<u8>().add(start);
                    held.extend_from_slice(std::slice::from_raw_parts(from, length));
                    let whole = held.len() / PIECE * PIECE;
                    for piece in held[..whole].chunks_exact(PIECE) {
                        sink(piece);
                    }
                    held.drain(..whole);
                }
            }
        }
    }
}

/// The bytes the microphone's sound is given in at a time.
const PIECE: usize = CHUNK_FRAMES * FRAME_BYTES;

/// Runs `with` on what the stream was made with; a panic goes no further than here.
fn shared(data: *mut c_void, with: impl FnOnce(&Shared)) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        // SAFETY: what the stream was given, which outlives it.
        with(unsafe { &*data.cast::<Shared>() });
    }));
}

extern "C" fn state_changed(data: *mut c_void, _was: c_int, now: c_int, error: *const c_char) {
    shared(data, |shared| {
        let why = || {
            if error.is_null() {
                return "the sound server went away".to_owned();
            }
            // SAFETY: text that ends with a zero, valid during the callback.
            unsafe { CStr::from_ptr(error) }
                .to_string_lossy()
                .into_owned()
        };
        match now {
            ERROR => shared.say(Event::Refused(why())),
            UNCONNECTED => shared.say(Event::Ended(why())),
            PAUSED => shared.say(Event::Ready),
            STREAMING => shared.say(Event::Streaming),
            _ => {}
        }
    });
}

/// The server has one more object.
extern "C" fn listed(
    data: *mut c_void,
    _id: u32,
    _permissions: u32,
    kind: *const c_char,
    _version: u32,
    described: *const Dict,
) {
    shared(data, |shared| {
        // SAFETY: text and a list of texts that end with a zero, valid during the callback.
        let class = unsafe {
            if kind.is_null() || CStr::from_ptr(kind) != c"PipeWire:Interface:Node" {
                return;
            }
            described
                .as_ref()
                .and_then(|described| value(described, c"media.class"))
        };
        if let Some(class) = class {
            let fits = is_device(&class, shared.device_class);
            let new = {
                let mut listing = lock(&shared.listing);
                listing.found.fits |= fits;
                listing.found.plays |= is_device(&class, PLAYS);
                listing.whole && fits
            };
            if new {
                shared.say(Event::Arrived);
            }
        }
    });
}

/// Whether a node of this class is one that sound goes to, or comes from, as `wanted` says.
fn is_device(class: &str, wanted: &str) -> bool {
    class.starts_with(wanted) || class == "Audio/Duplex"
}

/// What `dict` says of `key`.
///
/// # Safety
///
/// The dictionary's items are as many as it says, and texts that end with a zero.
unsafe fn value(dict: &Dict, key: &CStr) -> Option<String> {
    if dict.items.is_null() {
        return None;
    }
    // SAFETY: as the caller says.
    unsafe {
        std::slice::from_raw_parts(dict.items, dict.count as usize)
            .iter()
            .find(|[name, value]| {
                !name.is_null() && !value.is_null() && CStr::from_ptr(*name) == key
            })
            .map(|[_, value]| CStr::from_ptr(*value).to_string_lossy().into_owned())
    }
}

extern "C" fn core_done(data: *mut c_void, id: u32, number: c_int) {
    shared(data, |shared| {
        let found = {
            let mut listing = lock(&shared.listing);
            if id != CORE || listing.whole || listing.asked != number {
                return;
            }
            listing.whole = true;
            listing.found
        };
        shared.say(Event::Listed(found));
    });
}

extern "C" fn process(data: *mut c_void) {
    shared(data, |shared| {
        let stream = shared.stream.load(Ordering::Acquire);
        if stream.is_null() {
            return;
        }
        // SAFETY: the stream, on its own loop; the buffer is this callback's until it is queued.
        unsafe {
            let buffer = (shared.api.stream_dequeue)(stream);
            if !buffer.is_null() {
                shared.pass(buffer);
                (shared.api.stream_queue)(stream, buffer);
            }
        }
        let frames = shared.device_frames(stream);
        shared.delay.store(frames, Ordering::Relaxed);
    });
}

extern "C" fn control_info(data: *mut c_void, id: u32, control: *const Control) {
    shared(data, |shared| {
        let Some(heard) = &shared.heard else {
            return;
        };
        // SAFETY: the control's description and its values, valid during the callback.
        let values = unsafe {
            match control.as_ref() {
                Some(control) if control.count != 0 && !control.values.is_null() => {
                    std::slice::from_raw_parts(control.values, control.count as usize)
                }
                _ => return,
            }
        };
        let mut mixed = lock(&shared.mixed);
        match id {
            CHANNEL_VOLUMES => mixed.volume = Some(shown(values)),
            MUTE => mixed.muted = values[0] >= 0.5,
            _ => return,
        }
        let Some(volume) = mixed.volume else {
            return;
        };
        let muted = mixed.muted;
        if let Some((awaited, awaited_muted)) = mixed.awaited {
            if same_volume(awaited, volume) && awaited_muted == muted {
                mixed.awaited = None;
            }
            return;
        }
        drop(mixed);
        heard(volume, muted);
    });
}

/// How loud the mixer shows sound with these factors: their mean, of which it shows the third
/// root, as PulseAudio's volumes are.
fn shown(factors: &[f32]) -> f32 {
    let roots: f32 = factors.iter().map(|factor| factor.max(0.0).cbrt()).sum();
    roots / factors.len().max(1) as f32
}

/// An open stream, which ends with its loop when it is dropped.
struct Stream {
    api: &'static Api,
    main: *mut c_void,
    channels: usize,
    shared: Box<Shared>,
    /// The places of this stream's listeners in the library's lists, which hold them until the
    /// stream is destroyed.
    _hooks: Box<[Hook; 2]>,
}

// SAFETY: the loop's functions may be called from any thread, and the stream's are called under
// the loop's lock.
unsafe impl Send for Stream {}

impl Stream {
    fn open(
        direction: c_int,
        name: &str,
        described: &[(&str, String)],
        speakers: SpeakerLayout,
        shared: Shared,
    ) -> Result<Stream, String> {
        let api = shared.api;
        // SAFETY: no properties, and a loop that is destroyed when this is dropped.
        let main = unsafe { (api.loop_new)(c"dsx-sound".as_ptr(), std::ptr::null()) };
        if main.is_null() {
            return Err("PipeWire made no loop for the stream".into());
        }
        let mut hooks = Box::new([const { Hook([std::ptr::null_mut(); 6]) }; 2]);
        let [core_hook, registry_hook] = [0, 1].map(|at| std::ptr::from_mut(&mut hooks[at]));
        let stream = Stream {
            api,
            main,
            channels: speakers.channels(),
            shared: Box::new(shared),
            _hooks: hooks,
        };
        let data = std::ptr::from_ref::<Shared>(&stream.shared)
            .cast_mut()
            .cast();
        let name = CString::new(name.replace('\0', " ")).unwrap_or_default();
        let format = format(speakers);
        let mut formats = [format.as_ptr().cast::<c_void>()];
        // SAFETY: the loop is this value's; text that ends with a zero and a format that
        // outlive the calls, which copy them; events that live as long as the program, and data
        // that stays where it is until the stream is destroyed. The stream takes the properties.
        unsafe {
            let properties = (api.properties_new)(std::ptr::null());
            for (key, value) in described {
                let key = CString::new(*key).unwrap_or_default();
                let value = CString::new(value.replace('\0', " ")).unwrap_or_default();
                (api.properties_set)(properties, key.as_ptr(), value.as_ptr());
            }
            let made = (api.stream_new)(
                (api.loop_inner)(main),
                name.as_ptr(),
                properties,
                &EVENTS,
                data,
            );
            if made.is_null() {
                return Err("PipeWire does not run".into());
            }
            stream.shared.stream.store(made, Ordering::Release);
            // The loop does not run yet, so nothing else uses the stream.
            let connected =
                (api.stream_connect)(made, direction, ANY, FLAGS, formats.as_mut_ptr(), 1);
            if connected < 0 {
                let why = std::io::Error::from_raw_os_error(-connected);
                return Err(format!("PipeWire refused the stream: {why}"));
            }
            list(connection(api, made)?, [core_hook, registry_hook], data)?;
            let started = (api.loop_start)(main);
            if started < 0 {
                let why = std::io::Error::from_raw_os_error(-started);
                return Err(format!("PipeWire's loop did not start: {why}"));
            }
        }
        Ok(stream)
    }

    /// Gives the stream the volume and mute the guest gives its app.
    fn set_volume(&self, app: &AppStream) {
        {
            let mut mixed = lock(&self.shared.mixed);
            let there = mixed
                .volume
                .is_some_and(|volume| same_volume(volume, app.volume))
                && mixed.muted == app.muted;
            mixed.awaited = (!there).then_some((app.volume, app.muted));
        }
        let mut factors = vec![app.volume.clamp(0.0, 1.0).powi(3); self.channels];
        let mut muted = [f32::from(u8::from(app.muted))];
        let stream = self.shared.stream.load(Ordering::Acquire);
        // SAFETY: the stream under its loop's lock, and values of the counts given, after which
        // a zero ends the list.
        unsafe {
            (self.api.loop_lock)(self.main);
            (self.api.stream_control)(
                stream,
                CHANNEL_VOLUMES,
                factors.len() as u32,
                factors.as_mut_ptr(),
                0u32,
            );
            (self.api.stream_control)(stream, MUTE, 1, muted.as_mut_ptr(), 0u32);
            (self.api.loop_unlock)(self.main);
        }
    }
}

/// The stream's own connection to the server.
///
/// # Safety
///
/// `stream` is connected, and its loop does not run or is locked.
unsafe fn connection<'a>(api: &Api, stream: *mut c_void) -> Result<&'a Interface, String> {
    // SAFETY: as the caller says; the connection lives as long as the stream.
    unsafe { (api.stream_core)(stream).as_ref() }
        .ok_or_else(|| "PipeWire gave no connection of the stream's".into())
}

/// Asks the server for every object it has, and to say when that was all. `hooks` hold the
/// listeners, which are given `data`.
///
/// # Safety
///
/// `core` is the connection of a stream whose loop does not run or is locked. `hooks` and `data`,
/// the stream's [`Shared`], stay where they are until the stream is destroyed.
unsafe fn list(core: &Interface, hooks: [*mut Hook; 2], data: *mut c_void) -> Result<(), String> {
    // SAFETY: an object of the server's begins with the functions it is called by, of a version
    // that only ever got more of them at the end; the listeners' events live as long as the
    // program, and the rest is as the caller says.
    unsafe {
        let methods = &*core.methods.cast::<CoreMethods>();
        (methods.add_listener)(core.data, hooks[0], &CORE_EVENTS, data);
        let registry = (methods.get_registry)(core.data, REGISTRY_VERSION, 0);
        let Some(list) = registry.as_ref() else {
            return Err("PipeWire does not say what devices it has".into());
        };
        let listed = &*list.methods.cast::<RegistryMethods>();
        (listed.add_listener)(list.data, hooks[1], &REGISTRY_EVENTS, data);
        // The server answers in order: this answer comes after the last object.
        let asked = (methods.sync)(core.data, CORE, 0);
        if asked < 0 {
            let why = std::io::Error::from_raw_os_error(-asked);
            return Err(format!("PipeWire does not say what devices it has: {why}"));
        }
        lock(&(*data.cast::<Shared>()).listing).asked = asked;
        Ok(())
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        let stream = self.shared.stream.load(Ordering::Acquire);
        // SAFETY: the loop is stopped first, so that no callback runs while the stream goes, and
        // each is let go of once.
        unsafe {
            (self.api.loop_stop)(self.main);
            if !stream.is_null() {
                (self.api.stream_destroy)(stream);
            }
            (self.api.loop_destroy)(self.main);
        }
    }
}

/// What the desktop is told of the stream of `app`.
fn described(
    app: &AppStream,
    icon_theme: Option<&std::path::Path>,
    names: &MixerNames,
    category: &str,
) -> Vec<(&'static str, String)> {
    let mut all: Vec<_> = properties(app, icon_theme, names)
        .into_iter()
        // PipeWire has a name of its own for this one.
        .map(|(key, value)| match key {
            "application.icon_name" => ("application.icon-name", value),
            _ => (key, value),
        })
        .collect();
    all.extend([
        ("media.type", "Audio".to_owned()),
        ("media.category", category.to_owned()),
        ("node.latency", format!("{}/{RATE}", 2 * CHUNK_FRAMES)),
        // The guest keeps its apps' volumes.
        ("state.restore-props", "false".to_owned()),
    ]);
    all
}

/// Why a stream does not begin.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum NotBegun {
    /// PipeWire has no such device now. Whether it is given one later or another server has the
    /// user's sound is clear only when it has one that plays, which `plays` says.
    NoDevice {
        plays: bool,
    },
    Failed(String),
}

impl std::fmt::Display for NotBegun {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            NotBegun::NoDevice { .. } => "PipeWire has no device for it",
            NotBegun::Failed(why) => why,
        })
    }
}

impl From<String> for NotBegun {
    fn from(why: String) -> NotBegun {
        NotBegun::Failed(why)
    }
}

/// How a stream began.
#[derive(Debug, Default, PartialEq, Eq)]
struct Begun {
    /// The session manager refused it for want of a device.
    refused: bool,
    /// A device came while it was waited for.
    arrived: bool,
}

/// Waits until the server has the stream and a device to join it with. With `later` it need not
/// have one yet.
fn begun(events: &Receiver<Event>, later: bool) -> Result<Begun, NotBegun> {
    let mut begun = Begun::default();
    let mut ready = false;
    let mut refused = String::new();
    let mut found = None;
    loop {
        match events.recv() {
            Ok(Event::Streaming) => return Ok(Begun::default()),
            Ok(Event::Ready) => ready = true,
            Ok(Event::Listed(devices)) => found = Some(devices),
            Ok(Event::Arrived) => begun.arrived = true,
            Ok(Event::Refused(why)) => (begun.refused, refused) = (true, why),
            Ok(Event::Changed) => {}
            Ok(Event::Ended(why)) => return Err(NotBegun::Failed(why)),
            Ok(Event::Stop) | Err(_) => return Err("the stream stopped".to_owned().into()),
        }
        // What a stream is refused for is clear once the list is whole.
        let Some(Devices { fits, plays }) = found else {
            continue;
        };
        if !fits && !later {
            return Err(NotBegun::NoDevice { plays });
        }
        if begun.refused && !later {
            return Err(NotBegun::Failed(refused));
        }
        if ready || begun.refused {
            return Ok(begun);
        }
    }
}

/// A stream with its thread, stopped and waited for when it is dropped.
pub(super) struct Running {
    events: Sender<Event>,
    delay: Arc<AtomicU32>,
    thread: Option<JoinHandle<()>>,
}

impl Playback for Running {
    fn device_frames(&self) -> u32 {
        self.delay.load(Ordering::Relaxed)
    }
}

impl Recording for Running {
    fn device_frames(&self) -> u32 {
        self.delay.load(Ordering::Relaxed)
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.events.send(Event::Stop);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Plays what `renderer` gives, whose channels are `speakers`, as the app the output `name`
/// plays, from `volumes`, listed in the mixer as `names` says. `renderer` makes another one each
/// time the stream has to be opened again. With `later` it plays once PipeWire has a device, when
/// it has none yet.
pub(super) fn play(
    name: &str,
    speakers: SpeakerLayout,
    renderer: impl Fn() -> Result<Renderer, String> + Send + 'static,
    volumes: Arc<AppVolumes>,
    icon_theme: Option<PathBuf>,
    names: MixerNames,
    later: bool,
) -> Result<Running, NotBegun> {
    let api = api()?;
    let delay = Arc::new(AtomicU32::new(0));
    let (events, happened) = mpsc::channel();
    let open = {
        let (name, delay, events) = (name.to_owned(), Arc::clone(&delay), events.clone());
        let volumes = Arc::clone(&volumes);
        move |app: &AppStream| {
            let heard = {
                let (volumes, name) = (Arc::clone(&volumes), name.clone());
                move |volume, muted| {
                    volumes.host_changed(&name, volume, muted);
                }
            };
            let shared = Shared {
                api,
                stream: AtomicPtr::default(),
                sound: Arc::new(Mutex::new(Sound::Plays(Box::new(renderer()?)))),
                frame_bytes: speakers.channels() * 2,
                delay: Arc::clone(&delay),
                events: Mutex::new(events.clone()),
                mixed: Mutex::new(Mixed {
                    awaited: Some((app.volume, app.muted)),
                    ..Mixed::default()
                }),
                listing: Mutex::default(),
                device_class: PLAYS,
                heard: Some(Box::new(heard)),
            };
            let described = described(app, icon_theme.as_deref(), &names, "Playback");
            Stream::open(OUTPUT, &name, &described, speakers, shared)
        }
    };
    let (mut app, mut revision) = volumes.app_of(name);
    let mut stream = open(&app)?;
    let Begun {
        mut refused,
        mut arrived,
    } = begun(&happened, later)?;
    stream.set_volume(&app);
    eprintln!(
        "sound: stream {name} plays as {}",
        app.name_shown(names.shared_label)
    );
    let listening = {
        let events = Mutex::new(events.clone());
        volumes.listen(move || {
            let _ = lock(&events).send(Event::Changed);
        })
    };
    // What happened before anybody listened.
    let _ = events.send(Event::Changed);
    if arrived {
        let _ = events.send(Event::Arrived);
    }
    let again = events.clone();
    let thread = {
        let name = name.to_owned();
        thread::Builder::new()
            .name(format!("audio-{name}"))
            .spawn(move || {
                let _listening = listening;
                loop {
                    let Ok(event) = happened.recv() else {
                        return;
                    };
                    let mut ended = false;
                    match event {
                        Event::Ready | Event::Listed(_) => continue,
                        Event::Streaming => (refused, arrived) = (false, false),
                        Event::Refused(why) => {
                            eprintln!("sound: stream {name} waits for a device: {why}");
                            refused = true;
                        }
                        Event::Arrived => arrived = true,
                        Event::Stop => return,
                        Event::Changed => {
                            let (now, now_revision) = volumes.app_of(&name);
                            if now_revision == revision {
                                continue;
                            }
                            revision = now_revision;
                            let same = now.same_app(&app);
                            app = now;
                            if same {
                                stream.set_volume(&app);
                                continue;
                            }
                            ended = true;
                        }
                        Event::Ended(why) => {
                            eprintln!("sound: stream {name} ended: {why}");
                            ended = true;
                        }
                    }
                    // A stream that was refused is not joined with the device that came since;
                    // any other one is.
                    if !ended && !(refused && arrived) {
                        continue;
                    }
                    // Another app, or a server that began again: its socket is there meanwhile,
                    // kept by the user's service manager, and answers once the server does.
                    drop(stream);
                    // What the stream that is gone still said.
                    while let Ok(event) = happened.try_recv() {
                        if matches!(event, Event::Stop) {
                            return;
                        }
                    }
                    let opened = open(&app).map_err(NotBegun::from).and_then(|stream| {
                        Begun { refused, arrived } = begun(&happened, true)?;
                        Ok(stream)
                    });
                    stream = match opened {
                        Ok(stream) => stream,
                        Err(why) => {
                            eprintln!("sound: stream {name} cannot play again: {why}");
                            return;
                        }
                    };
                    stream.set_volume(&app);
                    // What happened while the stream was opened.
                    let _ = again.send(Event::Changed);
                    if arrived {
                        let _ = again.send(Event::Arrived);
                    }
                    eprintln!(
                        "sound: stream {name} now plays {}",
                        app.name_shown(names.shared_label)
                    );
                }
            })
            .map_err(|why| format!("cannot start the stream's thread: {why}"))?
    };
    Ok(Running {
        events,
        delay,
        thread: Some(thread),
    })
}

/// Records from the user's default microphone, and hands what comes to `sink`. Gives `sink` back
/// when the stream cannot be opened, for another way to record.
pub(super) fn record(
    name: &str,
    sink: CaptureSink,
    names: &MixerNames,
) -> Result<Running, (NotBegun, Option<CaptureSink>)> {
    let api = match api() {
        Ok(api) => api,
        Err(why) => return Err((why.into(), Some(sink))),
    };
    let delay = Arc::new(AtomicU32::new(0));
    let (events, happened) = mpsc::channel();
    let sound = Arc::new(Mutex::new(Sound::Records(sink, Vec::new())));
    let shared = Shared {
        api,
        stream: AtomicPtr::default(),
        sound: Arc::clone(&sound),
        frame_bytes: FRAME_BYTES,
        delay: Arc::clone(&delay),
        events: Mutex::new(events.clone()),
        mixed: Mutex::default(),
        listing: Mutex::default(),
        device_class: RECORDS,
        heard: None,
    };
    let described = described(&AppStream::unknown(name), None, names, "Capture");
    let speakers = SpeakerLayout::positional(u16::from(CHANNELS));
    let opened = Stream::open(INPUT, name, &described, speakers, shared)
        .map_err(NotBegun::from)
        .and_then(|stream| {
            begun(&happened, false)?;
            Ok(stream)
        });
    let stream = match opened {
        Ok(stream) => stream,
        Err(why) => {
            let sink = match std::mem::replace(&mut *lock(&sound), Sound::Gone) {
                Sound::Records(sink, _) => Some(sink),
                _ => None,
            };
            return Err((why, sink));
        }
    };
    let thread = {
        let name = name.to_owned();
        thread::Builder::new()
            .name(format!("audio-{name}"))
            .spawn(move || {
                let _stream = stream;
                for event in happened {
                    match event {
                        Event::Stop => return,
                        Event::Ended(why) | Event::Refused(why) => {
                            eprintln!("sound: recording ended: {why}");
                            return;
                        }
                        _ => {}
                    }
                }
            })
            .map_err(|why| {
                let why = format!("cannot start the stream's thread: {why}");
                (why.into(), None)
            })?
    };
    Ok(Running {
        events,
        delay,
        thread: Some(thread),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xfr16_the_librarys_structures_have_the_c_layout() {
        assert_eq!(std::mem::size_of::<SpaBuffer>(), 24);
        assert_eq!(std::mem::size_of::<Data>(), 40);
        assert_eq!(std::mem::size_of::<Chunk>(), 16);
        assert_eq!(std::mem::offset_of!(Control, values), 24);
        assert_eq!(std::mem::offset_of!(Time, buffers), 48);
        assert_eq!(std::mem::offset_of!(Events, process), 64);
        assert_eq!(std::mem::offset_of!(Interface, methods), 16);
        assert_eq!(std::mem::size_of::<Interface>(), 32);
        assert_eq!(std::mem::size_of::<Hook>(), 48);
        assert_eq!(std::mem::offset_of!(CoreMethods, sync), 24);
        assert_eq!(std::mem::offset_of!(CoreMethods, get_registry), 48);
        assert_eq!(std::mem::offset_of!(CoreEvents, done), 16);
        assert_eq!(std::mem::size_of::<CoreEvents>(), 72);
        assert_eq!(std::mem::offset_of!(RegistryMethods, add_listener), 8);
        assert_eq!(std::mem::size_of::<RegistryEvents>(), 24);
        assert_eq!(std::mem::offset_of!(Dict, items), 8);
    }

    #[test]
    fn xfr16_a_stream_begins_by_what_the_server_says_and_no_time() {
        let begins = |said: Vec<Event>, later| {
            let (events, happened) = mpsc::channel();
            for event in said {
                events.send(event).unwrap();
            }
            begun(&happened, later)
        };
        use Event::{Arrived, Ended, Listed, Ready, Refused, Streaming};
        let fits = Devices {
            fits: true,
            plays: true,
        };
        let plays = Devices {
            fits: false,
            plays: true,
        };
        assert_eq!(
            begins(vec![Ready, Listed(fits)], false),
            Ok(Begun::default())
        );
        assert_eq!(
            begins(vec![Listed(fits), Ready], false),
            Ok(Begun::default())
        );
        assert_eq!(begins(vec![Streaming], false), Ok(Begun::default()));
        let none = begins(vec![Ready, Listed(Devices::default())], false);
        assert_eq!(none, Err(NotBegun::NoDevice { plays: false }));
        // No microphone, where PipeWire is what plays: no other server has one either.
        let none = begins(vec![Listed(plays), Ready], false);
        assert_eq!(none, Err(NotBegun::NoDevice { plays: true }));
        // Where no other server has the sound, it waits for the device that comes.
        assert_eq!(
            begins(vec![Listed(Devices::default()), Ready], true),
            Ok(Begun::default())
        );
        // The session manager refuses it then, before or after the list is whole.
        for said in [
            vec![Refused("none".into()), Listed(Devices::default())],
            vec![Listed(Devices::default()), Refused("none".into())],
        ] {
            let begun = begins(said, true).unwrap();
            assert!(begun.refused && !begun.arrived);
        }
        // One that comes just then is not missed.
        let said = vec![Refused("none".into()), Arrived, Listed(Devices::default())];
        let begun = begins(said, true).unwrap();
        assert!(begun.refused && begun.arrived);
        let none = begins(vec![Refused("none".into()), Listed(plays)], false);
        assert_eq!(none, Err(NotBegun::NoDevice { plays: true }));
        let refused = begins(vec![Refused("busy".into()), Listed(fits)], false);
        assert_eq!(refused, Err(NotBegun::Failed("busy".into())));
        let ended = begins(vec![Ready, Ended("gone".into())], false);
        assert_eq!(ended, Err(NotBegun::Failed("gone".into())));
    }

    #[test]
    fn xfr16_an_output_device_is_told_from_the_other_nodes() {
        let items = [
            [c"node.name".as_ptr(), c"speakers".as_ptr()],
            [c"media.class".as_ptr(), c"Audio/Sink".as_ptr()],
        ];
        let dict = Dict {
            flags: 0,
            count: 2,
            items: items.as_ptr(),
        };
        // SAFETY: a list of two pairs of texts.
        let class = unsafe { value(&dict, c"media.class") };
        assert_eq!(class.as_deref(), Some("Audio/Sink"));
        assert!(is_device("Audio/Sink", PLAYS));
        assert!(is_device("Audio/Source/Virtual", RECORDS));
        assert!(is_device("Audio/Duplex", RECORDS));
        for other in ["Video/Source", "Stream/Output/Audio", "Audio/Source"] {
            assert!(!is_device(other, PLAYS), "{other}");
        }
    }

    #[test]
    fn xfr16_a_streams_format_is_one_the_library_reads() {
        let words: Vec<u32> = format(SpeakerLayout::STEREO)
            .iter()
            .flat_map(|pair| {
                let bytes = pair.to_ne_bytes();
                [0, 4].map(|at| {
                    u32::from_ne_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
                })
            })
            .collect();
        // The object: its size, what it is, and what of.
        assert_eq!(words[0] as usize, (words.len() - 2) * 4);
        assert_eq!(words[1..4], [15, 0x40003, 3]);
        // The channels, and the list of the two front speakers' positions.
        assert_eq!(words[28..34], [0x10004, 0, 4, 4, 2, 0]);
        assert_eq!(words[34..], [0x10005, 0, 16, 13, 4, 3, 3, 4]);
    }

    #[test]
    fn xfr16_the_mixer_shows_the_volume_the_guest_gave() {
        for volume in [0.0f32, 0.25, 0.5, 1.0] {
            assert!(same_volume(shown(&[volume.powi(3); 2]), volume));
        }
    }
}
