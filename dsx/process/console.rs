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
pub trait TerminalInput: Send + 'static {
    /// Bytes for the shell's standard input.
    fn write(&mut self, data: &[u8]) -> Result<(), String>;
    /// The terminal changed size.
    fn resize(&mut self, rows: u16, cols: u16) -> Result<(), String>;
    /// Standard input ended.
    fn end(&mut self) -> Result<(), String>;
}

/// Carries every byte of `from` to `write` until `from` ends. False when the shell is gone.
fn carry_bytes(from: &mut dyn Read, mut write: impl FnMut(&[u8]) -> Result<(), String>) -> bool {
    let mut buf = [0u8; 8192];
    loop {
        match from.read(&mut buf) {
            Ok(0) => return true,
            Ok(n) => {
                if write(&buf[..n]).is_err() {
                    return false;
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(_) => return true,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fr46_every_byte_of_standard_input_reaches_the_shell_unchanged() {
        let data: Vec<u8> = (0..20_000u32).map(|i| i as u8).collect();
        let mut got = Vec::new();
        assert!(carry_bytes(&mut data.as_slice(), |bytes| {
            got.extend_from_slice(bytes);
            Ok(())
        }));
        assert_eq!(got, data);
    }

    #[test]
    fn fr46_input_stops_when_the_shell_is_gone() {
        let mut writes = 0;
        assert!(!carry_bytes(&mut [0u8; 20_000].as_slice(), |_| {
            writes += 1;
            Err("the shell ended".into())
        }));
        assert_eq!(writes, 1);
    }
}
