//! Windows has had its own curl since Windows 10 1803.

use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::Command;

/// `CREATE_NO_WINDOW`, as `winbase.h` numbers it.
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Windows' curl refuses a server when nobody answers whether its certificate was withdrawn,
/// which behind some proxies is always so. It still asks, and refuses one that was.
pub const ARGUMENTS: &[&str] = &["--ssl-revoke-best-effort"];

/// Windows' own, not one that is first on the user's path.
pub fn program() -> PathBuf {
    let windows = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
    PathBuf::from(windows).join("System32").join("curl.exe")
}

/// A service or a program with windows of its own opens no console for it.
pub fn prepare(command: &mut Command) {
    command.creation_flags(CREATE_NO_WINDOW);
}
