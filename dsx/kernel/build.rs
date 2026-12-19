// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
//! Writes the host's side of the table the host process gives the kernel from its only
//! definition, host_table.calls. The kernel's side is checked in (tests/host_table.rs).

use std::env;
use std::fs;
use std::path::PathBuf;

// It reads the definition and writes both languages; this script takes the Rust.
#[allow(dead_code)]
#[path = "host_table_generate.rs"]
mod host_table_generate;

fn main() {
    println!("cargo:rerun-if-changed=host_table.calls");
    println!("cargo:rerun-if-changed=host_table_generate.rs");
    let definition = fs::read_to_string("host_table.calls")
        .unwrap_or_else(|why| panic!("host_table.calls could not be read: {why}"));
    let table = host_table_generate::parse(&definition).unwrap_or_else(|why| panic!("{why}"));
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("cargo names OUT_DIR"));
    fs::write(out.join("host_table.rs"), host_table_generate::rust(&table))
        .unwrap_or_else(|why| panic!("the host's table could not be written: {why}"));
}
