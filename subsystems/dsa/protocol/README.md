# protocol

What only Android's guest and its host tell each other on the control channel, and the channel's code
in every language DSA uses. The messages every guest has are the shared core's
([`dsx/protocol/`](../../../dsx/protocol/README.md)), which also explains the envelope.

| Path | What it is |
|---|---|
| `android.proto` | Android's own messages (`dsa.control.v1`) |
| `system.proto` | Their place in the envelope: one line for each message that is sent by itself |
| `schema.sha256` | The hash of the whole channel, which the guest's daemon and the host compare |
| `lib.rs`, `generated/`, `tests/` | Rust (`dsa-protocol`): the core's messages and Android's under one name, and the envelope with both |
| `java/` | Java, for the agent: the protobuf-lite classes of both, and the vector test |
| `cpp/` | C++, for the HALs: the same |
| `vectors/android.vectors` | Named messages of Android's and their exact bytes, which every language must match |

## Adding a message

1. Define it in `android.proto`. A type of the core is named in full (`dsx.control.v1.Rect`).
2. When it is sent by itself, give it a number no other line of `system.proto` has.
3. Run `dsx/protocol/generate.sh`.

If a layer of the core needs the message, it belongs in `dsx/protocol/control.proto` instead, under a
name that fits every guest.

## Using one

- Rust: `android!(AdbKey(key))` is the envelope's body, and the pattern that matches it. A part of the
  core takes the core's envelope: `Body::try_from` gives it a message of the core, and hands back one
  of Android's.
- Kotlin: `Envelope.newBuilder().setSystem(SystemMessage.newBuilder().setAdbKeyInPlace(...))`, and
  `envelope.saidCase` says which message came, the core's or Android's.
- C++: `envelope.mutable_system()->mutable_power_hint()`.

## Testing

- Rust: `cargo test -p dsa-protocol`, from `subsystems/dsa/`
- Java: `java/test.sh` (needs a JDK and the protobuf runtime jar, Debian `libprotobuf-java`;
  `PROTOBUF_JAVA_JAR` points at another jar)
- C++: `cpp/test.sh` (needs a C++17 compiler and protobuf-lite 3.21, Debian `libprotobuf-dev`;
  `PROTOBUF_PREFIX` points at another installation)

After adding or changing a case in `tests/vectors.rs` (and the same case in the Java and C++ tests),
rewrite the vector file with `DSA_WRITE_VECTORS=1 cargo test -p dsa-protocol --test vectors`.
