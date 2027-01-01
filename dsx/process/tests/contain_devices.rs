//! What the kernel's process does with the host's devices from inside the container: it asks a
//! child of its own program which video formats the computer decodes and which cameras it has, and
//! opens them itself.
//!
//! The program is `main` itself and not a test of the usual kind, since that child is this very
//! program with an argument of the HAL's. On a computer with neither a video decoder nor a camera,
//! as in CI, the child still has to answer, and the token still has to hold the leave to use a
//! camera. On one that has them, the same are found inside as outside, and each gives a picture
//! or a decoder.
//!
//! The serial ports of adapters on USB are found and opened inside as outside too, which sets their DTR and
//! RTS for a moment. Only an adapter shows whether the container is let to one: a path with no port behind
//! it is not found, with the leave and without. With `DSX_TEST_EVERY_PORT` set every port of the computer is
//! tried inside, and what Windows answers is said and not judged. One over Bluetooth calls its device then.

#[cfg(windows)]
fn main() {
    inside_and_outside::main();
}

#[cfg(not(windows))]
fn main() {}

#[cfg(windows)]
mod inside_and_outside {
    use dsx_hal::camera::host::MediaFoundationCameras;
    use dsx_hal::camera::{list_text, Camera, Cameras};
    use dsx_hal::serial::host::{paths, Computer};
    use dsx_hal::serial::{Host, Port};
    use dsx_hal::video::host::MediaFoundationDecoders;
    use dsx_hal::video::{Codec, VideoDecoders, ALL_CODECS};
    use dsx_process::contain::Container;
    use std::sync::{Arc, Mutex};
    use std::time::Duration;
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Authorization::ConvertStringSidToSidW;
    use windows_sys::Win32::Security::CheckTokenCapability;

    const NAME: &str = "x_fr7_the_kernels_process_finds_and_opens_devices_in_the_container";
    /// Set for the run inside the container, with what was found outside.
    const FOUND: &str = "DSX_TEST_DEVICES_FOUND_OUTSIDE";
    /// Has the run inside try every port, for whoever runs this by hand.
    const EVERY_PORT: &str = "DSX_TEST_EVERY_PORT";
    /// Has this program fail as a driver may make a child fail.
    const FAIL: &str = "--fail";
    const FAILED: i32 = 7;

    /// What the HALs log.
    #[derive(Clone, Default)]
    struct Lines(Arc<Mutex<Vec<String>>>);

    impl Lines {
        fn log(&self) -> Box<dyn Fn(&str) + Send + Sync> {
            let lines = self.clone();
            Box::new(move |line| {
                eprintln!("{line}");
                lines.0.lock().unwrap().push(line.to_owned());
            })
        }

        fn has(&self, part: &str) -> bool {
            self.0
                .lock()
                .unwrap()
                .iter()
                .any(|line| line.contains(part))
        }
    }

    pub fn main() {
        let given: Vec<_> = std::env::args_os().skip(1).collect();
        if let Some(answer) = dsx_process::devices::child_answer(&given) {
            return print!("{answer}");
        }
        if given.first().is_some_and(|first| first == FAIL) {
            eprintln!("as told");
            std::process::exit(FAILED);
        }
        if let Some(outside) = std::env::var_os(FOUND) {
            return inside(outside.to_str().unwrap());
        }
        // The harness's own questions, which this program has no use for.
        if given.iter().any(|argument| argument == "--list") {
            return println!("{NAME}: test");
        }
        let (_, _, found) = find();
        let container = format!("dsx.test.devices.{}", std::process::id());
        let program = std::env::current_exe().unwrap();
        let programs = program.parent().unwrap();
        let contained = Container::open(&container).unwrap();
        // This program has no other thread now that reads the environment.
        std::env::set_var(FOUND, found);
        let ended = contained
            .admit(programs)
            .and_then(|()| contained.start(&program, &[])?.wait());
        let dismissed = contained.dismiss(programs);
        let removed = Container::remove(&container);
        assert_eq!(ended.unwrap(), 0, "the run inside the container failed");
        dismissed.unwrap();
        removed.unwrap();
        println!("test {NAME} ... ok");
    }

    /// The devices as the kernel's process finds them, and both lists as text.
    fn find() -> (Vec<Codec>, Vec<Camera>, String) {
        let lines = Lines::default();
        let formats: Vec<Codec> = decoders(&lines)
            .capabilities()
            .into_iter()
            .map(|format| format.codec)
            .collect();
        for codec in ALL_CODECS {
            let said = [
                format!("gpu {}", codec.name()),
                format!("no {}:", codec.name()),
            ];
            assert!(
                said.iter().any(|said| lines.has(said)),
                "the child did not say whether {} is decoded",
                codec.name()
            );
        }
        let cameras = MediaFoundationCameras::new(lines.log()).list();
        // With none, it is because Windows was asked and has none, and for no other reason.
        assert!(
            !cameras.is_empty() || lines.has("no camera is offered: Windows lists none"),
            "the cameras were not listed"
        );
        let names: Vec<_> = formats.iter().map(|codec| codec.name()).collect();
        let text = format!(
            "{}\n{}\n{}",
            names.join(" "),
            list_text(&cameras),
            ports().join("\n")
        );
        (formats, cameras, text)
    }

    /// The adapters' ports, each with whether it opens here: another program may have it.
    fn ports() -> Vec<String> {
        let ports = Computer.now().unwrap();
        (ports.iter())
            .map(|port| format!("{} {}", port.path, opens(port)))
            .collect()
    }

    fn opens(port: &Port) -> String {
        match Computer.open(port) {
            Ok(_) => "opens".to_owned(),
            Err(why) => why.to_string(),
        }
    }

    fn decoders(lines: &Lines) -> MediaFoundationDecoders {
        MediaFoundationDecoders::lazy(
            lines.log(),
            Box::new(|| {}),
            Box::new(|| Err("no memory is shared for pictures in this test".into())),
        )
    }

    fn inside(outside: &str) {
        // The leave to use a camera, by its name and by the kind of the device, and a serial port.
        for capability in [
            "S-1-15-3-1024-4131216513-4266103714-3944869821-2853506808-3373049249-4035912394-2659877950-3593780078",
            "S-1-15-3-3845273463-1331427702-1186551195-1148109977",
            // The kind of a serial port.
            "S-1-15-3-2262880736-298877065-582812-1931423806",
        ] {
            assert!(holds(capability), "the container has no {capability}");
        }
        let failed = dsx_base::child_probe::run_self(&[FAIL.to_owned()], Duration::from_secs(30));
        assert_eq!(
            failed,
            Err(format!("the child process ended with {FAILED:#x}: as told"))
        );

        let (formats, cameras, found) = find();
        assert_eq!(
            found, outside,
            "other devices are found inside than outside"
        );
        if std::env::var_os(EVERY_PORT).is_some() {
            for path in paths().unwrap() {
                let port = Port {
                    path,
                    vendor: 0,
                    product: 0,
                    modem: false,
                    adapter: String::new(),
                    interface: 0,
                    name: String::new(),
                    serial: String::new(),
                };
                println!("inside: {} {}", port.path, opens(&port));
            }
        }
        // Windows tells of ports that come inside too.
        drop(dsx_hal::serial::host::Changes::new(|| {}).unwrap());
        let lines = Lines::default();
        let decoders = decoders(&lines);
        for codec in formats {
            if let Err(why) = decoders.open(codec, 1280, 720) {
                panic!("{} does not open in the container: {why}", codec.name());
            }
        }
        let host = MediaFoundationCameras::new(lines.log());
        drop(host.watch(Box::new(|| {})).unwrap());
        for camera in cameras.iter().filter(|camera| !camera.blocked) {
            let Some(mode) = camera.modes.first() else {
                continue;
            };
            let picture = host
                .open(&camera.id, *mode, mode.max_fps)
                .and_then(|mut stream| stream.next());
            if let Err(why) = picture {
                panic!("{} gives no picture in the container: {why}", camera.name);
            }
        }
    }

    /// Whether this process's token has the capability `sid`.
    fn holds(sid: &str) -> bool {
        let text: Vec<u16> = sid.encode_utf16().chain([0]).collect();
        let (mut capability, mut has) = (std::ptr::null_mut(), 0);
        // SAFETY: the text ends with a zero, both results are this function's, and the identifier
        // is freed once.
        unsafe {
            assert_ne!(ConvertStringSidToSidW(text.as_ptr(), &mut capability), 0);
            let asked = CheckTokenCapability(std::ptr::null_mut(), capability, &mut has);
            assert_ne!(asked, 0, "{}", std::io::Error::last_os_error());
            LocalFree(capability);
        }
        has != 0
    }
}
