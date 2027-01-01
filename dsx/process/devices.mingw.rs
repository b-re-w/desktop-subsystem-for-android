//! The guest's devices on Windows: the sound and the microphone through WASAPI, the video
//! codecs through Media Foundation, the cameras through Media Foundation's capture, the
//! sensors through `Windows.Devices.Sensors`, and the devices on USB and the serial ports of adapters there as any
//! program has them.
//!
//! Windows' privacy settings decide what the guest may use, and Windows shows that this program
//! uses it.
//!
//! Each app's sound plays as that app in Windows' volume mixer, under its name and its icon, at
//! the volume the guest gives it, and a volume the user sets there goes back to the guest. Which
//! app each output plays, and where its icon is, comes from the host's service over a channel of
//! its own ([`Names::app_audio`]), which this program opens when the guest first
//! opens its sound, the service being there by then.

use super::{FollowingApps, Log, AUDIO, CAMERA, VIDEO};
use dsx_hal::app_audio::AppVolumes;
use dsx_hal::audio::host::{DefaultOutput, MixerNames};
use dsx_hal::audio::AudioDevice;
use dsx_hal::camera::host::MediaFoundationCameras;
use dsx_hal::plugged::Plugged;
use dsx_hal::self_run::SelfRun;
use dsx_hal::sensors::host::WindowsSensors;
use dsx_hal::serial::{self, Ports};
use dsx_hal::usb;
use dsx_hal::video::host::MediaFoundationDecoders;
use dsx_kernel::links::served::ServedListener;
use dsx_transport::{Listener, Stop};
use std::sync::Arc;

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
    /// The pipe of the host's service that is told where the guest's programs listen for
    /// connections.
    pub listening_ports: Option<String>,
    /// The pipe of the host's service that asks what the guest's memory is, when the user's
    /// memory is counted.
    pub kernel_memory: Option<String>,
    /// The pipe of the host's service that says which program the guest's processes of a name run
    /// from. Without it they all run from the one program.
    pub guest_programs: Option<String>,
    /// The process that hears of the ends of guest processes ([`crate::told_ends`]).
    pub told_of_ends: Option<String>,
    /// This process hears of them for the one it starts in the container.
    pub hears_ends: bool,
    /// The process outside the container that lends it the host's devices ([`crate::lent_devices`]).
    pub lent_by: Option<String>,
    /// The user whose program the service at those pipes is; `None` for the host's own service.
    pub service_user: Option<String>,
}

impl Names {
    /// What connects to the service at one of those pipes.
    pub fn service_connector(&self) -> super::ConnectService {
        match self.service_user.clone() {
            None => Arc::new(crate::service_pipe::connect),
            Some(user) => {
                Arc::new(move |place| crate::service_pipe::connect_to_users(place, &user))
            }
        }
    }
}

/// What this host serves beside the devices of every host.
#[cfg_attr(feature = "played-serial", allow(dead_code))]
pub(super) const MORE: &[&str] = &[serial::LINK, usb::LINK];

/// Serves the device the guest calls `name` on this thread, as long as the process lasts.
pub(super) fn serve(
    name: &str,
    listener: ServedListener,
    build: String,
    stop: Stop,
    log: Log,
    names: Names,
) {
    match name {
        AUDIO => {
            let volumes = AppVolumes::new();
            let mixer = MixerNames {
                shared_label: Box::leak(names.sound.clone().into_boxed_str()),
                session_prefix: Box::leak(names.sound_identity.clone().into_boxed_str()),
            };
            let device: Arc<dyn AudioDevice> = Arc::new(DefaultOutput::new(
                Arc::clone(&log),
                Arc::clone(&volumes),
                mixer,
            ));
            let mut listener = FollowingApps::new(
                listener,
                names.app_audio.clone(),
                volumes,
                build.clone(),
                Arc::clone(&log),
                names.service_connector(),
            );
            let listener: &mut dyn Listener = &mut listener;
            dsx_hal::audio::serve_port(listener, device, &build, &stop, log);
        }
        VIDEO => {
            let probe_log = Arc::clone(&log);
            let decoders = MediaFoundationDecoders::lazy(
                Box::new(move |line: &str| probe_log(line)),
                // What the decoders let go of goes back to Windows at once.
                Box::new(dsx_base::heap::compact),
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
        serial::LINK => serve_ports(listener, &stop, log, names.lent_by),
        usb::LINK => serve_usb(listener, &stop, log, names.lent_by),
        _ => {
            let sensors = WindowsSensors::hearing_display_changes("Host");
            dsx_hal::sensors::serve(Box::new(listener), Arc::new(sensors), build, stop, log);
        }
    }
}

/// Serves the serial ports. In a container Windows opens none of them, whatever the container is let to,
/// so the process outside lends them ([`crate::lent_devices`]). One that is said nothing of such a process
/// has none.
fn serve_ports(listener: ServedListener, stop: &Stop, log: Log, lent_by: Option<String>) {
    match (crate::contain::contained(), lent_by) {
        (true, Some(by)) => {
            let said = Arc::clone(&log);
            let serve = move |connection| {
                if let Err(why) = crate::lent_devices::serve(&by, connection) {
                    said(&format!("serial: the process outside lends no port: {why}"));
                }
            };
            super::serve_kernel(serial::LINK, listener, stop, log, Arc::new(serve));
        }
        (true, None) => {
            let none = super::own_ports(Ports::new(serial::Without));
            super::serve_kernel(serial::LINK, listener, stop, log, none);
        }
        (false, _) => {
            let ports = Ports::new(serial::host::Computer);
            // Windows tells of those that come and go for as long as this lasts.
            let changes = serial::host::follow(ports.teller());
            if let Err(why) = &changes {
                log(&format!(
                    "serial: a port that comes later is not seen: {why}"
                ));
            }
            super::serve_kernel(serial::LINK, listener, stop, log, super::own_ports(ports));
        }
    }
}

/// Serves the devices on USB, as the ports.
fn serve_usb(listener: ServedListener, stop: &Stop, log: Log, lent_by: Option<String>) {
    let serve: super::ServeOne = match (crate::contain::contained(), lent_by) {
        (true, Some(by)) => {
            let users = crate::lent_devices::users(by.clone());
            let said = Arc::clone(&log);
            Arc::new(move |connection| {
                if let Err(why) = crate::lent_devices::serve_usb(&by, &users, connection) {
                    said(&format!("usb: the process outside lends no device: {why}"));
                }
            })
        }
        (true, None) => super::own_devices(Plugged::new(usb::Without)),
        (false, _) => {
            let devices = Plugged::new(usb::host::Computer::default());
            // Windows tells of those that come and go for as long as this lasts.
            let changes = usb::host::follow(devices.teller());
            if let Err(why) = &changes {
                log(&format!(
                    "usb: a device that comes later is not seen: {why}"
                ));
            }
            let serve = super::own_devices(devices);
            return super::serve_kernel(usb::LINK, listener, stop, log, serve);
        }
    };
    super::serve_kernel(usb::LINK, listener, stop, log, serve);
}

/// When the program is started by a HAL in it to ask a child something: the answer, to print.
/// The video decoders ask which formats this computer decodes and the cameras ask what cameras
/// it has, so a driver that fails takes only the child down and the drivers load into this
/// process only once the guest uses a device.
pub fn child_answer(arguments: &[std::ffi::OsString]) -> Option<String> {
    let (run, arguments) = asked(arguments)?;
    Some(match run {
        SelfRun::VideoFormats => dsx_hal::video::host::probe_here(),
        SelfRun::Cameras => {
            dsx_hal::camera::host::list_here(&dsx_hal::camera::known_links(&arguments))
        }
    })
}

/// The question the program was started with, and its arguments as text.
fn asked(arguments: &[std::ffi::OsString]) -> Option<(SelfRun, Vec<String>)> {
    let arguments: Vec<String> = arguments
        .iter()
        .map(|argument| argument.to_string_lossy().into_owned())
        .collect();
    Some((SelfRun::asked(&arguments)?, arguments))
}

#[cfg(test)]
mod tests {
    use super::asked;
    use dsx_hal::self_run::SelfRun;

    #[test]
    fn fr26_the_kernels_process_answers_what_each_hal_asks_its_own_program() {
        // Answering runs the device's drivers; what is checked here is that the program takes
        // each question for one, before its own arguments, and that the cameras it is told it
        // knows reach the answer.
        for run in SelfRun::ALL {
            let given = [run.argument().into(), r"\\?\usb#a".into()];
            assert_eq!(asked(&given).map(|(asked, _)| asked), Some(run));
        }
        let (_, arguments) = asked(&[SelfRun::Cameras.argument().into(), "usb#a".into()]).unwrap();
        assert_eq!(dsx_hal::camera::known_links(&arguments), ["usb#a"]);
        assert!(asked(&["--memory".into(), "64".into()]).is_none());
        assert!(asked(&[]).is_none());
    }
}
