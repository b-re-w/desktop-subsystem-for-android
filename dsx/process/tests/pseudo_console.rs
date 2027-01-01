//! A host program in a pseudo console, some of whose streams are the console's and some pipes.

#[cfg(windows)]
fn main() -> std::process::ExitCode {
    use dsx_process::pseudo_console::in_console;

    // This program run again, inside the console.
    if let Some(code) = in_console() {
        return code;
    }
    mixed::l_fr18_output_to_a_pipe_and_errors_to_the_console();
    mixed::l_fr18_input_from_a_pipe_and_output_to_the_console();
    mixed::l_fr18_a_program_that_does_not_start_says_why();
    std::process::ExitCode::SUCCESS
}

#[cfg(not(windows))]
fn main() {}

#[cfg(windows)]
mod mixed {
    use dsx_base::background_process::{pipe, BackgroundChild, Console, Start};
    use dsx_process::pseudo_console::PseudoConsole;
    use std::io::{Read, Result, Write};
    use std::os::windows::io::{AsHandle, BorrowedHandle};
    use std::path::{Path, PathBuf};

    fn system(name: &str) -> PathBuf {
        let root = std::env::var_os("SystemRoot").unwrap();
        Path::new(&root).join("System32").join(name)
    }

    fn start(
        console: &PseudoConsole,
        program: &Path,
        line: &str,
        streams: [Option<BorrowedHandle<'_>>; 3],
    ) -> Result<BackgroundChild> {
        console.start(&Start {
            program,
            line,
            folder: None,
            env: &[],
            streams,
            console: Console::None,
            token: None,
            under: None,
        })
    }

    /// A console, and what it showed once it is closed.
    fn console() -> (PseudoConsole, std::thread::JoinHandle<String>) {
        let (console, mut screen) = PseudoConsole::open(25, 80, false).unwrap();
        let shown = std::thread::spawn(move || {
            let mut shown = Vec::new();
            let _ = screen.read_to_end(&mut shown);
            String::from_utf8_lossy(&shown).into_owned()
        });
        (console, shown)
    }

    pub fn l_fr18_output_to_a_pipe_and_errors_to_the_console() {
        let (console, shown) = console();
        let (mut output, writes) = pipe().unwrap();
        let line = "cmd.exe /c echo to-the-pipe& echo to-the-console>&2& exit 5";
        let streams = [None, Some(writes.as_handle()), None];
        let child = start(&console, &system("cmd.exe"), line, streams).unwrap();
        drop(writes);
        let mut text = String::new();
        output.read_to_string(&mut text).unwrap();
        assert_eq!(child.wait_for(None).unwrap(), Some(5));
        console.close();
        let shown = shown.join().unwrap();
        assert_eq!(text, "to-the-pipe\r\n", "{shown}");
        assert!(shown.contains("to-the-console"), "{shown}");
        assert!(!shown.contains("to-the-pipe"), "{shown}");
    }

    pub fn l_fr18_input_from_a_pipe_and_output_to_the_console() {
        let (console, shown) = console();
        let (reads, mut input) = pipe().unwrap();
        let streams = [Some(reads.as_handle()), None, None];
        let line = "findstr.exe hi";
        let child = start(&console, &system("findstr.exe"), line, streams).unwrap();
        drop(reads);
        input.write_all(b"no\r\nhi there\r\n").unwrap();
        drop(input);
        assert_eq!(child.wait_for(None).unwrap(), Some(0));
        console.close();
        let shown = shown.join().unwrap();
        assert!(shown.contains("hi there"), "{shown}");
    }

    pub fn l_fr18_a_program_that_does_not_start_says_why() {
        let (console, _shown) = console();
        let (_output, writes) = pipe().unwrap();
        let streams = [None, Some(writes.as_handle()), None];
        let missing = Path::new(r"C:\no-such-folder\no-such-program.exe");
        let started = start(&console, missing, "no-such-program.exe", streams);
        let why = started.err().expect("it does not start");
        // ERROR_FILE_NOT_FOUND or ERROR_PATH_NOT_FOUND.
        assert!(matches!(why.raw_os_error(), Some(2 | 3)), "{why}");
    }
}
