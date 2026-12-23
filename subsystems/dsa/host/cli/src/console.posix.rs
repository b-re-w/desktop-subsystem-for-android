//! Th terminal on Linux and macOS: its size, raw input, and its keys and size changes as
//! they come. A change of the window's size is the kernel's `SIGWINCH`, which a handler turns
//! into a byte on a pipe that a thread waits on: nothing looks at the size on a timer.

use std::io::Read;
use std::os::fd::FromRawFd;
use std::sync::atomic::{AtomicI32, Ordering};

use dsa_host_core::host_api::ShellInput;

/// The terminal's size in character cells: rows, then columns.
pub fn size() -> Option<(u16, u16)> {
    // SAFETY: zero is a valid winsize, which the call fills in.
    let mut size: libc::winsize = unsafe { std::mem::zeroed() };
    // SAFETY: standard output and a valid winsize.
    if unsafe { libc::ioctl(1, libc::TIOCGWINSZ as _, &mut size) } < 0 || size.ws_row == 0 {
        return None;
    }
    Some((size.ws_row, size.ws_col))
}

/// Puts the terminal back as it was when dropped.
pub struct Raw {
    saved: libc::termios,
}

/// Raw input until the returned guard goes.
pub fn raw() -> Result<Raw, String> {
    // SAFETY: zero is a valid termios, which tcgetattr fills in.
    let mut saved: libc::termios = unsafe { std::mem::zeroed() };
    // SAFETY: standard input and a valid termios.
    if unsafe { libc::tcgetattr(0, &mut saved) } < 0 {
        return Err(format!(
            "the terminal's mode cannot be read: {}",
            std::io::Error::last_os_error()
        ));
    }
    let mut raw = saved;
    // SAFETY: a valid termios.
    unsafe { libc::cfmakeraw(&mut raw) };
    // SAFETY: standard input and a valid termios.
    if unsafe { libc::tcsetattr(0, libc::TCSANOW, &raw) } < 0 {
        return Err(format!(
            "the terminal cannot take raw input: {}",
            std::io::Error::last_os_error()
        ));
    }
    Ok(Raw { saved })
}

impl Drop for Raw {
    fn drop(&mut self) {
        // SAFETY: standard input and the mode read before.
        unsafe { libc::tcsetattr(0, libc::TCSANOW, &self.saved) };
    }
}

/// The write end of the pipe the size handler writes to.
static RESIZED: AtomicI32 = AtomicI32::new(-1);

extern "C" fn on_resize(_: libc::c_int) {
    let fd = RESIZED.load(Ordering::Relaxed);
    if fd >= 0 {
        // SAFETY: write is async-signal-safe; one byte from a static.
        unsafe { libc::write(fd, b"r".as_ptr().cast(), 1) };
    }
}

/// Carries standard input's bytes to the shell on a thread of its own and ends its input when
/// standard input ends; with a terminal (`pty`), also each change of the window's size.
pub fn carry_input(input: ShellInput, pty: bool) {
    let input = std::sync::Arc::new(std::sync::Mutex::new(input));
    if pty {
        if let Some(mut sizes) = resize_events() {
            let input = std::sync::Arc::clone(&input);
            std::thread::spawn(move || {
                let mut byte = [0u8; 64];
                while matches!(sizes.read(&mut byte), Ok(n) if n > 0) {
                    if let Some((rows, cols)) = size() {
                        if lock(&input).resize(rows, cols).is_err() {
                            return;
                        }
                    }
                }
            });
        }
    }
    std::thread::spawn(move || {
        let mut stdin = std::io::stdin().lock();
        let mut buf = [0u8; 8192];
        loop {
            match stdin.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    if lock(&input).write(&buf[..n]).is_err() {
                        return;
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(_) => break,
            }
        }
        let _ = lock(&input).end();
    });
}

/// The read end of a pipe that gets a byte at each `SIGWINCH`.
fn resize_events() -> Option<std::fs::File> {
    let mut fds = [0; 2];
    // SAFETY: an array of two descriptors for pipe to fill.
    if unsafe { libc::pipe(fds.as_mut_ptr()) } < 0 {
        return None;
    }
    RESIZED.store(fds[1], Ordering::Relaxed);
    // SAFETY: a handler that only writes to the pipe, which is async-signal-safe.
    unsafe {
        let mut action: libc::sigaction = std::mem::zeroed();
        action.sa_sigaction = on_resize as usize;
        action.sa_flags = libc::SA_RESTART;
        libc::sigaction(libc::SIGWINCH, &action, std::ptr::null_mut());
    }
    // SAFETY: the read end, owned by the returned file from now on.
    Some(unsafe { std::fs::File::from_raw_fd(fds[0]) })
}

fn lock(input: &std::sync::Mutex<ShellInput>) -> std::sync::MutexGuard<'_, ShellInput> {
    input.lock().unwrap_or_else(|e| e.into_inner())
}
