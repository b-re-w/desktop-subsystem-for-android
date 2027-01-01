//! What only Android has in the local API: the core carries it unread, and both ends know whether
//! the other has the same.

use std::path::PathBuf;

use dsa_protocol::host_api::types::{
    self, envelope::Body, request, response, Envelope, Request, Response, Role,
};
use dsa_protocol::host_api::{
    check, decode, encode, local_hello, Asked, Said, SCHEMA_HASH, SCHEMA_HASH_HEX,
};
use dsa_protocol::{android_frame, android_request, android_response};
use dsa_protocol_schema::{schema_hash, to_hex};
use dsx_protocol::host_api as core;

fn read(file: &str) -> String {
    std::fs::read_to_string(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(file)).unwrap()
}

#[test]
fn pr5_the_local_apis_hash_covers_every_definition_of_it() {
    let all: String = [
        "../../../dsx/protocol/host_api.proto",
        "../../../dsx/protocol/host_api_envelope.proto",
        "system_api.proto",
        "android_api.proto",
    ]
    .map(|file| read(file) + "\n")
    .concat();
    assert_eq!(
        schema_hash(&all),
        SCHEMA_HASH,
        "a definition changed without regenerating; run dsx/protocol/generate.sh"
    );
    assert_eq!(to_hex(&SCHEMA_HASH), SCHEMA_HASH_HEX);
    assert_eq!(read("host_api.sha256").trim(), SCHEMA_HASH_HEX);
}

#[test]
fn pr5_a_client_without_androids_messages_is_refused() {
    let service = local_hello(Role::Service, "service");
    let client = core::local_hello(Role::Client, "a client of another system");
    assert_ne!(SCHEMA_HASH, core::SCHEMA_HASH);
    assert!(check(&client, &service).is_err());
    assert!(check(&local_hello(Role::Client, "client"), &service).is_ok());
}

#[test]
fn pr5_the_core_hands_on_what_only_android_is_asked() {
    let asked = android_request!(JoinApp(types::JoinApp {
        package_name: "com.example.notes".into(),
        ..Default::default()
    }));
    let frame = asked.clone().frame(7);
    // The core's service takes the frame and keeps Android's part of it as bytes.
    let taken = core::decode_owned(frame).unwrap();
    let Some(core::types::envelope::Body::Request(taken)) = taken.body else {
        panic!("a request");
    };
    assert!(matches!(
        taken.body,
        Some(core::types::request::Body::System(_))
    ));
    let read = Request::try_from(taken).unwrap();
    assert_eq!((read.id, read.body), (7, Some(asked)));
}

#[test]
fn pr5_the_cores_client_hands_on_what_only_android_answers() {
    let answer = android_response!(JoinedApp(types::JoinedApp::default()));
    let frame = Body::Response(Response {
        id: 3,
        body: Some(answer.clone()),
    })
    .frame();
    let Some(core::types::envelope::Body::Response(taken)) =
        core::decode_owned(frame).unwrap().body
    else {
        panic!("an answer");
    };
    assert_eq!(Response::try_from(taken).unwrap().body, Some(answer));
}

#[test]
fn pr5_a_broken_part_of_android_is_an_error_and_not_an_empty_request() {
    let taken = core::types::Request {
        id: 1,
        body: Some(core::types::request::Body::System(
            vec![0x0a, 0x05, 1].into(),
        )),
    };
    assert!(Request::try_from(taken).is_err());
    // And so it is where DSA reads the whole frame itself.
    let whole = encode(&Envelope {
        body: Some(android_frame!(ClipboardText(types::ClipboardText {
            text: "hello".into(),
        }))),
    });
    assert!(decode(&whole).is_ok());
    assert!(decode(&whole[..whole.len() - 1]).is_err());
}

#[test]
fn pr5_what_every_system_says_is_the_same_bytes_from_both() {
    let ours = request::Body::GetStatus(types::GetStatus {});
    let of_the_core = core::types::request::Body::GetStatus(types::GetStatus {});
    assert_eq!(ours.frame(9), of_the_core.clone().frame(9));
    let done = core::types::response::Body::Done(types::Done {});
    assert_eq!(
        response::Body::try_from(done),
        Ok(response::Body::Done(types::Done {}))
    );
}
