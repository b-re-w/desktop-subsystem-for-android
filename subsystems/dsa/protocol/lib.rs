//! The control channel between Android's guest and its host, in Rust.
//!
//! The messages every guest has are the shared core's ([`dsx_protocol::control`]). What only
//! Android says is defined in `android.proto` here, and travels in the envelope's place for a
//! system (`system.proto`). [`control`] has both, and the envelope that carries them, so a program
//! of DSA names every message of the channel in one place.
//!
//! [`android!`] makes an envelope's body of one of Android's messages, and matches one.
//!
//! The local API is divided in the same way: [`host_api`] has the core's messages and Android's own
//! (`android_api.proto`, `system_api.proto`). [`android_request!`], [`android_response!`] and
//! [`android_frame!`] are to it what [`android!`] is to the control channel.
//!
//! The other protocols (the window hosts, the renderer) are the core's as they are. They are here so
//! that DSA's programs name one protocol crate.

pub mod auth;

pub use dsx_protocol::{
    encode, encode_parts, guest_programs, kernel_memory, listening_ports, queue, renderer,
    window_host, with_borrowed, DecodeError, Parts, PROTOCOL_VERSION, SHELL_INPUT_WINDOW,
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

/// A request only Android is asked, `android_request!(InstallApk(install))`: both the body of the
/// request and the pattern that matches it.
#[macro_export]
macro_rules! android_request {
    ($message:ident($($inside:tt)*)) => {
        $crate::host_api::types::request::Body::System($crate::host_api::types::SystemRequest {
            body: ::core::option::Option::Some(
                $crate::host_api::types::AndroidRequest::$message($($inside)*),
            ),
        })
    };
}

/// An answer only Android gives, as [`android_request!`].
#[macro_export]
macro_rules! android_response {
    ($message:ident($($inside:tt)*)) => {
        $crate::host_api::types::response::Body::System($crate::host_api::types::SystemResponse {
            body: ::core::option::Option::Some(
                $crate::host_api::types::AndroidResponse::$message($($inside)*),
            ),
        })
    };
}

/// A frame of one of Android's own streams on the local API, as [`android_request!`].
#[macro_export]
macro_rules! android_frame {
    ($message:ident($($inside:tt)*)) => {
        $crate::host_api::types::envelope::Body::System($crate::host_api::types::SystemFrame {
            body: ::core::option::Option::Some(
                $crate::host_api::types::AndroidFrame::$message($($inside)*),
            ),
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

/// The local API of Android's service: the core's, with what only Android's service answers.
pub mod host_api {
    pub use dsx_protocol::host_api::{
        check, client_connect, hello_of, send, service_accept, Asked, HandshakeError, Said,
        PROTOCOL_VERSION,
    };

    use dsx_protocol::DecodeError;
    use prost::Message;

    /// The messages: the core's and Android's.
    pub mod types {
        pub use dsx_protocol::host_api::types::*;

        #[allow(clippy::all)]
        mod android {
            include!("generated/dsa.hostapi.v1.rs");
        }
        pub use android::*;

        // These take the place of the core's, whose places for a system hold bytes.
        #[allow(clippy::all)]
        mod carried {
            include!("generated/host_api_envelope.rs");
        }
        pub use carried::{
            envelope, request, response, system_frame, system_request, system_response, Envelope,
            Request, Response, SystemApp, SystemFrame, SystemRequest, SystemResponse,
            SystemSettingsPart,
        };
        /// What only Android says in a frame of its own, is asked, and answers.
        pub use system_frame::Body as AndroidFrame;
        pub use system_request::Body as AndroidRequest;
        pub use system_response::Body as AndroidResponse;
    }

    #[allow(clippy::all)]
    mod schema {
        include!("generated/host_api_schema.rs");
    }
    /// The hash of the whole local API: the core's messages, the envelope and Android's.
    pub use schema::{SCHEMA_HASH, SCHEMA_HASH_HEX};

    use types::{envelope::Body, Envelope, Hello, Request, Response, Role};

    /// This build's `Hello` for `role`.
    pub fn local_hello(role: Role, build: &str) -> Hello {
        hello_of(&SCHEMA_HASH, role, build)
    }

    /// Encodes one envelope as one frame.
    pub fn encode(envelope: &Envelope) -> Vec<u8> {
        envelope.encode_to_vec()
    }

    /// Decodes one frame. Malformed input is an error, never a panic.
    pub fn decode(frame: &[u8]) -> Result<Envelope, DecodeError> {
        dsx_protocol::decode_as(frame)
    }

    impl Said for Body {
        fn frame(self) -> Vec<u8> {
            encode(&Envelope { body: Some(self) })
        }
    }

    impl Asked for types::request::Body {
        fn frame(self, id: u64) -> Vec<u8> {
            let body = Some(self);
            Body::Request(Request { id, body }).frame()
        }
    }

    impl TryFrom<dsx_protocol::host_api::types::Request> for Request {
        type Error = DecodeError;

        /// A request the core took, with Android's own read.
        fn try_from(taken: dsx_protocol::host_api::types::Request) -> Result<Self, DecodeError> {
            let body = taken.body.map(TryInto::try_into).transpose()?;
            Ok(Request { id: taken.id, body })
        }
    }

    impl TryFrom<dsx_protocol::host_api::types::Response> for Response {
        type Error = DecodeError;

        /// An answer the core took, with Android's own read.
        fn try_from(taken: dsx_protocol::host_api::types::Response) -> Result<Self, DecodeError> {
            let body = taken.body.map(TryInto::try_into).transpose()?;
            Ok(Response { id: taken.id, body })
        }
    }
}
