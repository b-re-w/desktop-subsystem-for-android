//! The host's cameras and its microphone as one process of the guest has them, where the user has switches
//! for each app ([`dsx_base::allowed`]).
//!
//! A subsystem whose driver knows which process asks gives it a device through [`ForProcess`]. Those of an
//! app that may not use the device are refused before the host is asked, so nothing of the host's, such as
//! the light of a camera, goes on. What only plays or lists is as it is without the switches.

use std::sync::Arc;

use dsx_base::allowed::{Allowed, Use};

use crate::audio::{
    AudioDevice, CaptureSink, OutputWatch, Playback, Recording, SharedBuffer, SpeakerLayout,
    SpeakerSink,
};
use crate::camera::{Camera, CameraStream, CameraWatch, Cameras, Frame, Mode};

/// A device of the host's for `process`.
pub struct ForProcess<D> {
    device: D,
    allowed: Arc<Allowed>,
    process: u64,
}

impl<D> ForProcess<D> {
    pub fn new(device: D, allowed: Arc<Allowed>, process: u64) -> Self {
        Self {
            device,
            allowed,
            process,
        }
    }

    fn check(&self, one: Use) -> Result<(), String> {
        (self.allowed.check(self.process, one))
            .map_err(|_| format!("the user does not allow this app the {}", one.name()))
    }
}

impl<D: Cameras> Cameras for ForProcess<D> {
    fn list(&self) -> Vec<Camera> {
        self.device.list()
    }

    fn watch(&self, changed: Box<dyn Fn() + Send + Sync>) -> Result<CameraWatch, String> {
        self.device.watch(changed)
    }

    fn open(&self, id: &str, mode: Mode, fps: u32) -> Result<Box<dyn CameraStream>, String> {
        self.check(Use::Camera)?;
        self.device.open(id, mode, fps)
    }

    fn encode_jpeg(&self, frame: &Frame, quality: u8) -> Result<Vec<u8>, String> {
        self.device.encode_jpeg(frame, quality)
    }
}

impl<D: AudioDevice> AudioDevice for ForProcess<D> {
    fn play(&self, name: &str, source: SharedBuffer) -> Result<Box<dyn Playback>, String> {
        self.device.play(name, source)
    }

    fn record(&self, name: &str, sink: CaptureSink) -> Result<Box<dyn Recording>, String> {
        self.check(Use::Microphone)?;
        self.device.record(name, sink)
    }

    fn output_speakers(&self) -> SpeakerLayout {
        self.device.output_speakers()
    }

    fn watch_output(&self, changed: SpeakerSink) -> Result<Box<dyn OutputWatch>, String> {
        self.device.watch_output(changed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dsx_base::allowed::Grants;
    use std::sync::atomic::{AtomicU32, Ordering};

    /// Devices that count how often they are opened, and are never there.
    #[derive(Default)]
    struct Counts(Arc<AtomicU32>);

    impl Counts {
        fn opened<T>(&self) -> Result<T, String> {
            self.0.fetch_add(1, Ordering::Relaxed);
            Err("none is there".into())
        }
    }

    impl Cameras for Counts {
        fn list(&self) -> Vec<Camera> {
            Vec::new()
        }
        fn watch(&self, _: Box<dyn Fn() + Send + Sync>) -> Result<CameraWatch, String> {
            Err("nothing changes".into())
        }
        fn open(&self, _: &str, _: Mode, _: u32) -> Result<Box<dyn CameraStream>, String> {
            self.opened()
        }
        fn encode_jpeg(&self, _: &Frame, _: u8) -> Result<Vec<u8>, String> {
            Err("no picture".into())
        }
    }

    impl AudioDevice for Counts {
        fn play(&self, _: &str, _: SharedBuffer) -> Result<Box<dyn Playback>, String> {
            Err("no speaker".into())
        }
        fn record(&self, _: &str, _: CaptureSink) -> Result<Box<dyn Recording>, String> {
            self.opened()
        }
    }

    #[test]
    fn x_fr34_a_device_is_opened_only_for_an_app_that_may_use_it() {
        let allowed = Arc::new(Allowed::new());
        let mode = Mode {
            width: 640,
            height: 480,
            min_fps: 1,
            max_fps: 30,
        };
        for one in [Use::Camera, Use::Microphone] {
            let mut grants = Grants::default();
            grants.set(one, true);
            allowed.begins(1, grants);
            let counts = Counts::default();
            let opened = counts.0.clone();
            let device = ForProcess::new(counts, allowed.clone(), 1);
            let camera = device.open("0", mode, 30).err().unwrap();
            let microphone = device.record("app", Box::new(|_| {})).err().unwrap();
            assert_eq!(camera.contains("does not allow"), one != Use::Camera);
            assert_eq!(
                microphone.contains("does not allow"),
                one != Use::Microphone
            );
            assert_eq!(opened.load(Ordering::Relaxed), 1);
        }
    }
}
