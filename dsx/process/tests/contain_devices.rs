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
//! What Windows opens for no program in a container is lent from outside
//! ([`dsx_process::lent_devices`]). A device of the test's own stands for one, which is a pipe that answers what it
//! is told: the program inside is refused it by its path, has it by its number in the list, and then
//! reads and writes it with calls that overlap, as it does a serial port and a device on USB.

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
    use dsx_hal::plugged::Host;
    use dsx_hal::serial::{Port, Told, ENODEV, MOST};
    use dsx_hal::video::host::MediaFoundationDecoders;
    use dsx_hal::video::{Codec, VideoDecoders, ALL_CODECS};
    use dsx_process::contain::Container;
    use dsx_process::lent_devices::{self, Lending};
    use dsx_process::link_listener::{Carries, LinkListener};
    use dsx_transport::Listener;
    use std::fs::{File, OpenOptions};
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;
    use std::sync::{Arc, Mutex};
    use std::time::Duration;
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Foundation::{ERROR_ACCESS_DENIED, ERROR_IO_PENDING};
    use windows_sys::Win32::Security::Authorization::ConvertStringSidToSidW;
    use windows_sys::Win32::Security::CheckTokenCapability;
    use windows_sys::Win32::Storage::FileSystem::{ReadFile, WriteFile, FILE_FLAG_OVERLAPPED};
    use windows_sys::Win32::System::IO::{GetOverlappedResult, OVERLAPPED};

    const NAME: &str = "x_fr7_the_kernels_process_finds_and_opens_devices_in_the_container";
    /// Set for the run inside the container, with what was found outside.
    const FOUND: &str = "DSX_TEST_DEVICES_FOUND_OUTSIDE";
    /// Set for it too, with the number of the process that lends it the test's device.
    const LENT_BY: &str = "DSX_TEST_DEVICES_LENT_BY";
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
            lent(&std::env::var(LENT_BY).unwrap());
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
        std::env::set_var(LENT_BY, Lending::for_kernel());
        let device = Played::of(&Lending::for_kernel());
        device.begin();
        let _lending = Lending::start_with(&contained, device, |_| Ok(Box::new(()))).unwrap();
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
        let text = format!("{}\n{}", names.join(" "), list_text(&cameras));
        (formats, cameras, text)
    }

    /// The test's device, and where it is.
    #[derive(Clone)]
    struct Played(String);

    fn port(path: &str) -> Port {
        Port {
            path: path.to_owned(),
            vendor: 0x0403,
            product: 0x6001,
            modem: false,
            adapter: path.to_owned(),
            interface: 0,
            name: "Played".to_owned(),
            serial: String::new(),
            label: String::new(),
        }
    }

    fn opened(path: &str) -> std::io::Result<File> {
        (OpenOptions::new().read(true).write(true))
            .custom_flags(FILE_FLAG_OVERLAPPED)
            .open(path)
    }

    impl Host for Played {
        type Item = Port;
        type Given = File;
        const MOST: usize = MOST;

        fn now(&self) -> std::io::Result<Vec<Port>> {
            Ok(vec![port(&self.0)])
        }

        fn open(&self, port: &Port) -> std::io::Result<File> {
            opened(&port.path)
        }

        fn frame(shown: &[(u32, Port)]) -> Vec<u8> {
            Told::Ports(shown).frame()
        }
    }

    impl Played {
        fn of(process: &str) -> Played {
            Played(format!(r"\\.\pipe\dsx-test-device-{process}"))
        }

        /// Begins to answer. It lasts as long as this process.
        fn begin(&self) {
            let mut listener = LinkListener::bind(&self.0, Carries::Bytes, None).unwrap();
            std::thread::spawn(move || {
                while let Ok(mut connection) = listener.accept(None) {
                    while let Ok(bytes) = connection.recv(None) {
                        if connection.send(&bytes).is_err() {
                            break;
                        }
                    }
                }
            });
        }
    }

    /// A call that overlaps: what Windows says at once, and what it came to.
    fn overlapped(
        file: &File,
        over: &mut OVERLAPPED,
        call: impl FnOnce(*mut OVERLAPPED) -> i32,
    ) -> bool {
        let done = call(over);
        let error = std::io::Error::last_os_error().raw_os_error();
        assert!(
            done != 0 || error == Some(ERROR_IO_PENDING as i32),
            "{}: {error:?}",
            file.as_raw_handle() as usize
        );
        done != 0
    }

    fn came_to(file: &File, over: &OVERLAPPED) -> usize {
        let mut count = 0;
        // SAFETY: a call on this file that `over` was given to, which stays until it is done.
        let done = unsafe { GetOverlappedResult(file.as_raw_handle(), over, &mut count, 1) };
        assert_ne!(done, 0, "{}", std::io::Error::last_os_error());
        count as usize
    }

    /// What is lent from outside, in the kernel's process.
    fn lent(by: &str) {
        let Played(path) = Played::of(by);
        let refused = opened(&path).unwrap_err().raw_os_error();
        assert_eq!(refused, Some(ERROR_ACCESS_DENIED as i32), "by its path");

        let mut lists = Vec::new();
        lent_devices::follow(by, |list| {
            lists.push(list.to_vec());
            false
        })
        .unwrap();
        assert_eq!(lists, [Told::Ports(&[(0, port(&path))]).frame()]);

        for id in [1, 7, u32::MAX] {
            assert_eq!(lent_devices::open(by, id).err(), Some(ENODEV), "{id}");
        }

        let file = lent_devices::open(by, 0).unwrap();
        let (mut reading, mut writing) = (OVERLAPPED::default(), OVERLAPPED::default());
        // Each call has an event of its own, as both wait on one file.
        let events = [(); 2].map(|()| event());
        reading.hEvent = events[0].as_raw_handle();
        writing.hEvent = events[1].as_raw_handle();
        let mut bytes = [0u8; 16];
        let told = b"heard";
        // The read is there first, with nothing to read yet.
        let at_once = overlapped(&file, &mut reading, |over| {
            // SAFETY: an open file, and room that stays until the call is done, as below.
            unsafe {
                ReadFile(
                    file.as_raw_handle(),
                    bytes.as_mut_ptr(),
                    bytes.len() as u32,
                    std::ptr::null_mut(),
                    over,
                )
            }
        });
        assert!(!at_once, "it read before anything was written");
        overlapped(&file, &mut writing, |over| {
            // SAFETY: as above.
            unsafe {
                WriteFile(
                    file.as_raw_handle(),
                    told.as_ptr(),
                    told.len() as u32,
                    std::ptr::null_mut(),
                    over,
                )
            }
        });
        assert_eq!(came_to(&file, &writing), told.len());
        let count = came_to(&file, &reading);
        assert_eq!(&bytes[..count], told);
    }

    fn event() -> std::os::windows::io::OwnedHandle {
        use std::os::windows::io::FromRawHandle;
        // SAFETY: an event without a name, just made and nobody else's.
        unsafe {
            let made = windows_sys::Win32::System::Threading::CreateEventW(
                std::ptr::null(),
                1,
                0,
                std::ptr::null(),
            );
            assert!(!made.is_null());
            std::os::windows::io::OwnedHandle::from_raw_handle(made)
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
        // The leave to use a camera, by its name and by the kind of the device.
        for capability in [
            "S-1-15-3-1024-4131216513-4266103714-3944869821-2853506808-3373049249-4035912394-2659877950-3593780078",
            "S-1-15-3-3845273463-1331427702-1186551195-1148109977",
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
