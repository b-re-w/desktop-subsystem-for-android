# protocol

The control channel between the host and a guest, the local API between a subsystem's service and
the apps in a user's session, the connection between the window manager and the app window hosts,
and the connection between the window manager and the graphics renderer process: their
definitions, the code generated from them, the checked-in vectors, and the transport that carries
the frames.

## What belongs here

Only what means the same for every guest. A message that one system alone has is in that system's own
definition, `subsystems/<name>/protocol/`, and travels in the envelope's place for a system
([One envelope, a place for a system](#one-envelope-a-place-for-a-system)).

- Nothing here is named after a system, and no message of the control channel or of the local API is
  here that no code of the core uses. `scripts/tests/core-names.test.sh` fails otherwise, and it has no
  list of exceptions.
- A window of the guest is `window_id`, and an app is `app_id`: the number and the name that the guest's
  system gives them (a task's ID and a package's name on Android, a toplevel and a desktop file's name on
  a Linux desktop).
- A new message starts in its system's definition. It moves here when a layer of the core or a second
  system needs it, under a name that fits every guest.

The reason: this folder was DSA's whole protocol, moved over in one piece, and for weeks each new
message of Android's was added to it, because nothing said where it belonged.

| Path | What it is |
|---|---|
| `control.proto` | The messages of the control channel that every guest has (proto3) |
| `envelope.proto` | The one frame of the control channel, which carries them and a system's own |
| `codegen/system.proto` | A system's place in the envelope when there is no system: empty |
| `schema.sha256` | The schema hash of `control.proto` and `envelope.proto`, written by the generator |
| `host_api.proto` | The messages of the local API that every system has (proto3) |
| `host_api_envelope.proto` | The one frame of the local API, and the messages in it that a system adds to |
| `codegen/system_api.proto` | A system's places in the local API when there is no system: empty |
| `host_api.sha256` | The schema hash of the two, written by the generator |
| `window_host.proto` | The only definition of the messages between the window manager and the app window hosts (proto3) |
| `window_host.sha256` | The schema hash of `window_host.proto`, written by the generator |
| `renderer.proto` | The only definition of the messages between the window manager and the graphics renderer process (proto3) |
| `renderer.sha256` | The schema hash of `renderer.proto`, written by the generator |
| `guest_windows/` | The windows of a guest that has windows of its own (`dsx-guest-windows`) |
| `schema/` | Rust: computes the schema hash (SHA-256 of the definition's tokens) (`dsx-protocol-schema`) |
| `codegen/`, `generate.sh` | Rust: the generator for every language (`dsx-protocol-codegen`), and the script that runs it for the core and each system |
| `lib.rs`, `generated/`, `tests/` | Rust: the generated types, the frame codecs and the handshakes of every protocol, and a queue whose waiting reader a transport closer ends (`dsx-protocol`) |
| `vectors/control.vectors` | Named messages and their exact bytes, which every language must match |
| `transport/` | Rust: framing, the connection traits, the local API's caller identity and the in-memory fakes (`dsx-transport`) |

The core has no Java and no C++. Only guests speak them, and a guest belongs to a system, so the
generator writes both into the system's folder, the core's messages included.

## One envelope, a place for a system

`envelope.proto` defines every frame of the control channel once. Its last field, `system`, is a
`SystemMessage`, and each system gives that message in a `system.proto` of its own: a oneof of the
messages in its own definition. The generator makes the envelope for a system with that file on the
import path. So:

- A system's message is encoded and decoded once, in its place, as its own type. It is not bytes
  inside a message, which would be encoded twice and copied.
- The core's messages, such as input, frames and sound, have the same bytes in every envelope.
- The core's own envelope has an empty place. It reads a frame with a system's message as
  `Body::System` and skips what is in it.
- A system adds a message in its own two files. Nothing in the core changes.
- The two ends of a control channel compare a hash of all four definitions. The port of a device,
  which carries only the core's messages, compares the hash of the core's two.

## The local API is divided the same way

`host_api_envelope.proto` has a place for a system in the envelope, in a request and in an answer, and in
two messages of the core that a system adds to: the settings and an app. Each system gives the five
messages in a `system_api.proto` of its own.

One thing differs. The service and the client of the local API are the core's code (`dsx/api/`), built
once for every system, so the core keeps what stands in such a place as the bytes it came in
(`Body::System`), and the system's part reads it there, out of the frame and without a copy. What a
system sends is not turned into those bytes first: its own envelope encodes the whole frame at once
(`host_api::Said`, `host_api::Asked`).

A service and its clients compare the hash of all the definitions (`dsx_api::client::LocalApi`). A system
that adds nothing compares the core's.

A system's folder has:

| Path | What it is |
|---|---|
| `system.proto`, `system_api.proto` | The system's places in the two envelopes, in the packages `dsx.control.v1` and `dsx.hostapi.v1`. Each imports one definition |
| `<name>.proto`, `<name>_api.proto` | The system's own messages, in packages of its own |
| `generated/` | The Rust code: the messages, the envelope, and the conversions from and to the core's envelope |
| `java/`, `cpp/` | When they exist, the generator fills `java/src/main/java` and `cpp/generated` |

## Rules

- Generated code is never edited by hand. Change the definition and run the generator.
- Every frame is one `Envelope`. The first frame on a connection is the guest's `Hello`.
  The host refuses a guest whose protocol version or schema hash differs from its own with
  `HelloRejected`, saying which values differ. Otherwise it sends an `AuthChallenge` with a
  fresh nonce, the guest answers with an `AuthProof` (HMAC-SHA256 of the nonce, keyed with
  the secret the host gave this boot), and the host answers `HelloAccepted` or
  `HelloRejected`. Any app in the guest can reach the control port, because the graphics
  path needs vsock; only the guest's control daemon can read the secret, so only it gets in.
  The secret itself never crosses the connection, and a proof is never accepted twice
  because each connection gets its own nonce.
- No map fields, no `Any`, no extensions, and nothing that depends on unknown fields, so
  the three languages encode the same message to the same bytes.
- The local API follows the same handshake (the client sends the `Hello`, the service
  answers). Its messages never name a user: the service takes the caller's user from the
  operating system, so every request acts on the caller's own Android.
- Only Rust code is generated for the local API, because the service and every client
  are Rust. Another language is added to the generator, never written by hand.
- The app window hosts follow the same handshake with the window manager (the window host
  sends the `Hello`), then say which app they show (`Attach`). Only Rust code is generated
  from `window_host.proto`, because both ends are Rust.
- The graphics renderer process follows the same handshake with the window manager that
  started it (the renderer sends the `Hello`), then waits for `Start`. Only Rust code is
  generated from `renderer.proto`, because both ends are Rust.
- The schema hash ignores comments and layout. Any change to a name, number, type or
  option changes it.

## Regenerating

Needs `protoc` 3.21 (Debian and Ubuntu: `protobuf-compiler`):

```
PROTOC=$(command -v protoc) dsx/protocol/generate.sh
```

This rewrites everything under `generated/` and every `.sha256` file here, and `generated/`,
`java/src/main/java/`, `cpp/generated/` and `schema.sha256` in each system's `protocol/`. CI runs it
and fails when the result differs from what is checked in.

Nobody has to run it for a pull request from a branch of this repository. The "Protocol
sync" workflow (`.github/workflows/protocol-sync.yml`) regenerates the code on the branch
and pushes it as "Chore: Regenerate the protocol code". It does so again for every open pull
request after each push to `develop`, merging `develop` in when only generated files
conflict. A conflict in generated files is therefore never resolved by hand: take either
side and regenerate, or leave the branch to the workflow. A conflict in a `.proto` file is
left for a person.

After adding or changing a vector case in `tests/vectors.rs` (and the same case in
the Java and C++ tests of the systems that have them), rewrite the vector file from `dsx/`:

```
DSA_WRITE_VECTORS=1 cargo test -p dsx-protocol --test vectors
```

## Testing

From `dsx/`:

- Rust: `cargo test -p dsx-protocol -p dsx-protocol-schema -p dsx-transport`

A system's Java and C++ are tested in its own folder, against these vectors and its own.

The generated Java and C++ code must be built against the protobuf runtime of the same
version as the `protoc` that generated it.
