//! The kernel's side of the table the host process gives it, `asm/host_table.h`, is what
//! host_table.calls says. The host's side is written from it whenever this crate builds; the
//! kernel's is checked in, so it can be out of date, and this finds it.
//!
//! ```text
//! cd dsx && UPDATE_HOST_TABLE=1 cargo test -p dsx-kernel --test host_table
//! ```
//!
//! writes the header again instead of comparing it.

use std::env;
use std::fs;
use std::path::Path;

// It reads the definition and writes both languages; this test takes the C.
#[allow(dead_code)]
#[path = "../host_table_generate.rs"]
mod host_table_generate;

#[test]
fn fr48_the_kernels_host_table_header_is_generated_from_its_definition() {
    let here = Path::new(env!("CARGO_MANIFEST_DIR"));
    let definition = fs::read_to_string(here.join("host_table.calls")).unwrap();
    let table = host_table_generate::parse(&definition).unwrap();
    let wanted = host_table_generate::c_header(&table);
    let header = here.join("linux/arch/hosted/include/asm/host_table.h");
    if env::var_os("UPDATE_HOST_TABLE").is_some() {
        fs::write(&header, &wanted).unwrap();
        return;
    }
    // A Windows checkout may hold the file with CRLF line ends.
    let found = fs::read_to_string(&header).unwrap().replace("\r\n", "\n");
    assert!(
        found == wanted,
        "asm/host_table.h differs from host_table.calls: write it again with \
         UPDATE_HOST_TABLE=1 cargo test -p dsx-kernel --test host_table, and commit it"
    );
}

#[test]
fn fr48_a_definition_that_names_no_known_type_or_an_entry_twice_is_refused() {
    let types = "type u64 unsigned long | u64\n";
    let unknown = format!("{types}value a u32\n");
    assert!(host_table_generate::parse(&unknown)
        .err()
        .is_some_and(|why| why.contains("line 2")));
    let twice = format!("{types}value a u64\ncall a()\n");
    assert!(host_table_generate::parse(&twice).is_err());
    let fine = format!("{types}/// One.\nvalue a u64\ncall b(x: u64) -> never\n");
    let table = host_table_generate::parse(&fine).unwrap();
    assert_eq!(table.names(), ["a", "b"]);
    assert!(host_table_generate::c_header(&table)
        .contains("\t/* One. */\n\tunsigned long a;\n\tvoid (*b)(unsigned long x) __attribute__((noreturn));\n"));
}
