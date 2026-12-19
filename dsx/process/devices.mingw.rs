//! The guest's devices that the kernel's process uses itself, through the host's own interfaces:
//! its sound and microphone, its video codecs, its cameras and its sensors.
//!
//! Each is a program of the host in this process ([`dsx_kernel::links::served`]): the guest's
//! HAL opens `/dev/host-<name>` and has a connection to it, which no pipe and no other program
//! carries. The program uses the device only while a connection wants it, as the host's other
//! programs do, so Windows' privacy settings decide what the guest may use and Windows shows that
//! this program uses it. Large data (sound, pictures) goes through memory the HAL maps with its
//! connection.
//!
//! Each app's sound plays as that app in Windows' volume mixer, under its name and the icon of
//! its own window program, at the volume the guest gives it, and a volume the user sets there
//! goes back to the guest. Which app each output plays comes from the host's service over a
//! channel of its own ([`Names::app_audio`]), which this program opens when the guest first
//! opens its sound, the service being there by then.

use dsx_hal::app_audio::{follow_service, AppVolumes};
use dsx_hal::audio::host::{DefaultOutput, MixerNames};
use dsx_hal::audio::AudioDevice;
use dsx_hal::camera::host::MediaFoundationCameras;
use dsx_hal::sensors::host::WindowsSensors;
use dsx_hal::video::host::MediaFoundationDecoders;
use dsx_kernel::links::served::{served, Served, ServedListener};
use dsx_transport::{AcceptAgain, Closer, Connection, Listener, Stop, TransportError};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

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
    /// The pipe of the host's service that says which app each output of the guest's sound
    /// plays, and takes the volumes the user sets; without it every app plays as one line.
    pub app_audio: Option<String>,
    /// The folder of the apps' own window programs (`<folder>/<package>/<name>.exe`), whose
    /// icons the apps' lines show.
    pub app_programs: Option<PathBuf>,
    /// The resource ID of the icon group in those programs.
    pub icon_group: u16,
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
    listener: ServedListener,
    build: String,
    stop: Stop,
    log: Arc<dyn Fn(&str) + Send + Sync>,
    names: Names,
) {
    match name {
        AUDIO => {
            let volumes = AppVolumes::new();
            let _ = APP_PROGRAMS.set(names.app_programs.clone());
            let mixer = MixerNames {
                shared_label: Box::leak(names.sound.clone().into_boxed_str()),
                session_prefix: Box::leak(names.sound_identity.clone().into_boxed_str()),
                program: app_program,
                icon_group: names.icon_group,
            };
            let device: Arc<dyn AudioDevice> = Arc::new(DefaultOutput::new(
                Arc::clone(&log),
                Arc::clone(&volumes),
                mixer,
            ));
            let mut listener = FollowingApps {
                listener,
                place: names.app_audio.clone(),
                following: Arc::new(AtomicBool::new(false)),
                volumes,
                build: build.clone(),
                log: Arc::clone(&log),
            };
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

/// The folder of the apps' window programs, once the sound is served.
static APP_PROGRAMS: OnceLock<Option<PathBuf>> = OnceLock::new();

/// Whether `name` is a name the guest gives an app: letters, digits, `_` and `.`, which names
/// a folder of the apps' programs and nothing outside it.
fn app_name(name: &str) -> bool {
    (1..=255).contains(&name.len())
        && !name.starts_with('.')
        && !name.contains("..")
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'.')
}

/// The window program of the app `package`: the program in its folder, the newest when it has
/// more than one. `None` when it has none, and its line shows this program's icon.
fn app_program(package: &str, _label: &str) -> Option<PathBuf> {
    let folder = APP_PROGRAMS.get()?.as_deref()?.join(package);
    if !app_name(package) {
        return None;
    }
    newest_program(&folder)
}

fn newest_program(folder: &Path) -> Option<PathBuf> {
    std::fs::read_dir(folder)
        .ok()?
        .filter_map(Result::ok)
        .filter(|entry| entry.path().extension().is_some_and(|ext| ext == "exe"))
        .filter_map(|entry| Some((entry.metadata().ok()?.modified().ok()?, entry.path())))
        .max_by_key(|(modified, _)| *modified)
        .map(|(_, path)| path)
}

/// The sound's listener, which starts following the apps' outputs from the service when the
/// guest opens its sound and nothing follows them.
struct FollowingApps {
    listener: ServedListener,
    place: Option<String>,
    following: Arc<AtomicBool>,
    volumes: Arc<AppVolumes>,
    build: String,
    log: Arc<dyn Fn(&str) + Send + Sync>,
}

impl FollowingApps {
    fn follow(&self) {
        let Some(place) = self.place.clone() else {
            return;
        };
        if self.following.swap(true, Ordering::SeqCst) {
            return;
        }
        let following = Arc::clone(&self.following);
        let (volumes, build, log) = (
            Arc::clone(&self.volumes),
            self.build.clone(),
            Arc::clone(&self.log),
        );
        let spawned = std::thread::Builder::new()
            .name("app audio".into())
            .spawn(move || {
                match crate::service_pipe::connect(&place) {
                    Ok(connection) => follow_service(connection, &build, &volumes, app_name, &*log),
                    Err(why) => log(&format!(
                        "app audio: every app plays as one: the service's channel did not open: \
                         {why}"
                    )),
                }
                // The next sound the guest opens tries again.
                following.store(false, Ordering::SeqCst);
            });
        if let Err(why) = spawned {
            self.following.store(false, Ordering::SeqCst);
            (self.log)(&format!(
                "app audio: every app plays as one: no thread to follow them: {why}"
            ));
        }
    }
}

impl Listener for FollowingApps {
    fn accept(&mut self, timeout: Option<Duration>) -> Result<Box<dyn Connection>, TransportError> {
        let connection = self.listener.accept(timeout)?;
        self.follow();
        Ok(connection)
    }

    fn closer(&self) -> Closer {
        self.listener.closer()
    }

    fn watch_accept_again(&mut self, again: Closer) -> AcceptAgain {
        self.listener.watch_accept_again(again)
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
