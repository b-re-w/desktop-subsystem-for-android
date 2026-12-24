//! The terminal a subsystem's command line runs in, for a shell in the guest (`dsa shell`,
//! `dsl shell`): its size, raw input, and its keys and size changes carried to the shell.
//!
//! A command line reads [`size`] for the shell it opens, takes [`raw`] input while the shell
//! runs (the returned guard puts the terminal back), and hands [`carry_input`] where the
//! input goes, as a [`TerminalInput`]. What the host does for each is in `console.mingw.rs`
//! and `console.posix.rs`.

use std::io::Read;

#[cfg(windows)]
#[path = "console.mingw.rs"]
mod host;
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[path = "console.posix.rs"]
mod host;

pub use host::{carry_input, raw, size, Raw};

/// Where a terminal's input goes: the guest's shell, through the subsystem's own connection.
/// An error means the shell is gone, and ends the carrying.
///
/// Only the two waits sleep. A size goes out at once, whatever input waits.
pub trait TerminalInput: Send + Sync + 'static {
    /// Sleeps until the shell may be sent input, and gives how many bytes. `None` once it is gone.
    fn room(&self) -> Option<usize>;
    /// Sleeps until this may be given more input than the shell has room for. False once the shell
    /// is gone. It is for a terminal whose sizes come in line behind its keys.
    fn keeps_more(&self) -> bool;
    /// Bytes for the shell's standard input. What the shell has no room for is kept, and goes to
    /// it in its order.
    fn write(&self, data: &[u8]) -> Result<(), String>;
    /// The terminal changed size.
    fn resize(&self, rows: u16, cols: u16) -> Result<(), String>;
    /// Standard input ended.
    fn end(&self) -> Result<(), String>;
}

/// Carries every byte of `from` to the shell, and reads no more than the shell has room for, until
/// `from` ends. Then the shell's input ends too.
fn carry_bytes(from: &mut dyn Read, to: &dyn TerminalInput) {
    let mut buf = [0u8; 8192];
    while let Some(room) = to.room() {
        let part = room.min(buf.len());
        match from.read(&mut buf[..part]) {
            Ok(0) => break,
            Ok(n) => {
                if to.write(&buf[..n]).is_err() {
                    return;
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(_) => break,
        }
    }
    let _ = to.end();
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::sync::Mutex;

    /// A shell with room for `room` bytes at a time, that is gone once `takes` writes were made.
    struct Shell {
        room: usize,
        takes: usize,
        got: Mutex<(Vec<Vec<u8>>, bool)>,
    }

    impl Shell {
        fn new(room: usize, takes: usize) -> Shell {
            Shell {
                room,
                takes,
                got: Mutex::default(),
            }
        }
    }

    impl TerminalInput for Shell {
        fn room(&self) -> Option<usize> {
            Some(self.room)
        }
        fn keeps_more(&self) -> bool {
            true
        }
        fn write(&self, data: &[u8]) -> Result<(), String> {
            let mut got = self.got.lock().unwrap();
            if got.0.len() == self.takes {
                return Err("the shell ended".into());
            }
            got.0.push(data.to_vec());
            Ok(())
        }
        fn resize(&self, _: u16, _: u16) -> Result<(), String> {
            Ok(())
        }
        fn end(&self) -> Result<(), String> {
            self.got.lock().unwrap().1 = true;
            Ok(())
        }
    }

    #[test]
    fn fr46_every_byte_of_standard_input_reaches_the_shell_unchanged() {
        let data: Vec<u8> = (0..20_000u32).map(|i| i as u8).collect();
        for room in [100, 1 << 20] {
            let shell = Shell::new(room, usize::MAX);
            carry_bytes(&mut data.as_slice(), &shell);
            let (got, ended) = shell.got.into_inner().unwrap();
            assert!(got.iter().all(|part| part.len() <= room));
            assert_eq!(got.concat(), data);
            assert!(ended);
        }
    }

    #[test]
    fn fr46_input_stops_when_the_shell_is_gone() {
        let shell = Shell::new(8192, 1);
        let mut from: &[u8] = &[0; 30_000];
        carry_bytes(&mut from, &shell);
        // The second read is the last.
        assert_eq!(from.len(), 30_000 - 2 * 8192);
        assert!(!shell.got.into_inner().unwrap().1);
    }
}
