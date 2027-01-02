//! The control channel between Android's guest and its host, in Rust.
//!
//! The messages every guest has are the shared core's ([`dsx_protocol::control`]). What only
//! Android says is defined in `android.proto` here, and travels in the envelope's place for a
//! system (`system.proto`). [`control`] has both, and the envelope that carries them, so a program
//! of DSA names every message of the channel in one place.
//!
//! [`android!`] makes an envelope's body of one of Android's messages, and matches one.
//!
//! The other protocols (the local API, the window hosts, the renderer) are the core's as they are.
//! They are here so that DSA's programs name one protocol crate.

pub use dsx_protocol::{
    auth, encode, encode_parts, guest_programs, host_api, kernel_memory, listening_ports, queue,
    renderer, window_host, with_borrowed, DecodeError, Parts, PROTOCOL_VERSION, SHELL_INPUT_WINDOW,
};

/// The messages of the control channel: the core's and Android's.
pub mod control {
    pub use dsx_protocol::control::*;

    /// What only Android says: one of the messages of `android.proto`.
    pub use system_message::Body as Android;

    // The definitions below take the place of the core's `Envelope` and `SystemMessage`, whose
    // place for a system is empty.
    #[allow(clippy::all)]
    mod android {
        include!("generated/dsa.control.v1.rs");
    }
    pub use android::*;

    #[allow(clippy::all)]
    mod carried {
        include!("generated/envelope.rs");
    }
    pub use carried::{envelope, system_message, Envelope, SystemMessage};
}

#[allow(clippy::all)]
mod schema {
    include!("generated/schema.rs");
}

/// The hash of the whole channel's definition: the core's messages, the envelope and Android's. The
/// ports of the HALs carry only the core's messages and compare [`dsx_protocol::SCHEMA_HASH`].
pub use schema::{SCHEMA_HASH, SCHEMA_HASH_HEX};

use control::Envelope;
use prost::bytes::Bytes;
use prost::Message;

/// One of Android's messages as the body of an envelope, `android!(AdbKey(key))`: both the value and
/// the pattern that matches it.
#[macro_export]
macro_rules! android {
    ($message:ident($($inside:tt)*)) => {
        $crate::control::envelope::Body::System($crate::control::SystemMessage {
            body: ::core::option::Option::Some($crate::control::Android::$message($($inside)*)),
        })
    };
}

/// Decodes one frame of the control channel. Malformed input, in Android's messages too, is an error,
/// never a panic.
pub fn decode(frame: &[u8]) -> Result<Envelope, DecodeError> {
    Envelope::decode(frame).map_err(|error| DecodeError(error.to_string()))
}

/// Decodes one frame held as shared bytes, as [`dsx_protocol::decode_bytes`] does.
pub fn decode_bytes(frame: Bytes) -> Result<Envelope, DecodeError> {
    Envelope::decode(frame).map_err(|error| DecodeError(error.to_string()))
}

/// The first exchange on a connection. It is the core's; only the hash that the control channel's two
/// ends compare is this crate's.
pub mod handshake {
    pub use dsx_protocol::handshake::{
        check, guest_connect, host_accept, host_accept_open, HandshakeError,
    };

    use crate::control::{Hello, Role};

    /// This build's `Hello` for `role` on the control channel.
    pub fn local_hello(role: Role, build: &str) -> Hello {
        Hello {
            schema_hash: crate::SCHEMA_HASH.to_vec(),
            ..dsx_protocol::handshake::local_hello(role, build)
        }
    }

    /// This build's `Hello` for `role` on the port of a HAL, which carries only the core's messages.
    pub use dsx_protocol::handshake::local_hello as port_hello;
}
