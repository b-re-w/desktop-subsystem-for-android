//! Generates every language's code for the protocols from their definitions.
//!
//! Alone it makes the shared core's, all of it Rust: `control.proto` with `envelope.proto` (the
//! control channel), `host_api.proto` with `host_api_envelope.proto` (the local API),
//! `window_host.proto` (the window manager and the app window hosts) and `renderer.proto` (the
//! window manager and the graphics renderer process).
//!
//! ```text
//! cd dsx && PROTOC=/path/to/protoc cargo run -p dsx-protocol-codegen
//! ```
//!
//! With `--system <folder>` it makes one system's part of the control channel and of the local API
//! instead, in that folder. The folder gives `system.proto` and `system_api.proto`, the system's
//! places in the two envelopes, and the definition that each of them imports.
//!
//! ```text
//! cd dsx && PROTOC=... cargo run -p dsx-protocol-codegen -- --system ../subsystems/dsa/protocol
//! ```
//!
//! The core's output, under `dsx/protocol/`:
//! - `generated/`: the prost types of every definition, `schema.rs`, `host_api_schema.rs`,
//!   `window_host_schema.rs` and `renderer_schema.rs`;
//! - `schema.sha256`, `host_api.sha256`, `window_host.sha256` and `renderer.sha256`: the schema
//!   hashes, which the tests compare against.
//!
//! A system's output, under its folder:
//! - `generated/`: the prost types of its own messages, `envelope.rs` and `host_api_envelope.rs`
//!   (the envelopes with the system's messages in them, and the conversions from and to the
//!   core's), `schema.rs` and `host_api_schema.rs`;
//! - `java/src/main/java/...`, when the folder has `java/`: the protobuf-lite classes of the
//!   channel, the core's messages included, and a `ControlSchema.java` for each package;
//! - `cpp/generated/`, when the folder has `cpp/`: the same in C++, and `control_schema.h`;
//! - `schema.sha256` and `host_api.sha256`: the hashes of the whole channel and of the whole local
//!   API, the system's messages included.
//!
//! The core has no Java and no C++ of its own, because only guests speak them and a guest belongs
//! to a system.
//!
//! CI runs both and fails if the checked-in output differs, so the output always matches the
//! definitions. `PROTOC` names the protoc binary; without it, `protoc` on the PATH is used.

use std::env;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

use dsx_protocol_schema::{normalize, schema_hash, to_hex};
use prost_types::field_descriptor_proto::Type;
use prost_types::FileDescriptorSet;

/// The control channel's package in the core, and the two files that define it.
const CONTROL: &str = "dsx.control.v1";
const CONTROL_FILES: [&str; 2] = ["control.proto", "envelope.proto"];

/// The same of the local API.
const LOCAL: &str = "dsx.hostapi.v1";
const LOCAL_FILES: [&str; 2] = ["host_api.proto", "host_api_envelope.proto"];

/// The messages of the local API whose `body` has a place for a system. The others that have one
/// (the settings, an app) are the core's type for every system.
const LOCAL_ENVELOPES: [&str; 3] = ["Envelope", "Request", "Response"];

/// The fields Rust keeps as shared byte strings rather than vectors: the sound, the packets and
/// the pictures of the devices, and what a system says in the local API.
const SHARED_BYTES: [&str; 8] = [
    ".dsx.control.v1.AudioPcm.data",
    ".dsx.control.v1.VideoPacket.data",
    ".dsx.control.v1.CameraFrame.nv12",
    ".dsx.hostapi.v1.Envelope.system",
    ".dsx.hostapi.v1.Request.system",
    ".dsx.hostapi.v1.Response.system",
    ".dsx.hostapi.v1.Settings.system",
    ".dsx.hostapi.v1.AppInfo.system",
];

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("dsx-protocol-codegen: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), String> {
    let core = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .ok_or("the codegen crate has no parent folder")?
        .to_path_buf();
    let args: Vec<String> = env::args().skip(1).collect();
    match args.as_slice() {
        [] => generate_core(&core),
        [flag, folder] if flag == "--system" => generate_system(&core, Path::new(folder)),
        _ => Err("usage: dsx-protocol-codegen [--system <folder>]".into()),
    }
}

fn read(path: &Path) -> Result<String, String> {
    fs::read_to_string(path).map_err(|e| format!("reading {}: {e}", path.display()))
}

fn write(path: &Path, contents: &str) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("creating {}: {e}", parent.display()))?;
    }
    fs::write(path, contents).map_err(|e| format!("writing {}: {e}", path.display()))
}

/// Empties a folder that holds only generated files, so a removed message leaves nothing behind.
fn reset(dir: &Path) -> Result<(), String> {
    if dir.exists() {
        fs::remove_dir_all(dir).map_err(|e| format!("clearing {}: {e}", dir.display()))?;
    }
    fs::create_dir_all(dir).map_err(|e| format!("creating {}: {e}", dir.display()))
}

fn header(definitions: &str) -> String {
    format!("Generated by dsx-protocol-codegen from {definitions}. Do not edit.")
}

/// The definitions of a channel as one text, in the order its hash is taken.
fn joined(files: &[PathBuf]) -> Result<String, String> {
    let mut all = String::new();
    for file in files {
        all.push_str(&read(file)?);
        all.push('\n');
    }
    Ok(all)
}

/// The Rust file with a channel's schema hash.
fn rust_schema(definitions: &str, hash: &[u8; 32]) -> String {
    let bytes: Vec<String> = hash.iter().map(|b| format!("0x{b:02x}")).collect();
    format!(
        "// {}\n\n\
         /// SHA-256 of the normalised {definitions} this crate was generated from.\n\
         pub const SCHEMA_HASH: [u8; 32] = [{}];\n\n\
         /// [`SCHEMA_HASH`] in lower-case hexadecimal.\n\
         pub const SCHEMA_HASH_HEX: &str = \"{}\";\n",
        header(definitions),
        bytes.join(", "),
        to_hex(hash)
    )
}

/// One channel of the core: its definitions, the Rust file of its hash, the file of the hash
/// itself and what it is called.
type Channel = (Vec<PathBuf>, &'static str, &'static str, &'static str);

fn generate_core(core: &Path) -> Result<(), String> {
    let channels: [Channel; 4] = [
        (
            CONTROL_FILES.iter().map(|file| core.join(file)).collect(),
            "schema.rs",
            "schema.sha256",
            "schema hash",
        ),
        (
            LOCAL_FILES.iter().map(|file| core.join(file)).collect(),
            "host_api_schema.rs",
            "host_api.sha256",
            "host API schema hash",
        ),
        (
            vec![core.join("window_host.proto")],
            "window_host_schema.rs",
            "window_host.sha256",
            "window host schema hash",
        ),
        (
            vec![core.join("renderer.proto")],
            "renderer_schema.rs",
            "renderer.sha256",
            "renderer schema hash",
        ),
    ];
    let out = core.join("generated");
    reset(&out)?;
    let definitions: Vec<&PathBuf> = channels.iter().flat_map(|(files, ..)| files).collect();
    let mut config = prost_build::Config::new();
    config
        .out_dir(&out)
        // The large data of the devices: shared byte strings, so a frame decoded where it lies in
        // memory both ends map hands its data on without a copy, and one encoded from data the
        // sender has goes out without one either (`dsx_protocol::encode_parts`).
        .bytes(SHARED_BYTES);
    // The core alone has no system: its places in the envelopes are empty messages.
    let mut definitions = config
        .load_fds(&definitions, &[core.to_path_buf(), core.join("codegen")])
        .map_err(|e| format!("reading the definitions: {e}"))?;
    keep_what_systems_say(&mut definitions);
    config
        .compile_fds(definitions)
        .map_err(|e| format!("generating the Rust code: {e}"))?;
    for (files, rust, sha, what) in &channels {
        let hash = schema_hash(&joined(files)?);
        write(&out.join(rust), &rust_schema(&names(files), &hash))?;
        write(&core.join(sha), &format!("{}\n", to_hex(&hash)))?;
        println!("{what} {}", to_hex(&hash));
    }
    Ok(())
}

/// Makes each place for a system in the local API the bytes that came in it. The core's service and
/// client are built once for every system, and hand what only the system knows to its own part. On the
/// wire a message in a field and its bytes in one are the same.
fn keep_what_systems_say(definitions: &mut FileDescriptorSet) {
    let place = format!(".{LOCAL}.System");
    for file in &mut definitions.file {
        if file.package() != LOCAL {
            continue;
        }
        for field in file.message_type.iter_mut().flat_map(|it| &mut it.field) {
            if field.type_name().starts_with(&place) {
                field.set_type(Type::Bytes);
                field.type_name = None;
            }
        }
        (file.message_type).retain(|message| !message.name().starts_with("System"));
    }
}

/// The files' names, for a comment.
fn names(files: &[PathBuf]) -> String {
    let names: Vec<String> = files
        .iter()
        .filter_map(|file| Some(file.file_name()?.to_string_lossy().into_owned()))
        .collect();
    names.join(", ")
}

/// What a definition says of itself: its package, its Java package and the files it imports.
struct About {
    package: String,
    java_package: String,
    imports: Vec<String>,
}

fn about(definition: &str) -> Result<About, String> {
    let text = normalize(definition);
    let tokens: Vec<&str> = text.split(' ').collect();
    let after = |words: &[&str]| -> Vec<String> {
        tokens
            .windows(words.len() + 1)
            .filter(|window| window.starts_with(words))
            .map(|window| window[words.len()].trim_matches('"').to_string())
            .collect()
    };
    let one = |words: &[&str]| {
        after(words)
            .into_iter()
            .next()
            .ok_or(format!("a definition has no `{}`", words.join(" ")))
    };
    Ok(About {
        package: one(&["package"])?,
        java_package: one(&["option", "java_package", "="])?,
        imports: after(&["import"]),
    })
}

/// The top-level messages and enums of a definition.
fn top_level(definition: &str) -> Vec<String> {
    let text = normalize(definition);
    let tokens: Vec<&str> = text.split(' ').collect();
    let mut depth = 0;
    let mut found = Vec::new();
    for (at, token) in tokens.iter().enumerate() {
        match *token {
            "{" => depth += 1,
            "}" => depth -= 1,
            "message" | "enum" if depth == 0 => {
                found.extend(tokens.get(at + 1).map(|name| name.to_string()));
            }
            _ => {}
        }
    }
    found
}

/// The variants of `body` in the message `of`, as prost names them.
fn body_variants(definition: &str, of: &str) -> Vec<String> {
    let text = normalize(definition);
    let tokens: Vec<&str> = text.split(' ').collect();
    let message = tokens
        .windows(2)
        .position(|window| window == ["message", of])
        .unwrap_or(tokens.len());
    let start = tokens[message..]
        .windows(3)
        .position(|window| window == ["oneof", "body", "{"])
        .map_or(tokens.len(), |at| message + at + 3);
    tokens[start..]
        .split(|token| *token == ";")
        .map_while(|field| match field {
            [_, name, "=", _] => Some(upper_camel(name)),
            _ => None,
        })
        .collect()
}

fn upper_camel(name: &str) -> String {
    name.split('_')
        .map(|part| {
            let mut letters = part.chars();
            letters.next().map_or(String::new(), |first| {
                first.to_ascii_uppercase().to_string() + letters.as_str()
            })
        })
        .collect()
}

/// One of a system's two places: its definitions in the core, the file of the system's that fills it,
/// and what it gives.
struct Place {
    package: &'static str,
    core: [&'static str; 2],
    file: &'static str,
    /// The core's module with its messages, and the system's.
    core_module: &'static str,
    own_module: &'static str,
    /// The messages that are made again with the system's messages in them, and those of the
    /// envelope's file that stay the core's.
    made: &'static [&'static str],
    envelope: &'static str,
    schema: &'static str,
    sha: &'static str,
}

const PLACES: [Place; 2] = [
    Place {
        package: CONTROL,
        core: CONTROL_FILES,
        file: "system.proto",
        core_module: "::dsx_protocol::control",
        own_module: "crate::control",
        made: &["Envelope"],
        envelope: "envelope.rs",
        schema: "schema.rs",
        sha: "schema.sha256",
    },
    Place {
        package: LOCAL,
        core: LOCAL_FILES,
        file: "system_api.proto",
        core_module: "::dsx_protocol::host_api::types",
        own_module: "crate::host_api::types",
        made: &LOCAL_ENVELOPES,
        envelope: "host_api_envelope.rs",
        schema: "host_api_schema.rs",
        sha: "host_api.sha256",
    },
];

fn generate_system(core: &Path, system: &Path) -> Result<(), String> {
    let system = system
        .canonicalize()
        .map_err(|e| format!("{}: {e}", system.display()))?;
    // protoc takes no `\\?\` path, which is what Windows makes of it.
    let system = PathBuf::from(system.to_string_lossy().trim_start_matches(r"\\?\"));
    reset(&system.join("generated"))?;
    for place in &PLACES {
        let filled = about(&read(&system.join(place.file))?)?;
        if filled.package != place.package {
            return Err(format!(
                "{} is of the package {}; the envelope looks for the system's messages in {}",
                place.file, filled.package, place.package
            ));
        }
        let [definition] = filled.imports.as_slice() else {
            return Err(format!(
                "{} must import exactly one definition, the system's own",
                place.file
            ));
        };
        let own = about(&read(&system.join(definition))?)?;
        let includes = [core.to_path_buf(), system.clone()];
        let shared: Vec<PathBuf> = place.core.iter().map(|file| core.join(file)).collect();
        let mut channel = shared.clone();
        channel.push(system.join(place.file));
        channel.push(system.join(definition));
        let hash = schema_hash(&joined(&channel)?);
        generate_system_rust(core, &system, place, definition, &own, &includes)?;
        write(
            &system.join("generated").join(place.schema),
            &rust_schema(&names(&channel), &hash),
        )?;
        if place.package == CONTROL {
            generate_guests(&system, definition, &own, &includes, &shared, &channel)?;
        }
        write(&system.join(place.sha), &format!("{}\n", to_hex(&hash)))?;
        println!("{} schema hash {}", own.package, to_hex(&hash));
    }
    Ok(())
}

/// The Java and the C++ of the control channel, for the system's guest. The local API has neither,
/// because both of its ends are Rust.
fn generate_guests(
    system: &Path,
    definition: &str,
    own: &About,
    includes: &[PathBuf],
    control: &[PathBuf],
    channel: &[PathBuf],
) -> Result<(), String> {
    let hash = schema_hash(&joined(channel)?);
    let core_hash = schema_hash(&joined(control)?);
    let files = [
        CONTROL_FILES[0],
        CONTROL_FILES[1],
        "system.proto",
        definition,
    ];
    if system.join("java").is_dir() {
        let root = system.join("java/src/main/java");
        let core_java = about(&read(&control[0])?)?.java_package;
        for package in [&core_java, &own.java_package] {
            reset(&root.join(package.replace('.', "/")))?;
        }
        protoc(
            includes,
            format!("--java_out=lite:{}", root.display()),
            &files,
        )?;
        for (package, of, hash) in [
            (&core_java, names(control), &core_hash),
            (&own.java_package, names(channel), &hash),
        ] {
            write(
                &root
                    .join(package.replace('.', "/"))
                    .join("ControlSchema.java"),
                &java_schema(package, &of, &to_hex(hash)),
            )?;
        }
    }
    if system.join("cpp").is_dir() {
        let out = system.join("cpp/generated");
        reset(&out)?;
        protoc(includes, format!("--cpp_out={}", out.display()), &files)?;
        write(
            &out.join("control_schema.h"),
            &format!(
                "// {}\n\n#pragma once\n\n{}\n{}",
                header(&names(channel)),
                cpp_schema(CONTROL, &names(control), &to_hex(&core_hash)),
                cpp_schema(&own.package, &names(channel), &to_hex(&hash)),
            ),
        )?;
    }
    Ok(())
}

/// A system's Rust: its own messages, and the envelope with them in their place. The core's
/// messages stay the core crate's types, so both envelopes carry the same ones.
fn generate_system_rust(
    core: &Path,
    system: &Path,
    place: &Place,
    definition: &str,
    own: &About,
    includes: &[PathBuf],
) -> Result<(), String> {
    let out = system.join("generated");
    let made = out.join("made");
    let compile = |config: &mut prost_build::Config, file: PathBuf| {
        reset(&made)?;
        config
            .out_dir(&made)
            .compile_protos(&[file], includes)
            .map_err(|e| format!("generating the Rust code: {e}"))
    };

    let mut config = prost_build::Config::new();
    config.extern_path(format!(".{}", place.package), place.core_module);
    compile(&mut config, system.join(definition))?;
    let file = format!("{}.rs", own.package);
    write(&out.join(&file), &read(&made.join(&file))?)?;

    let mut config = prost_build::Config::new();
    config.extern_path(format!(".{}", own.package), place.own_module);
    let envelope_path = core.join(place.core[1]);
    let envelope_text = read(&envelope_path)?;
    let mut theirs = top_level(&read(&core.join(place.core[0]))?);
    theirs.extend(top_level(&envelope_text));
    for name in theirs {
        if !place.made.contains(&name.as_str()) {
            config.extern_path(
                format!(".{}.{name}", place.package),
                format!("{}::{name}", place.core_module),
            );
        }
    }
    compile(&mut config, envelope_path)?;
    let mut envelope = read(&made.join(format!("{}.rs", place.package)))?;
    for message in place.made {
        envelope.push_str(&conversions(
            place,
            message,
            &body_variants(&envelope_text, message),
        ));
    }
    write(&out.join(place.envelope), &envelope)?;
    fs::remove_dir_all(&made).map_err(|e| format!("clearing {}: {e}", made.display()))
}

/// From the core's `body` of a message to the system's and back. Both hold the same messages, which
/// move from one to the other as they are.
fn conversions(place: &Place, message: &str, variants: &[String]) -> String {
    let (core, module) = (place.core_module, message.to_ascii_lowercase());
    let bytes = place.package == LOCAL;
    let arm = |from: &str, name: &str, fails: bool| {
        // A message that has a body of its own is the system's as well.
        let inner = if !place.made.contains(&name) {
            "message".to_string()
        } else if fails {
            "message.try_into()?".to_string()
        } else {
            "message.into()".to_string()
        };
        format!("            {from}::{name}(message) => Self::{name}({inner}),\n")
    };
    let shared = || variants.iter().filter(|name| *name != "System");
    let mut text = String::new();
    if bytes {
        // What the core kept as bytes is read here, so this can fail.
        let _ = write!(
            text,
            "/// What the core took, with this system's own message read.\n\
             impl TryFrom<{core}::{module}::Body> for {module}::Body {{\n    \
             type Error = ::dsx_protocol::DecodeError;\n\n    \
             fn try_from(body: {core}::{module}::Body) -> Result<Self, ::dsx_protocol::DecodeError> {{\n        \
             use {core}::{module}::Body as Core;\n        Ok(match body {{\n"
        );
        shared().for_each(|name| text.push_str(&arm("Core", name, true)));
        text.push_str(
            "            Core::System(bytes) => Self::System(::dsx_protocol::read(bytes)?),\n        \
             })\n    }\n}\n\n",
        );
    } else {
        let _ = write!(
            text,
            "/// A message of the core, in this system's envelope.\n\
             impl From<{core}::{module}::Body> for {module}::Body {{\n    \
             fn from(body: {core}::{module}::Body) -> Self {{\n        \
             use {core}::{module}::Body as Core;\n        match body {{\n"
        );
        shared().for_each(|name| text.push_str(&arm("Core", name, false)));
        text.push_str(
            "            // The core reads no system's messages, so there is nothing in it.\n            \
             Core::System(_) => Self::System(SystemMessage::default()),\n        }\n    }\n}\n\n\
             /// The message for a part of the core, or this system's own back.\n\
             impl TryFrom<envelope::Body> for ::dsx_protocol::control::envelope::Body {\n    \
             type Error = SystemMessage;\n\n    \
             fn try_from(body: envelope::Body) -> Result<Self, SystemMessage> {\n        \
             use envelope::Body as Own;\n        Ok(match body {\n",
        );
        shared().for_each(|name| text.push_str(&arm("Own", name, true)));
        text.push_str(
            "            Own::System(message) => return Err(message),\n        })\n    }\n}\n",
        );
    }
    text
}

fn java_schema(package: &str, definitions: &str, hex: &str) -> String {
    format!(
        "// {}\n\n\
         package {package};\n\n\
         /** The schema hash of the {definitions} these classes were generated from. */\n\
         public final class ControlSchema {{\n\
         \x20   private ControlSchema() {{}}\n\n\
         \x20   /** SHA-256 of the normalised definitions, in lower-case hexadecimal. */\n\
         \x20   public static final String SCHEMA_HASH_HEX = \"{hex}\";\n\
         }}\n",
        header(definitions)
    )
}

fn cpp_schema(package: &str, definitions: &str, hex: &str) -> String {
    let namespace = package.replace('.', "::");
    format!(
        "namespace {namespace} {{\n\n\
         // SHA-256 of the normalised {definitions} these sources were generated from.\n\
         inline constexpr char kSchemaHashHex[] = \"{hex}\";\n\n\
         }}  // namespace {namespace}\n"
    )
}

fn protoc(includes: &[PathBuf], out_flag: String, files: &[&str]) -> Result<(), String> {
    let protoc = env::var_os("PROTOC")
        .map(PathBuf::from)
        .unwrap_or_else(|| "protoc".into());
    let status = Command::new(&protoc)
        .args(
            includes
                .iter()
                .map(|folder| format!("--proto_path={}", folder.display())),
        )
        .arg(out_flag)
        .args(files)
        .status()
        .map_err(|e| {
            format!(
                "running {}: {e} (set PROTOC to the protoc binary)",
                protoc.display()
            )
        })?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("{} failed ({status})", protoc.display()))
    }
}
