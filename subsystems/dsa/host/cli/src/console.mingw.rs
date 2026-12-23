//! The console on Windows: its size, raw input, and its keys and size changes as they come.
//!
//! Raw input turns off line editing, echo and Ctrl+C handling, and turns on virtual terminal
//! input, so every key (Ctrl+C as byte 3, the arrows as escape sequences) goes to Android's
//! terminal as it is. The console's input records carry both the keys and each change of the
//! window's size, so one blocking read takes both: nothing looks at the size on a timer.

use std::io::Read;

use dsa_host_core::host_api::ShellInput;
use windows_sys::Win32::Foundation::HANDLE;
use windows_sys::Win32::System::Console::{
    GetConsoleMode, GetConsoleScreenBufferInfo, GetStdHandle, ReadConsoleInputW, SetConsoleMode,
    CONSOLE_SCREEN_BUFFER_INFO, DISABLE_NEWLINE_AUTO_RETURN, ENABLE_PROCESSED_OUTPUT,
    ENABLE_VIRTUAL_TERMINAL_INPUT, ENABLE_VIRTUAL_TERMINAL_PROCESSING, ENABLE_WINDOW_INPUT,
    INPUT_RECORD, KEY_EVENT, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, WINDOW_BUFFER_SIZE_EVENT,
};

fn handle(which: u32) -> HANDLE {
    // SAFETY: GetStdHandle takes a constant and returns a handle or null.
    unsafe { GetStdHandle(which) }
}

/// The console window's size in character cells: rows, then columns.
pub fn size() -> Option<(u16, u16)> {
    // SAFETY: zero is a valid CONSOLE_SCREEN_BUFFER_INFO, which the call fills in.
    let mut info: CONSOLE_SCREEN_BUFFER_INFO = unsafe { std::mem::zeroed() };
    // SAFETY: the standard output handle and a valid out pointer.
    if unsafe { GetConsoleScreenBufferInfo(handle(STD_OUTPUT_HANDLE), &mut info) } == 0 {
        return None;
    }
    let rows = info.srWindow.Bottom - info.srWindow.Top + 1;
    let cols = info.srWindow.Right - info.srWindow.Left + 1;
    Some((rows.max(1) as u16, cols.max(1) as u16))
}

/// Puts the console back as it was when dropped.
pub struct Raw {
    input: u32,
    output: u32,
}

/// Raw input and virtual terminal output, until the returned guard goes.
pub fn raw() -> Result<Raw, String> {
    let (mut input, mut output) = (0, 0);
    // SAFETY: the standard handles and valid out pointers.
    unsafe {
        if GetConsoleMode(handle(STD_INPUT_HANDLE), &mut input) == 0
            || GetConsoleMode(handle(STD_OUTPUT_HANDLE), &mut output) == 0
        {
            return Err(format!(
                "the console's mode cannot be read: {}",
                std::io::Error::last_os_error()
            ));
        }
        if SetConsoleMode(
            handle(STD_INPUT_HANDLE),
            ENABLE_VIRTUAL_TERMINAL_INPUT | ENABLE_WINDOW_INPUT,
        ) == 0
        {
            return Err(format!(
                "the console cannot take raw input: {}",
                std::io::Error::last_os_error()
            ));
        }
        SetConsoleMode(
            handle(STD_OUTPUT_HANDLE),
            output
                | ENABLE_PROCESSED_OUTPUT
                | ENABLE_VIRTUAL_TERMINAL_PROCESSING
                | DISABLE_NEWLINE_AUTO_RETURN,
        );
    }
    Ok(Raw { input, output })
}

impl Drop for Raw {
    fn drop(&mut self) {
        // SAFETY: the standard handles and the modes read before.
        unsafe {
            SetConsoleMode(handle(STD_INPUT_HANDLE), self.input);
            SetConsoleMode(handle(STD_OUTPUT_HANDLE), self.output);
        }
    }
}

/// Carries the console's keys and size changes (`pty`), or standard input's bytes, to the
/// shell on a thread of its own, and ends the shell's input when standard input ends.
pub fn carry_input(mut input: ShellInput, pty: bool) {
    std::thread::spawn(move || {
        if !pty {
            let mut stdin = std::io::stdin().lock();
            let mut buf = [0u8; 8192];
            loop {
                match stdin.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => {
                        if input.write(&buf[..n]).is_err() {
                            return;
                        }
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                    Err(_) => break,
                }
            }
            let _ = input.end();
            return;
        }
        let console = handle(STD_INPUT_HANDLE);
        // SAFETY: zero is a valid INPUT_RECORD.
        let mut records: [INPUT_RECORD; 64] = unsafe { std::mem::zeroed() };
        let mut units: Vec<u16> = Vec::new();
        loop {
            let mut count = 0;
            // SAFETY: the console's input handle, a buffer of 64 records, and an out count;
            // the call waits until at least one record comes.
            if unsafe {
                ReadConsoleInputW(
                    console,
                    records.as_mut_ptr(),
                    records.len() as u32,
                    &mut count,
                )
            } == 0
            {
                let _ = input.end();
                return;
            }
            for record in &records[..count as usize] {
                match record.EventType as u32 {
                    KEY_EVENT => {
                        // SAFETY: the record is a key event, as its type says.
                        let key = unsafe { record.Event.KeyEvent };
                        // SAFETY: the character union is read as UTF-16.
                        let unit = unsafe { key.uChar.UnicodeChar };
                        if key.bKeyDown != 0 && unit != 0 {
                            for _ in 0..key.wRepeatCount.max(1) {
                                units.push(unit);
                            }
                        }
                    }
                    WINDOW_BUFFER_SIZE_EVENT => {
                        if let Some((rows, cols)) = size() {
                            if input.resize(rows, cols).is_err() {
                                return;
                            }
                        }
                    }
                    _ => {}
                }
            }
            // A high surrogate waits for its pair, which may come in the next read.
            let keep = matches!(units.last(), Some(0xD800..=0xDBFF));
            let ready = if keep { units.len() - 1 } else { units.len() };
            if ready > 0 {
                let text = String::from_utf16_lossy(&units[..ready]);
                units.drain(..ready);
                if input.write(text.as_bytes()).is_err() {
                    return;
                }
            }
        }
    });
}
