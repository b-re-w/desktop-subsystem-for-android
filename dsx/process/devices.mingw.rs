//! The guest's devices that the kernel's process uses itself, through the host's own interfaces:
//! its sound and microphone, its video codecs, its cameras and its sensors.
//!
//! Each is a program of the host in this process ([`dsx_kernel::links::served`]): the guest's
//! HAL opens `/dev/host-<name>` and has a connection to it, which no pipe and no other program
//! carries. The program uses the device only while a connection wants it, as the host's other
//! programs do, so Windows' privacy settings decide what the guest may use and Windows shows that
//! this program uses it. Large data (sound, pictures) goes through memory the HAL maps with its
//! connection.

use dsx_hal::app_audio::AppVolumes;
use dsx_hal::audio::host::{DefaultOutput, MixerNames};
use dsx_hal::audio::AudioDevice;
use dsx_hal::camera::host::MediaFoundationCameras;
use dsx_hal::sensors::host::WindowsSensors;
use dsx_hal::video::host::MediaFoundationDecoders;
use dsx_kernel::links::served::{served, Served, ServedListener};
use dsx_transport::{Listener, Stop};
use std::sync::Arc;

/// What the guest calls its sound.
pub const AUDIO: &str = "audio";
/// What the guest calls its video codecs.
pub const VIDEO: &str = "video";
/// What the guest calls its cameras.
pub const CAMERA: &str = "camera";
/// What the guest calls its sensors.
pub const SENSORS: &str = "sensors";

/// What the subsystem calls things the user sees.
#[derive(Clone)]
pub struct Names {
    /// The guest, in the lines the log has of it.
    pub guest: String,
    /// The guest's sound in Windows' volume mixer.
    pub sound: String,
    /// What the mixer line's identity is made from, so it keeps its place across runs.
    pub sound_identity: String,
}

/// The devices, before the kernel starts: give [`Devices::served`] to it, then [`Devices::serve`].
pub struct Devices {
    served: Vec<Served>,
    listeners: Vec<(&'static str, ServedListener)>,
}

impl Devices {
    pub fn new() -> Devices {
        let (served, listeners) = [AUDIO, VIDEO, CAMERA, SENSORS]
            .into_iter()
            .map(|name| {
                let (program, listener) = served(name);
                (program, (name, listener))
            })
            .unzip();
        Devices { served, listeners }
    }

    /// The programs the kernel hands the guest's connections to.
    pub fn served(&self) -> Vec<Served> {
        self.served.clone()
    }

    /// Serves each device on a thread of its own, which waits for the guest's connections and
    /// lasts as long as the process. `build` names this program in each handshake.
    pub fn serve(self, build: &str, names: Names) {
        let log: Arc<dyn Fn(&str) + Send + Sync> = Arc::new(|line: &str| eprintln!("{line}"));
        // The process lasts no longer than the kernel, so nothing ends the devices before it.
        let stop = Stop::new();
        for (name, listener) in self.listeners {
            let (build, stop, log) = (build.to_owned(), stop.clone(), Arc::clone(&log));
            let names = names.clone();
            let spawned = std::thread::Builder::new()
                .name(format!("{name} device"))
                .spawn(move || serve(name, listener, build, stop, log, names));
            if let Err(why) = spawned {
                eprintln!("the guest has no {name}: no thread for it: {why}");
            }
        }
    }
}

fn serve(
    name: &str,
    mut listener: ServedListener,
    build: String,
    stop: Stop,
    log: Arc<dyn Fn(&str) + Send + Sync>,
    names: Names,
) {
    match name {
        AUDIO => {
            // Every app plays as the subsystem's one line, which has this program's icon.
            let names = MixerNames {
                shared_label: Box::leak(names.sound.into_boxed_str()),
                session_prefix: Box::leak(names.sound_identity.into_boxed_str()),
                program: |_, _| None,
                icon_group: 0,
            };
            let device: Arc<dyn AudioDevice> = Arc::new(DefaultOutput::new(
                Arc::clone(&log),
                AppVolumes::new(),
                names,
            ));
            let listener: &mut dyn Listener = &mut listener;
            dsx_hal::audio::serve_port(listener, device, &build, &stop, log);
        }
        VIDEO => {
            let probe_log = Arc::clone(&log);
            let decoders = MediaFoundationDecoders::lazy(
                Box::new(move |line: &str| probe_log(line)),
                // What the decoders let go of goes back to Windows at once.
                Box::new(compact_heaps),
                // Each stream's pictures go in the memory its own connection maps.
                Box::new(|| Err("the guest's pictures go in each connection's memory".into())),
            );
            dsx_hal::video::serve(Box::new(listener), Arc::new(decoders), build, stop, log);
        }
        CAMERA => {
            let camera_log = Arc::clone(&log);
            let cameras = MediaFoundationCameras::new(Box::new(move |line: &str| camera_log(line)));
            let cameras = Arc::new(cameras);
            dsx_hal::camera::serve(Box::new(listener), cameras, build, &names.guest, stop, log);
        }
        _ => {
            let sensors = WindowsSensors::hearing_display_changes("Host");
            dsx_hal::sensors::serve(Box::new(listener), Arc::new(sensors), build, stop, log);
        }
    }
}

/// Has the process's heaps give Windows back the free memory they hold: what a video's decoder
/// and Media Foundation took is freed into them, and a heap keeps it until it is asked.
fn compact_heaps() {
    use windows_sys::Win32::System::Memory::{GetProcessHeaps, HeapCompact};
    let mut heaps = [std::ptr::null_mut(); 64];
    // SAFETY: room for so many handles.
    let count = unsafe { GetProcessHeaps(heaps.len() as u32, heaps.as_mut_ptr()) } as usize;
    for &heap in &heaps[..count.min(heaps.len())] {
        // SAFETY: a heap of this process; compacting it changes no block in use.
        unsafe { HeapCompact(heap, 0) };
    }
}

/// When the program is started to find which video formats this computer decodes: the answer,
/// to print. The decoders ask that of a child, so a driver that fails takes only the child down.
pub fn probe(arguments: &[std::ffi::OsString]) -> Option<String> {
    let first = arguments.first()?.to_str()?;
    (first == dsx_hal::video::PROBE_ARGUMENT).then(dsx_hal::video::host::probe_here)
}
