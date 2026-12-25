//! Every Mac has a curl of its own.

use std::path::PathBuf;
use std::process::Command;

pub const ARGUMENTS: &[&str] = &[];

pub fn program() -> PathBuf {
    "/usr/bin/curl".into()
}

pub fn prepare(_command: &mut Command) {}
