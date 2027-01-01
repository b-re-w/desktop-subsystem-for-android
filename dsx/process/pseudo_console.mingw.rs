//! The console of a host program that a guest's program runs, on Windows: a pseudo console of the
//! service's own, whose terminal is the guest's. What the program shows comes from it as bytes
//! for a terminal, and what is typed goes to it as such.
//!
//! It is never the console of the user's terminal, although that is where the guest's program is
//! seen: a program in that one can type into it and read what others type, and it may be an
//! administrator's.
//!
//! A program whose streams are partly the console's and partly pipes cannot be started from
//! outside the console: only a process in it can open its handles. The service's own program is
//! then started in it first ([`in_console`]), starts the other one there, hands over the handle
//! of it and ends.

use std::fs::File;
use std::io::{Error, Read, Result, Write};
use std::os::windows::io::{AsHandle, AsRawHandle, BorrowedHandle, FromRawHandle, OwnedHandle};
use std::path::Path;
use std::process::ExitCode;
use std::ptr::null_mut;
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use dsx_base::background_process::{command_line, pipe, start, BackgroundChild, Console, Start};
use windows_sys::Win32::Foundation::{DuplicateHandle, DUPLICATE_SAME_ACCESS, HANDLE};
use windows_sys::Win32::System::Console::{
    ClosePseudoConsole, CreatePseudoConsole, ResizePseudoConsole, SetConsoleCtrlHandler, COORD,
    HPCON, PSEUDOCONSOLE_INHERIT_CURSOR,
};
use windows_sys::Win32::System::Threading::GetCurrentProcess;

/// The word the service's program is started with inside a console.
const IN_CONSOLE: &str = "--in-console";

/// What a console asks its terminal as it starts, and what is answered for one that cannot: that
/// the cursor is at the start of the screen, and that it is a terminal of the common kind. The
/// console waits for both.
const CURSOR: (&[u8], &[u8]) = (b"\x1b[6n", b"\x1b[1;1R");
const KIND: (&[u8], &[u8]) = (b"\x1b[c", b"\x1b[?61c");

/// How long a terminal may take to say where its cursor is. A terminal's report ends the wait, so
/// this is only the bound for one that never reports. The console of some versions of Windows waits
/// for it without an end, and starts no program meanwhile; that of later ones gives up after as long.
const ANSWER: Duration = Duration::from_secs(1);

/// What Ctrl+C types.
const CONTROL_C: u8 = 3;

pub struct PseudoConsole {
    /// `None` once it is closed.
    console: Mutex<Option<HPCON>>,
    keys: Mutex<File>,
    /// Whether the terminal said where its cursor is.
    report: (Mutex<Report>, Condvar),
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A size as Windows takes it. A terminal that has none is of the usual one.
fn cells(rows: u32, cols: u32) -> COORD {
    let cells = |count: u32, usual: i16| match i16::try_from(count) {
        Ok(0) => usual,
        Ok(count) => count,
        Err(_) => i16::MAX,
    };
    COORD {
        X: cells(cols, 80),
        Y: cells(rows, 24),
    }
}

impl PseudoConsole {
    /// A console of this size, and what it shows, which must be read to its end. `seen` says that
    /// it is shown on a terminal: it then goes on from where that one's cursor is, asks for the
    /// place first ([`asks_for_the_cursor`]), and leaves what is above.
    pub fn open(rows: u32, cols: u32, seen: bool) -> Result<(PseudoConsole, File)> {
        let ((typed, keys), (screen, shows)) = (pipe()?, pipe()?);
        let flags = if seen {
            PSEUDOCONSOLE_INHERIT_CURSOR
        } else {
            0
        };
        let mut console: HPCON = 0;
        // SAFETY: two open pipes the console keeps copies of, and a value to fill.
        let made = unsafe {
            CreatePseudoConsole(
                cells(rows, cols),
                typed.as_raw_handle(),
                shows.as_raw_handle(),
                flags,
                &mut console,
            )
        };
        if made < 0 {
            return Err(Error::other(format!("no pseudo console ({made:#x})")));
        }
        let console = PseudoConsole {
            console: Mutex::new(Some(console)),
            keys: Mutex::new(keys),
            report: (Mutex::new(Report::new(seen)), Condvar::new()),
        };
        Ok((console, screen))
    }

    pub fn resize(&self, rows: u32, cols: u32) {
        if let Some(console) = *lock(&self.console) {
            // SAFETY: a console that is open while the lock is held. One that keeps its size is
            // no failure of the program's.
            unsafe { ResizePseudoConsole(console, cells(rows, cols)) };
        }
    }

    /// Types `bytes`. A console that is closed takes nothing.
    pub fn type_in(&self, bytes: &[u8]) {
        let mut report = lock(&self.report.0);
        let bytes = report.pass(bytes);
        self.write_after(report, &bytes);
        self.report.1.notify_all();
    }

    /// Writes what `report` gave. The next bytes that it gives come after these.
    fn write_after(&self, report: MutexGuard<'_, Report>, bytes: &[u8]) {
        let mut keys = lock(&self.keys);
        drop(report);
        let _ = keys.write_all(bytes);
    }

    /// Types Ctrl+C.
    pub fn interrupt(&self) {
        let _ = lock(&self.keys).write_all(&[CONTROL_C]);
    }

    /// Waits for the answer of a terminal that was asked where its cursor is, and answers for one
    /// that does not say.
    pub fn answer_for_the_terminal(&self) {
        let report = lock(&self.report.0);
        let (mut report, _) = (self.report.1)
            .wait_timeout_while(report, ANSWER, |report| report.is_awaited())
            .unwrap_or_else(PoisonError::into_inner);
        let answer = report.give_up();
        self.write_after(report, &answer);
    }

    /// Closes it, which ends the programs in it as the closing of a terminal's window does. What
    /// it showed comes to its end then.
    pub fn close(&self) {
        let console = lock(&self.console).take();
        if let Some(console) = console {
            // SAFETY: an open console, which is closed once. The lock is not held: this may wait
            // until all it shows was read.
            unsafe { ClosePseudoConsole(console) };
        }
    }

    /// Starts a program in it, whose console `asked` leaves open. A stream that `asked` has none
    /// for is the console's.
    pub fn start(&self, asked: &Start<'_>) -> Result<BackgroundChild> {
        // A program has it from its parent whether Ctrl+C is for it, and this process may have been
        // started by one that passes it over. In a console of its own it is, as in any new window.
        // SAFETY: changes only this process's own answer, which has no console to hear it from.
        unsafe { SetConsoleCtrlHandler(None, 0) };
        // The console stays open while a program starts in it.
        let console = lock(&self.console);
        let console = Console::Pseudo(console.ok_or_else(|| Error::other("it is closed"))?);
        let pipes = asked.streams.iter().flatten().count();
        if pipes == 0 || pipes == asked.streams.len() {
            return start(&Start { console, ..*asked });
        }
        start_mixed(&Start { console, ..*asked })
    }
}

/// What is known of the terminal's report of its cursor's place.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Reported {
    Awaited,
    /// It was answered for the terminal, whose own report may still come.
    ForIt,
    Done,
}

/// Finds the report of the cursor's place (`ESC [ row ; column R`) in what is typed, so that the
/// console gets exactly one. Other keys and what is pasted have the same bytes in another order.
/// One key is the same to the last byte (Shift+F3 on some terminals) and passes for the report
/// while that is waited for, as it does for every program that asks.
struct Report {
    state: Reported,
    /// The start of what may be the report, whose rest has not come.
    kept: Vec<u8>,
}

/// How the beginning of some bytes is to be taken.
#[derive(Debug, PartialEq, Eq)]
enum Taken {
    /// The report, of this length.
    Report(usize),
    /// It may be the report once more comes.
    Start,
    Other,
}

impl Report {
    /// The longest report there is: two numbers of five digits.
    const LONGEST: usize = 14;

    fn new(awaited: bool) -> Report {
        Report {
            state: if awaited {
                Reported::Awaited
            } else {
                Reported::Done
            },
            kept: Vec::new(),
        }
    }

    fn is_awaited(&self) -> bool {
        self.state == Reported::Awaited
    }

    fn take(bytes: &[u8]) -> Taken {
        let digits = |bytes: &[u8]| {
            bytes
                .iter()
                .take_while(|byte| byte.is_ascii_digit())
                .count()
        };
        let whole = &bytes[..bytes.len().min(Report::LONGEST)];
        let mut at = 0;
        for (numbers, end) in [(false, 0x1b), (false, b'['), (true, b';'), (true, b'R')] {
            let length = if numbers { digits(&whole[at..]) } else { 0 };
            at += length;
            match whole.get(at) {
                None if whole.len() < Report::LONGEST => return Taken::Start,
                Some(byte) if *byte == end && (length > 0 || !numbers) => at += 1,
                _ => return Taken::Other,
            }
        }
        Taken::Report(at)
    }

    /// What of `typed` goes to the console now.
    fn pass(&mut self, typed: &[u8]) -> Vec<u8> {
        let mut all = std::mem::take(&mut self.kept);
        all.extend_from_slice(typed);
        let mut passed = Vec::with_capacity(all.len());
        let mut left = &all[..];
        while self.state != Reported::Done {
            let Some(at) = left.iter().position(|byte| *byte == 0x1b) else {
                break;
            };
            passed.extend_from_slice(&left[..at]);
            left = &left[at..];
            match Report::take(left) {
                Taken::Report(length) => {
                    // One that comes too late was answered already.
                    if self.is_awaited() {
                        passed.extend_from_slice(&left[..length]);
                    }
                    self.state = Reported::Done;
                    left = &left[length..];
                }
                // The Escape key alone is not kept from a program that runs.
                Taken::Start if self.is_awaited() || left.len() > 1 => {
                    self.kept = left.to_vec();
                    left = &[];
                }
                Taken::Start | Taken::Other => {
                    passed.push(left[0]);
                    left = &left[1..];
                }
            }
        }
        passed.extend_from_slice(left);
        passed
    }

    /// What the console is told for a terminal that did not report, and nothing for one that did.
    fn give_up(&mut self) -> Vec<u8> {
        if !self.is_awaited() {
            return Vec::new();
        }
        self.state = Reported::ForIt;
        let kept = std::mem::take(&mut self.kept);
        [CURSOR.1, &self.pass(&kept)].concat()
    }
}

impl Drop for PseudoConsole {
    fn drop(&mut self) {
        self.close();
    }
}

fn start_mixed(asked: &Start<'_>) -> Result<BackgroundChild> {
    let own = std::env::current_exe()?;
    let ((orders, mut order), (mut answer, answers)) = (pipe()?, pipe()?);
    let starter = start(&Start {
        program: &own,
        line: &command_line(&own.to_string_lossy(), &[IN_CONSOLE.to_owned()]),
        streams: [Some(orders.as_handle()), Some(answers.as_handle()), None],
        ..*asked
    })?;
    // Its ends are its own from here on, so its end is heard.
    drop((orders, answers));
    for text in [&*asked.program.to_string_lossy(), asked.line] {
        order.write_all(&(text.len() as u32).to_le_bytes())?;
        order.write_all(text.as_bytes())?;
    }
    for stream in asked.streams {
        let there = match stream {
            Some(stream) => copied(own_process(), stream.as_raw_handle(), starter.raw_handle())?,
            None => null_mut(),
        };
        order.write_all(&(there as u64).to_le_bytes())?;
    }
    let (mut error, mut there) = ([0; 4], [0; 8]);
    answer.read_exact(&mut error)?;
    answer.read_exact(&mut there)?;
    let error = i32::from_le_bytes(error);
    if error != 0 {
        return Err(Error::from_raw_os_error(error));
    }
    let there = u64::from_le_bytes(there) as HANDLE;
    let process = copied(starter.raw_handle(), there, own_process())?;
    // The end of its orders ends the starter, which kept its handle until now.
    drop(order);
    // SAFETY: a handle that was just made for this process, and is nobody else's.
    BackgroundChild::of(unsafe { OwnedHandle::from_raw_handle(process) })
}

fn own_process() -> HANDLE {
    // SAFETY: a constant that stands for this process.
    unsafe { GetCurrentProcess() }
}

/// A copy, for the process `to`, of a handle of the process `from`.
fn copied(from: HANDLE, handle: HANDLE, to: HANDLE) -> Result<HANDLE> {
    let mut copy: HANDLE = null_mut();
    // SAFETY: two open processes and a handle to fill. A value that is no handle is refused.
    if unsafe { DuplicateHandle(from, handle, to, &mut copy, 0, 0, DUPLICATE_SAME_ACCESS) } == 0 {
        return Err(Error::last_os_error());
    }
    Ok(copy)
}

/// What a program that opens a [`PseudoConsole`] calls first in its `main`: whether this process
/// was started inside a console to start another one there, and its exit code after it did.
pub fn in_console() -> Option<ExitCode> {
    let mut words = std::env::args_os().skip(1);
    if words.next().is_none_or(|word| word != IN_CONSOLE) || words.next().is_some() {
        return None;
    }
    let (mut orders, mut answers) = (std::io::stdin().lock(), std::io::stdout().lock());
    let started = start_here(&mut orders);
    let error = match &started {
        Ok(_) => 0,
        Err(why) => why.raw_os_error().unwrap_or(1),
    };
    let handle = (started.as_ref()).map_or(0, |process| process.raw_handle() as u64);
    let told = (answers.write_all(&error.to_le_bytes()))
        .and_then(|()| answers.write_all(&handle.to_le_bytes()))
        .and_then(|()| answers.flush())
        // Until the service has the handle.
        .and_then(|()| orders.read_to_end(&mut Vec::new()));
    Some(ExitCode::from(u8::from(told.is_err())))
}

fn start_here(orders: &mut impl Read) -> Result<BackgroundChild> {
    let mut text = || {
        let mut length = [0; 4];
        orders.read_exact(&mut length)?;
        let mut text = vec![0; u32::from_le_bytes(length) as usize];
        orders.read_exact(&mut text)?;
        String::from_utf8(text).map_err(Error::other)
    };
    let (program, line) = (text()?, text()?);
    let open = |name: &str| File::options().read(true).write(true).open(name);
    let (keys, screen) = (open("CONIN$")?, open("CONOUT$")?);
    let mut given: [Option<File>; 3] = [const { None }; 3];
    for stream in &mut given {
        let mut handle = [0; 8];
        orders.read_exact(&mut handle)?;
        let handle = u64::from_le_bytes(handle) as HANDLE;
        // SAFETY: the service made this handle for this process, which owns it alone.
        *stream = (!handle.is_null()).then(|| unsafe { File::from_raw_handle(handle) });
    }
    let own = [&keys, &screen, &screen];
    let streams: [Option<BorrowedHandle<'_>>; 3] =
        std::array::from_fn(|at| Some(given[at].as_ref().unwrap_or(own[at]).as_handle()));
    start(&Start {
        program: Path::new(&program),
        line: &line,
        folder: None,
        env: &[],
        streams,
        console: Console::Shared,
        token: None,
        under: None,
    })
}

/// Whether the console asks for the place of the cursor in `shown`.
pub fn asks_for_the_cursor(shown: &[u8]) -> bool {
    shown.windows(CURSOR.0.len()).any(|bytes| bytes == CURSOR.0)
}

/// Takes the console's questions out of what it shows and answers them, for a terminal that
/// others use too: its answer would be typed into their input.
#[derive(Default)]
pub struct Answers {
    /// The start of what may be a question, whose rest has not come.
    kept: Vec<u8>,
}

impl Answers {
    /// What of `shown` is for the terminal, and what is answered to the console.
    pub fn pass(&mut self, shown: &[u8]) -> (Vec<u8>, Vec<u8>) {
        let mut all = std::mem::take(&mut self.kept);
        all.extend_from_slice(shown);
        let (mut passed, mut answers) = (Vec::with_capacity(all.len()), Vec::new());
        let mut left = &all[..];
        while let Some(at) = left.iter().position(|byte| *byte == 0x1b) {
            passed.extend_from_slice(&left[..at]);
            left = &left[at..];
            let mut questions = [CURSOR, KIND].into_iter();
            if let Some((asked, answer)) = questions.find(|(asked, _)| left.starts_with(asked)) {
                answers.extend_from_slice(answer);
                left = &left[asked.len()..];
            } else if [CURSOR, KIND]
                .iter()
                .any(|(asked, _)| asked.starts_with(left))
            {
                self.kept = left.to_vec();
                left = &[];
            } else {
                passed.push(left[0]);
                left = &left[1..];
            }
        }
        passed.extend_from_slice(left);
        (passed, answers)
    }

    /// What was kept, once no more comes.
    pub fn rest(self) -> Vec<u8> {
        self.kept
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;
    use windows_sys::Win32::Foundation::WAIT_OBJECT_0;
    use windows_sys::Win32::System::Threading::WaitForSingleObject;

    /// Windows hands a program down that Ctrl+C is not for it, from whoever started it.
    #[test]
    fn l_fr18_ctrl_c_ends_a_program_although_it_did_nothing_to_who_started_dsl() {
        // SAFETY: tells this process to pass Ctrl+C over, which it has no use for.
        assert_ne!(unsafe { SetConsoleCtrlHandler(None, 1) }, 0);
        let (console, mut screen) = PseudoConsole::open(30, 100, false).unwrap();
        let ping = Path::new(r"C:\Windows\System32\PING.EXE");
        let child = console
            .start(&Start {
                program: ping,
                line: "ping.exe -t 127.0.0.1",
                folder: None,
                env: &[],
                streams: [None; 3],
                console: Console::None,
                token: None,
                under: None,
            })
            .unwrap();
        let (says, said) = std::sync::mpsc::channel();
        let (answered, ended) = std::thread::scope(|threads| {
            let console = &console;
            threads.spawn(move || {
                let (mut all, mut some) = (Vec::new(), [0; 4096]);
                let mut answers = Answers::default();
                while let Ok(length @ 1..) = screen.read(&mut some) {
                    let (shown, typed) = answers.pass(&some[..length]);
                    if !typed.is_empty() {
                        console.type_in(&typed);
                    }
                    all.extend(shown);
                    if all.windows(4).any(|bytes| bytes == b"TTL=") {
                        let _ = says.send(());
                    }
                }
            });
            let answered = said.recv_timeout(Duration::from_secs(20));
            console.interrupt();
            // SAFETY: the open handle of the program just started.
            let ended = unsafe { WaitForSingleObject(child.raw_handle(), 10_000) } == WAIT_OBJECT_0;
            // The console takes with it what still runs in it.
            console.close();
            (answered, ended)
        });
        answered.unwrap();
        assert!(ended, "it went on after Ctrl+C");
    }

    #[test]
    fn l_fr18_the_consoles_questions_do_not_reach_a_terminal_that_others_use() {
        let mut answers = Answers::default();
        assert_eq!(
            answers.pass(b"\x1b[?25l\x1b[6nhi\x1b[c\x1b[31m"),
            (
                b"\x1b[?25lhi\x1b[31m".to_vec(),
                b"\x1b[1;1R\x1b[?61c".to_vec()
            )
        );
        // One that comes in two pieces.
        assert_eq!(answers.pass(b"a\x1b["), (b"a".to_vec(), Vec::new()));
        assert_eq!(answers.pass(b"6nb"), (b"b".to_vec(), CURSOR.1.to_vec()));
        assert_eq!(answers.pass(b"\x1b"), (Vec::new(), Vec::new()));
        assert_eq!(answers.rest(), b"\x1b");
    }

    #[test]
    fn l_fr18_keys_and_a_paste_are_no_report_of_the_cursor() {
        // F3, its older form, a color and text, numbers without an end, and an arrow.
        for typed in [
            &b"\x1bOR"[..],
            b"\x1b[13~",
            b"\x1b[31mRED\x1b[0m 1;1R",
            b"\x1b[;R",
            b"\x1b[1R",
            b"\x1b[?1;1R",
            b"\x1b[123456789012345;1R",
            b"\x1b[A",
        ] {
            let mut report = Report::new(true);
            assert_eq!(report.pass(typed), typed);
            assert!(report.is_awaited(), "{typed:?}");
            assert_eq!(report.give_up(), CURSOR.1);
        }
    }

    #[test]
    fn l_fr18_a_report_in_pieces_is_one() {
        let whole = b"\x1b[12;345R";
        for at in 1..whole.len() {
            let mut report = Report::new(true);
            assert_eq!(report.pass(&whole[..at]), b"");
            assert!(report.is_awaited());
            assert_eq!(report.pass(&whole[at..]), whole);
            assert!(!report.is_awaited());
        }
        // Between other keys, and after one that began like it.
        let mut report = Report::new(true);
        assert_eq!(report.pass(b"a\x1b\x1b[1"), b"a\x1b");
        assert_eq!(report.pass(b"2;5Rb\x1b"), b"\x1b[12;5Rb\x1b");
    }

    #[test]
    fn l_fr18_the_console_is_answered_once() {
        // The terminal reported.
        let mut report = Report::new(true);
        assert_eq!(report.pass(CURSOR.1), CURSOR.1);
        assert_eq!(report.give_up(), b"");
        // It reports too late: whole, in pieces, and in pieces on both sides of the answer.
        let late: [[&[u8]; 3]; 3] = [
            [b"", b"\x1b[12;5R", b""],
            [b"", b"\x1b[12", b";5R"],
            [b"\x1b[1", b"2;", b"5R"],
        ];
        for pieces in late {
            let mut report = Report::new(true);
            assert_eq!(report.pass(pieces[0]), b"");
            assert_eq!(report.give_up(), CURSOR.1);
            assert_eq!(report.pass(pieces[1]), b"");
            assert_eq!(report.pass(pieces[2]), b"");
            // What comes after is the user's.
            assert_eq!(report.pass(CURSOR.1), CURSOR.1);
        }
    }

    #[test]
    fn l_fr18_the_escape_key_is_not_lost() {
        let mut report = Report::new(true);
        assert_eq!(report.pass(b"\x1b"), b"");
        assert_eq!(report.give_up(), [CURSOR.1, b"\x1b"].concat());
        assert_eq!(report.pass(b"\x1b"), b"\x1b");
        assert_eq!(Report::new(false).pass(b"\x1b"), b"\x1b");
    }

    /// The bytes that a console is typed, in place of a console.
    fn typed_into(seen: bool) -> (PseudoConsole, File) {
        let (typed, keys) = pipe().unwrap();
        let console = PseudoConsole {
            console: Mutex::new(None),
            keys: Mutex::new(keys),
            report: (Mutex::new(Report::new(seen)), Condvar::new()),
        };
        (console, typed)
    }

    #[test]
    fn l_fr18_a_terminals_report_ends_the_wait_and_f3_does_not() {
        let (console, mut typed) = typed_into(true);
        console.type_in(b"\x1bOR");
        std::thread::scope(|threads| {
            threads.spawn(|| console.answer_for_the_terminal());
            console.type_in(b"\x1b[7;");
            console.type_in(b"9R");
        });
        drop(console);
        let mut all = Vec::new();
        typed.read_to_end(&mut all).unwrap();
        assert_eq!(all, b"\x1bOR\x1b[7;9R");

        let (console, mut typed) = typed_into(true);
        console.type_in(b"\x1bOR");
        console.answer_for_the_terminal();
        console.type_in(b"\x1b[7;9R");
        drop(console);
        let mut all = Vec::new();
        typed.read_to_end(&mut all).unwrap();
        assert_eq!(all, [&b"\x1bOR"[..], CURSOR.1].concat());
    }

    #[test]
    fn l_fr18_a_size_is_one_that_windows_takes() {
        let size = |rows, cols| {
            let cells = cells(rows, cols);
            (cells.Y, cells.X)
        };
        assert_eq!(size(41, 117), (41, 117));
        assert_eq!(size(0, 0), (24, 80));
        assert_eq!(size(u32::MAX, 1), (i16::MAX, 1));
    }

    fn system(name: &str) -> std::path::PathBuf {
        Path::new(&std::env::var_os("SystemRoot").unwrap())
            .join("System32")
            .join(name)
    }

    /// Runs `cmd.exe` in a console with `streams`, and gives its exit code and what was shown.
    fn cmd(words: &str, streams: [Option<BorrowedHandle<'_>>; 3]) -> (u32, String) {
        let (console, mut screen) = PseudoConsole::open(25, 80, false).unwrap();
        let shown = std::thread::spawn(move || {
            let mut shown = Vec::new();
            let _ = screen.read_to_end(&mut shown);
            String::from_utf8_lossy(&shown).into_owned()
        });
        let child = console
            .start(&Start {
                program: &system("cmd.exe"),
                line: &format!("cmd.exe {words}"),
                folder: None,
                env: &[("DSX_WORD".to_owned(), "passed".to_owned())],
                streams,
                console: Console::None,
                token: None,
                under: None,
            })
            .unwrap();
        let code = child.wait_for(None).unwrap().unwrap();
        console.close();
        (code, shown.join().unwrap())
    }

    #[test]
    fn l_fr18_a_program_in_a_pseudo_console_shows_there_and_gives_its_exit_code() {
        let (code, shown) = cmd("/c echo %DSX_WORD%& exit 3", [None; 3]);
        assert_eq!(code, 3, "{shown}");
        assert!(shown.contains("passed"), "{shown}");
    }

    #[test]
    fn l_fr18_a_program_with_pipes_writes_to_them_and_not_to_its_console() {
        let ((input, _), (mut output, writes)) = (pipe().unwrap(), pipe().unwrap());
        let streams = [&input, &writes, &writes].map(|stream| Some(stream.as_handle()));
        let (code, shown) = cmd("/c echo %DSX_WORD%", streams);
        drop(writes);
        let mut text = String::new();
        output.read_to_string(&mut text).unwrap();
        assert_eq!((code, &*text), (0, "passed\r\n"), "{shown}");
        assert!(!shown.contains("passed"), "{shown}");
    }
}
