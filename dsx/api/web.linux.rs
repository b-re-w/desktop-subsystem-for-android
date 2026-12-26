//! Every distribution has curl, and a subsystem's packages ask for it.

use std::path::{Path, PathBuf};
use std::process::Command;

pub const ARGUMENTS: &[&str] = &[];

/// The system's own where it is in its usual folder, and else the first on the path.
pub fn program() -> PathBuf {
    let own = Path::new("/usr/bin/curl");
    if own.is_file() {
        own.into()
    } else {
        "curl".into()
    }
}

pub fn prepare(_command: &mut Command) {}
