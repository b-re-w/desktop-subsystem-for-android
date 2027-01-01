//! The guest's devices on Linux: the sound and the microphone through PipeWire (its PulseAudio
//! server, `pipewire-pulse`, which every Linux desktop's sound speaks), the video codecs
//! through Video4Linux2's memory-to-memory decoders, the cameras through Video4Linux2 (else the
//! desktop's camera portal, which also hands them over through PipeWire), and the sensors
//! through the kernel's IIO devices (else iio-sensor-proxy).
//!
//! Each device is opened when a connection of the guest wants it and closed when none does, and
//! each is followed by what the host says of it: the sound server's own stream callbacks, the
//! camera nodes' appearance in `/dev` and the portal's signals, an IIO buffer's samples. Nothing
//! is read on a timer.
//!
//! Each app's sound plays as that app in the desktop's sound mixer, under its desktop entry and
//! its icon, at the volume the guest gives it, and a volume the user sets there goes back to the
//! guest. Which app each output plays comes from the host's service over a Unix socket of its
//! own ([`Names::app_audio`]), which this program connects to when the guest first opens its
//! sound.
//!
//! An IIO device tells of a new reading only through its buffer, and setting a buffer up
//! writes files only root may write. The host's service that may do it lends this program the
//! open device node over its socket ([`Names::sensor_buffers`]). Without one, a sensor that
//! reports continuously is read at the rate the app asks for, which is the rate the guest
//! reports it at, and one that reports only on change comes from iio-sensor-proxy's signals.

use super::{app_name, FollowingApps, Log, AUDIO, CAMERA, VIDEO};
use dsx_base::identity::Identity;
use dsx_hal::app_audio::AppVolumes;
use dsx_hal::audio::host::{MixerNames, PulseAudio};
use dsx_hal::audio::AudioDevice;
use dsx_hal::camera::host::portal::HostCameras;
use dsx_hal::plugged::Plugged;
use dsx_hal::sensors::host::lend::SocketLender;
use dsx_hal::sensors::host::LinuxSensors;
use dsx_hal::usb;
#[cfg(not(feature = "pattern-video"))]
use dsx_hal::video::host::V4l2Decoders;
use dsx_kernel::links::served::ServedListener;
use dsx_transport::stream::{shut_down_both_ways, FramedConnection, StreamSocket};
use dsx_transport::{Connection, Listener, Stop};
use std::io::{self, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

/// What the subsystem calls things the user sees, and where the host's services are.
#[derive(Clone)]
pub struct Names {
    /// The guest, in the lines the log has of it and in the camera's prompts.
    pub guest: String,
    /// The subsystem's product name, which the camera portal shows the user.
    pub product: String,
    /// The guest's sound in the desktop's mixer: the name sound that no single app plays is
    /// listed under.
    pub sound: String,
    /// The subsystem's desktop entry id, which the mixer and the portals know it by, and the
    /// icon of the sound no single app plays.
    pub sound_identity: String,
    /// What each app's desktop entry id starts with, before its package name.
    pub app_prefix: String,
    /// The Unix socket of the host's service that says which app each output of the guest's
    /// sound plays, and takes the volumes the user sets; without it every app plays as one.
    pub app_audio: Option<String>,
    /// The Unix socket of the host's service that is told where the guest's programs listen for
    /// connections.
    pub listening_ports: Option<String>,
    /// The Unix socket of the host's service that asks what the guest's memory is, when the
    /// user's memory is counted.
    pub kernel_memory: Option<String>,
    /// The icon theme folder the apps' icons are installed in (`<folder>/<size>x<size>/apps`),
    /// whose icons the apps' lines show.
    pub app_programs: Option<PathBuf>,
    /// The Unix socket of the host's service that lends IIO buffers.
    pub sensor_buffers: Option<PathBuf>,
    /// Whether the guest has the host's devices on USB. One that is a sandbox has none.
    pub lends_usb: bool,
}

impl Default for Names {
    fn default() -> Self {
        Names {
            guest: "the guest".to_owned(),
            product: "Desktop Subsystem".to_owned(),
            sound: "Guest".to_owned(),
            sound_identity: "dsx".to_owned(),
            app_prefix: "dsx.".to_owned(),
            app_audio: None,
            listening_ports: None,
            kernel_memory: None,
            app_programs: None,
            sensor_buffers: None,
            lends_usb: false,
        }
    }
}

/// What each app's desktop entry id starts with, once the sound is served.
static APP_PREFIX: OnceLock<String> = OnceLock::new();
/// The icon of the sound no single app plays, once the sound is served.
static SHARED_ICON: OnceLock<String> = OnceLock::new();

/// The sizes an icon theme keeps an app's icon at.
const THEME_SIZES: [u32; 13] = [16, 22, 24, 32, 36, 48, 64, 72, 96, 128, 192, 256, 512];

/// An app's desktop entry id: the prefix, then its package name.
fn app_id(package: &str) -> String {
    let prefix = APP_PREFIX.get().map_or("", String::as_str);
    format!("{prefix}{package}")
}

/// An app's icon name: its own where the theme `theme` has it at any size, else the
/// subsystem's.
fn app_icon(package: &str, theme: Option<&Path>) -> String {
    let shared = || SHARED_ICON.get().cloned().unwrap_or_default();
    if !app_name(package) {
        return shared();
    }
    let id = app_id(package);
    let installed = theme.is_some_and(|theme| {
        THEME_SIZES.into_iter().any(|size| {
            theme
                .join(format!("{size}x{size}"))
                .join("apps")
                .join(format!("{id}.png"))
                .is_file()
        })
    });
    if installed {
        id
    } else {
        shared()
    }
}

/// A text the process keeps for as long as it runs, as the sound's names are.
fn kept(text: &str) -> &'static str {
    Box::leak(text.to_owned().into_boxed_str())
}

/// What this host serves beside the devices of every host. Its serial ports are terminals of the guest's kind
/// already, which the guest does not have yet.
#[cfg_attr(feature = "played-serial", allow(dead_code))]
pub(super) const MORE: &[&str] = &[usb::LINK];

/// Serves the device the guest calls `name` on this thread, as long as the process lasts.
pub(super) fn serve(
    name: &str,
    listener: ServedListener,
    build: String,
    stop: Stop,
    log: Log,
    names: Names,
) {
    let identity = Identity {
        guest: kept(&names.guest),
        product: kept(&names.product),
        short: kept(&names.product),
        desktop_id: kept(&names.sound_identity),
    };
    match name {
        AUDIO => {
            let _ = APP_PREFIX.set(names.app_prefix.clone());
            let _ = SHARED_ICON.set(names.sound_identity.clone());
            let volumes = AppVolumes::new();
            let mixer = MixerNames {
                subsystem: identity.short,
                shared_label: kept(&names.sound),
                shared_id: identity.desktop_id,
                shared_icon: identity.desktop_id,
                app_id,
                app_icon,
            };
            let mut device = PulseAudio::new(Arc::clone(&volumes), mixer);
            if let Some(theme) = &names.app_programs {
                device = device.with_icon_theme(theme.clone());
            }
            let device: Arc<dyn AudioDevice> = Arc::new(device);
            let mut listener = FollowingApps::new(
                listener,
                names.app_audio.clone(),
                volumes,
                build.clone(),
                Arc::clone(&log),
                Arc::new(connect_service),
            );
            let listener: &mut dyn Listener = &mut listener;
            dsx_hal::audio::serve_port(listener, device, &build, &stop, log);
        }
        VIDEO => {
            #[cfg(not(feature = "pattern-video"))]
            let decoders = V4l2Decoders::new(Arc::clone(&log));
            #[cfg(feature = "pattern-video")]
            let decoders = dsx_hal::video_pattern::PatternDecoders;
            dsx_hal::video::serve(Box::new(listener), Arc::new(decoders), build, stop, log);
        }
        CAMERA => {
            let cameras = Arc::new(HostCameras::new(Arc::clone(&log), identity));
            dsx_hal::camera::serve(Box::new(listener), cameras, build, &names.guest, stop, log);
        }
        usb::LINK => serve_usb(listener, &stop, log, names.lends_usb),
        _ => {
            let lender = SocketLender::new(names.sensor_buffers.clone(), build.clone());
            let sensors = LinuxSensors::new(Box::new(lender));
            dsx_hal::sensors::serve(Box::new(listener), Arc::new(sensors), build, stop, log);
        }
    }
}

/// Serves the devices on USB. In a container the program that started it opens each
/// ([`dsx_kernel::pressure::open_usb`]).
fn serve_usb(listener: ServedListener, stop: &Stop, log: Log, lends: bool) {
    if !lends {
        let none = super::own_devices(Plugged::new(usb::Without));
        return super::serve_kernel(usb::LINK, listener, stop, log, none);
    }
    let opens = match crate::contain::contained() {
        true => dsx_kernel::pressure::open_usb,
        false => usb::host::open_here,
    };
    let devices = Plugged::new(usb::host::Computer::new(opens));
    // The host tells of those that come and go for as long as this lasts.
    let changes = usb::host::follow(devices.teller());
    if let Err(why) = &changes {
        log(&format!(
            "usb: a device that comes later is not seen: {why}"
        ));
    }
    let serve = super::own_devices(devices);
    super::serve_kernel(usb::LINK, listener, stop, log, serve);
}

/// A connection to the host's service over its Unix socket at `place`, in the protocol's frames.
pub(crate) fn connect_service(place: &str) -> io::Result<Box<dyn Connection>> {
    let stream = dsx_transport::socket_path::connect(place)?;
    Ok(Box::new(FramedConnection::new(UnixSocket(stream))))
}

/// A Unix socket as a stream the protocol's frames go over.
struct UnixSocket(UnixStream);

impl Read for UnixSocket {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.0.read(buffer)
    }
}

impl Write for UnixSocket {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}

impl StreamSocket for UnixSocket {
    fn set_read_timeout(&mut self, timeout: Option<Duration>) -> io::Result<()> {
        self.0.set_read_timeout(timeout)
    }

    fn shutdown(&mut self) {
        shut_down_both_ways(|how| self.0.shutdown(how));
    }

    fn try_clone(&self) -> io::Result<Self> {
        self.0.try_clone().map(UnixSocket)
    }
}

#[cfg(test)]
mod tests {
    use super::{app_icon, app_id, APP_PREFIX, SHARED_ICON};

    #[test]
    fn fr49_each_apps_sound_is_listed_under_its_own_desktop_entry() {
        let _ = APP_PREFIX.set("org.example.Guest.".to_owned());
        let _ = SHARED_ICON.set("org.example.Guest".to_owned());
        let prefix = APP_PREFIX.get().unwrap().clone();
        assert_eq!(
            app_id("com.example.player"),
            format!("{prefix}com.example.player")
        );
        // Without its icon in the theme, the app's line shows the subsystem's.
        let shared = SHARED_ICON.get().unwrap().clone();
        assert_eq!(app_icon("com.example.player", None), shared);
        // A name that is not an app's never names a file.
        assert_eq!(app_icon("../../etc/passwd", None), shared);
    }
}
