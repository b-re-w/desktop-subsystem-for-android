//! The control channel's two ends compare the hash of everything that defines it: the core's
//! messages, the envelope, its place for a system, and Android's messages.

use std::path::PathBuf;

use dsa_protocol::control::Role;
use dsa_protocol::handshake::{check, local_hello, port_hello};
use dsa_protocol::{SCHEMA_HASH, SCHEMA_HASH_HEX};
use dsa_protocol_schema::{schema_hash, to_hex};

const DEFINITIONS: [&str; 4] = [
    "../../../dsx/protocol/control.proto",
    "../../../dsx/protocol/envelope.proto",
    "system.proto",
    "android.proto",
];

fn read(file: &str) -> String {
    std::fs::read_to_string(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(file)).unwrap()
}

#[test]
fn pr2_the_generated_hash_covers_every_definition_of_the_channel() {
    let all: String = DEFINITIONS.map(|file| read(file) + "\n").concat();
    assert_eq!(
        schema_hash(&all),
        SCHEMA_HASH,
        "a definition changed without regenerating; run dsx-protocol-codegen --system"
    );
    assert_eq!(to_hex(&SCHEMA_HASH), SCHEMA_HASH_HEX);
    assert_eq!(read("schema.sha256").trim(), SCHEMA_HASH_HEX);
}

#[test]
fn pr2_a_guest_with_other_messages_of_android_is_refused() {
    // The core's messages are the same on both sides; only what Android adds differs.
    let host = local_hello(Role::Host, "host");
    let guest = port_hello(Role::Guest, "guest without Android's messages");
    assert_ne!(SCHEMA_HASH, dsx_protocol::SCHEMA_HASH);
    assert!(check(&guest, &host, Role::Guest).is_err());
    assert!(check(&local_hello(Role::Guest, "guest"), &host, Role::Guest).is_ok());
}
