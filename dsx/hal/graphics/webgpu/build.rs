//! Turns `stream.schema`, the layout of the guest's Vulkan stream, into Rust: a type for each
//! struct and each call, and what reads and writes it. `extract_schema.py` explains the kinds.
//!
//! Both directions are generated. The executor reads calls and writes replies; its tests
//! write calls and read replies, as the guest does.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;

#[path = "served.rs"]
mod served;

#[derive(Debug, Clone)]
enum Kind {
    Scalar(&'static str),
    BigEndian(u32),
    Handle,
    Struct(String),
    Text,
    Texts,
    Chain,
    Optional(Box<Kind>),
    When(String, Box<Kind>),
    Many(String, Box<Kind>),
    Fixed(usize, Box<Kind>),
}

struct Field {
    name: String,
    kind: Kind,
    replied: bool,
}

struct Command {
    name: String,
    opcode: u32,
    /// What the host answers with after the written back parameters; `None` when the guest
    /// does not wait for an answer at all.
    result: Option<String>,
    early: bool,
    recorded: bool,
    fields: Vec<Field>,
}

fn kind(words: &mut std::slice::Iter<&str>) -> Kind {
    let word = *words.next().expect("a kind");
    match word {
        "u8" => Kind::Scalar("u8"),
        "u16" => Kind::Scalar("u16"),
        "u32" => Kind::Scalar("u32"),
        "u64" => Kind::Scalar("u64"),
        "i32" => Kind::Scalar("i32"),
        "i64" => Kind::Scalar("i64"),
        "f32" => Kind::Scalar("f32"),
        "f64" => Kind::Scalar("f64"),
        "be32" => Kind::BigEndian(32),
        "be64" => Kind::BigEndian(64),
        "handle" => Kind::Handle,
        "str" => Kind::Text,
        "strs" => Kind::Texts,
        "chain" => Kind::Chain,
        "opt" => Kind::Optional(Box::new(kind(words))),
        "when" => {
            let condition = words.next().expect("a condition").to_string();
            Kind::When(condition, Box::new(kind(words)))
        }
        "vec" => {
            let count = words.next().expect("a count").to_string();
            Kind::Many(count, Box::new(kind(words)))
        }
        "arr" => {
            let count = words.next().expect("a count").parse().expect("a number");
            Kind::Fixed(count, Box::new(kind(words)))
        }
        other => match other.strip_prefix("S:") {
            Some(name) => Kind::Struct(name.to_string()),
            None => panic!("no kind is called {other}"),
        },
    }
}

/// A field's name in Rust.
fn ident(name: &str) -> String {
    match name {
        "type" => "r#type".to_string(),
        name => name.to_string(),
    }
}

impl Kind {
    fn rust(&self) -> String {
        match self {
            Kind::Scalar(name) => name.to_string(),
            Kind::BigEndian(32) => "u32".into(),
            Kind::BigEndian(_) | Kind::Handle => "u64".into(),
            Kind::Struct(name) => name.clone(),
            Kind::Text => "String".into(),
            Kind::Texts => "Vec<String>".into(),
            Kind::Chain => "Option<Box<Chained>>".into(),
            Kind::Optional(of) => match &**of {
                // The outer 8 bytes and the condition say the same thing: nothing is there.
                Kind::When(_, of) => format!("Option<{}>", of.rust()),
                of => format!("Option<{}>", of.rust()),
            },
            Kind::When(_, of) => format!("Option<{}>", of.rust()),
            Kind::Many(_, of) => format!("Vec<{}>", of.rust()),
            Kind::Fixed(count, of) => format!("[{}; {count}]", of.rust()),
        }
    }

    /// An expression that reads one, its counts and conditions naming the fields before it.
    fn read(&self) -> String {
        match self {
            Kind::Scalar(name) => format!("input.{name}()?"),
            Kind::BigEndian(bits) => format!("input.be{bits}()?"),
            Kind::Handle => "input.u64()?".into(),
            Kind::Struct(name) => format!("{name}::read(input)?"),
            Kind::Text => "input.text()?".into(),
            Kind::Texts => "input.texts()?".into(),
            Kind::Chain => "Chained::read(input, root)?".into(),
            Kind::Optional(of) => match &**of {
                Kind::When(condition, of) => format!(
                    "if input.be64()? != 0 && ({}) {{ Some({}) }} else {{ None }}",
                    expression(condition, ""),
                    of.read()
                ),
                of => format!(
                    "if input.be64()? != 0 {{ Some({}) }} else {{ None }}",
                    of.read()
                ),
            },
            Kind::When(condition, of) => format!(
                "if {} {{ Some({}) }} else {{ None }}",
                expression(condition, ""),
                of.read()
            ),
            Kind::Many(count, of) => {
                let count = expression(count, "");
                if matches!(**of, Kind::Scalar("u8")) {
                    format!("input.bytes(({count}) as usize)?.to_vec()")
                } else {
                    format!("input.many(({count}) as usize, |input| Ok({}))?", of.read())
                }
            }
            Kind::Fixed(count, of) => {
                format!("input.fixed::<_, {count}>(|input| Ok({}))?", of.read())
            }
        }
    }

    /// A statement that writes the value `at` refers to (an expression of a reference).
    fn write(&self, at: &str, prefix: &str) -> String {
        match self {
            Kind::Scalar(name) => format!("w.{name}(*{at});"),
            Kind::BigEndian(bits) => format!("w.be{bits}(*{at});"),
            Kind::Handle => format!("w.u64(*{at});"),
            Kind::Struct(_) => format!("({at}).write(w);"),
            Kind::Text => format!("w.text({at});"),
            Kind::Texts => format!("w.texts({at});"),
            Kind::Chain => format!("Chained::write({at}, w);"),
            Kind::Optional(of) => {
                let of = match &**of {
                    Kind::When(_, of) => of,
                    of => of,
                };
                format!(
                    "w.be64(({at}).is_some() as u64); if let Some(some) = {at} {{ {} }}",
                    of.write("some", prefix)
                )
            }
            Kind::When(_, of) => {
                format!(
                    "if let Some(some) = {at} {{ {} }}",
                    of.write("some", prefix)
                )
            }
            Kind::Many(count, of) => {
                let count = expression(count, prefix);
                // As many as the count says, so a reader never loses its place.
                if matches!(**of, Kind::Scalar("u8")) {
                    format!("w.bytes_of({at}, ({count}) as usize);")
                } else {
                    format!(
                        "for i in 0..({count}) as usize {{ match ({at}).get(i) {{ Some(one) => {{ {} }}, None => {{ let one = &<{}>::default(); {} }} }} }}",
                        of.write("one", prefix),
                        of.rust(),
                        of.write("one", prefix)
                    )
                }
            }
            Kind::Fixed(_, of) => {
                format!("for one in ({at}).iter() {{ {} }}", of.write("one", prefix))
            }
        }
    }

    fn structs(&self, found: &mut BTreeSet<String>) {
        match self {
            Kind::Struct(name) => {
                found.insert(name.clone());
            }
            Kind::Optional(of) | Kind::When(_, of) | Kind::Many(_, of) | Kind::Fixed(_, of) => {
                of.structs(found)
            }
            _ => {}
        }
    }
}

/// A count or a condition of the schema in Rust: C's names of the fields read before it, with
/// `*(x)` for what a pointer points at. `prefix` goes before each field (`self.`).
fn expression(text: &str, prefix: &str) -> String {
    let text = text.replace("->", ".");
    let mut out = String::new();
    let mut chars = text.chars().peekable();
    while let Some(char) = chars.next() {
        if char == '*' && chars.peek() == Some(&'(') {
            chars.next();
            let name: String = chars.by_ref().take_while(|c| *c != ')').collect();
            write!(out, "{prefix}{}.count()", ident(&name)).unwrap();
        } else if char.is_ascii_alphabetic() || char == '_' {
            let mut name = String::from(char);
            while let Some(next) = chars.peek() {
                if next.is_ascii_alphanumeric() || *next == '_' || *next == '.' {
                    name.push(*next);
                    chars.next();
                } else {
                    break;
                }
            }
            write!(out, "{prefix}{}", ident(&name)).unwrap();
        } else {
            out.push(char);
        }
    }
    // A field alone is a flag the encoder wrote as a number.
    if out
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.')
        && text.starts_with("has")
    {
        out.push_str(" != 0");
    }
    out
}

fn main() {
    println!("cargo:rerun-if-changed=stream.schema");
    println!("cargo:rerun-if-changed=served.rs");
    println!("cargo:rerun-if-changed=build.rs");
    let text = std::fs::read_to_string("stream.schema").expect("stream.schema");

    let mut structs: BTreeMap<String, Vec<Field>> = BTreeMap::new();
    let mut commands: Vec<Command> = Vec::new();
    let mut chains: Vec<(u32, Option<u32>, String)> = Vec::new();
    let mut constants: Vec<(bool, String, i64)> = Vec::new();
    let mut in_command = false;
    for line in text.lines() {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(line) = line.strip_prefix("  ") {
            let words: Vec<&str> = line.split_whitespace().collect();
            // The chain is the one field without a name.
            let (name, words) = if words[0] == "chain" && words.len() == 1 {
                ("pNext".to_string(), &words[..])
            } else {
                (words[0].to_string(), &words[1..])
            };
            let mut iter = words.iter();
            let field = Field {
                name,
                kind: kind(&mut iter),
                replied: iter.next() == Some(&"<"),
            };
            if in_command {
                commands.last_mut().expect("a command").fields.push(field);
            } else {
                let last = structs.keys().next_back().cloned();
                let name = CURRENT.with(|c| c.borrow().clone()).or(last).unwrap();
                structs.get_mut(&name).expect("a struct").push(field);
            }
            continue;
        }
        let words: Vec<&str> = line.split_whitespace().collect();
        match words[0] {
            "struct" => {
                in_command = false;
                CURRENT.with(|c| *c.borrow_mut() = Some(words[1].to_string()));
                structs.insert(words[1].to_string(), Vec::new());
            }
            "chain" => chains.push((
                words[1].parse().expect("a type"),
                words[2].parse().ok(),
                words[3].to_string(),
            )),
            "command" => {
                in_command = true;
                commands.push(Command {
                    name: words[1].to_string(),
                    opcode: words[2].parse().expect("an opcode"),
                    result: (words[3] != "none").then(|| words[3].to_string()),
                    early: words.contains(&"early"),
                    recorded: words.contains(&"recorded"),
                    fields: Vec::new(),
                });
            }
            "const" | "result" => constants.push((
                words[0] == "result",
                words[1].to_string(),
                words[2].parse().expect("a value"),
            )),
            other => panic!("no line starts with {other}"),
        }
    }

    // Only what a served call reaches is made, beside every struct a chain can hold: an app
    // may chain any of them, and one that is not known cannot be stepped over.
    let known: BTreeSet<&str> = commands.iter().map(|c| c.name.as_str()).collect();
    for name in served::SERVED {
        assert!(known.contains(name), "gfxstream has no call {name}");
    }
    let mut wanted: BTreeSet<String> = chains.iter().map(|c| c.2.clone()).collect();
    for command in &commands {
        if served::SERVED.contains(&command.name.as_str()) {
            for field in &command.fields {
                field.kind.structs(&mut wanted);
            }
        }
    }
    let mut open: Vec<String> = wanted.iter().cloned().collect();
    while let Some(name) = open.pop() {
        let mut found = BTreeSet::new();
        for field in &structs[&name] {
            field.kind.structs(&mut found);
        }
        for name in found {
            if wanted.insert(name.clone()) {
                open.push(name);
            }
        }
    }

    let mut out = String::new();
    for name in &wanted {
        structure(&mut out, name, &structs[name]);
    }
    chained(&mut out, &chains);
    calls(&mut out, &commands);
    for (result, name, value) in &constants {
        let kind = if *result {
            "i32"
        } else if *value > i64::from(u32::MAX) {
            "u64"
        } else if *value < 0 {
            "i32"
        } else {
            "u32"
        };
        writeln!(out, "pub const {name}: {kind} = {value};").unwrap();
    }
    // The type each struct starts with, by the struct's name.
    writeln!(
        out,
        "impl Chained {{ pub fn kind(&self) -> u32 {{ match self {{"
    )
    .unwrap();
    let mut seen = BTreeSet::new();
    for (value, _, name) in &chains {
        if seen.insert(name.clone()) {
            writeln!(out, "Chained::{name}(_) => {value},").unwrap();
        }
    }
    writeln!(
        out,
        "}} }}\n/// The struct `one` is, with nothing in it but its type.
        pub fn blank(&self) -> Chained {{ match self {{"
    )
    .unwrap();
    for name in &seen {
        writeln!(
            out,
            "Chained::{name}(one) => Chained::{name}({name} {{ sType: one.sType, ..Default::default() }}),"
        )
        .unwrap();
    }
    writeln!(out, "}} }} }}").unwrap();

    let dir = std::env::var("OUT_DIR").expect("OUT_DIR");
    std::fs::write(format!("{dir}/vk.rs"), out).expect("writing vk.rs");
}

thread_local! {
    /// The struct whose fields are being read.
    static CURRENT: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
}

fn structure(out: &mut String, name: &str, fields: &[Field]) {
    let chained = fields.iter().any(|f| matches!(f.kind, Kind::Chain));
    writeln!(
        out,
        "#[derive(Debug, Clone, PartialEq)]\npub struct {name} {{"
    )
    .unwrap();
    if chained {
        writeln!(out, "pub sType: u32,").unwrap();
    }
    for field in fields {
        writeln!(out, "pub {}: {},", ident(&field.name), field.kind.rust()).unwrap();
    }
    writeln!(
        out,
        "}}\nimpl Default for {name} {{ fn default() -> Self {{ {name} {{"
    )
    .unwrap();
    if chained {
        writeln!(out, "sType: 0,").unwrap();
    }
    for field in fields {
        // An array longer than 32 has no default of its own.
        let value = match &field.kind {
            Kind::Fixed(..) => "std::array::from_fn(|_| Default::default())",
            _ => "Default::default()",
        };
        writeln!(out, "{}: {value},", ident(&field.name)).unwrap();
    }
    writeln!(out, "}} }} }}\nimpl {name} {{").unwrap();
    writeln!(
        out,
        "pub fn read(input: &mut Reader<'_>) -> Result<Self, WireError> {{ Self::read_under(input, None) }}"
    )
    .unwrap();
    // `root` is the type of the struct a chain hangs from: the first of the chain.
    writeln!(
        out,
        "pub fn read_under(input: &mut Reader<'_>, root: Option<u32>) -> Result<Self, WireError> {{ let _ = root;"
    )
    .unwrap();
    if chained {
        writeln!(
            out,
            "let sType = input.u32()?; let root = root.or(Some(sType));"
        )
        .unwrap();
    }
    for field in fields {
        writeln!(out, "let {} = {};", ident(&field.name), field.kind.read()).unwrap();
    }
    writeln!(out, "Ok({name} {{").unwrap();
    if chained {
        writeln!(out, "sType,").unwrap();
    }
    for field in fields {
        writeln!(out, "{},", ident(&field.name)).unwrap();
    }
    writeln!(out, "}}) }}\npub fn write(&self, w: &mut Writer) {{").unwrap();
    if chained {
        writeln!(out, "w.u32(self.sType);").unwrap();
    }
    for field in fields {
        let at = format!("&self.{}", ident(&field.name));
        writeln!(out, "{}", field.kind.write(&at, "self.")).unwrap();
    }
    writeln!(out, "}} }}").unwrap();
}

fn chained(out: &mut String, chains: &[(u32, Option<u32>, String)]) {
    let names: BTreeSet<&String> = chains.iter().map(|c| &c.2).collect();
    writeln!(
        out,
        "/// A struct a pNext points at.\n#[derive(Debug, Clone, PartialEq)]\npub enum Chained {{"
    )
    .unwrap();
    for name in &names {
        writeln!(out, "{name}({name}),").unwrap();
    }
    writeln!(out, "}}\nimpl Chained {{").unwrap();
    writeln!(
        out,
        "pub fn read(input: &mut Reader<'_>, root: Option<u32>) -> Result<Option<Box<Chained>>, WireError> {{
        if input.be32()? == 0 {{ return Ok(None); }}
        let kind = input.u32()?;
        let one = match (kind, root.unwrap_or(0)) {{"
    )
    .unwrap();
    for (value, root, name) in chains.iter().filter(|c| c.1.is_some()) {
        let root = root.unwrap();
        writeln!(
            out,
            "({value}, {root}) => Chained::{name}({name}::read_under(input, root)?),"
        )
        .unwrap();
    }
    for (value, _, name) in chains.iter().filter(|c| c.1.is_none()) {
        writeln!(
            out,
            "({value}, _) => Chained::{name}({name}::read_under(input, root)?),"
        )
        .unwrap();
    }
    writeln!(
        out,
        "_ => return Err(WireError::Chain(kind)) }};
        Ok(Some(Box::new(one))) }}
        pub fn write(one: &Option<Box<Chained>>, w: &mut Writer) {{
        let Some(one) = one else {{ w.be32(0); return; }};
        let at = w.len(); w.be32(0); w.u32(one.kind());
        match &**one {{"
    )
    .unwrap();
    for name in &names {
        writeln!(out, "Chained::{name}(one) => one.write(w),").unwrap();
    }
    writeln!(
        out,
        "}} let size = (w.len() - at - 4) as u32; w.set_be32(at, size); }}
        /// What this one's own chain holds.
        pub fn next(&self) -> Option<&Chained> {{ match self {{"
    )
    .unwrap();
    for name in &names {
        writeln!(out, "Chained::{name}(one) => one.pNext.as_deref(),").unwrap();
    }
    writeln!(
        out,
        "}} }}\npub fn next_mut(&mut self) -> &mut Option<Box<Chained>> {{ match self {{"
    )
    .unwrap();
    for name in &names {
        writeln!(out, "Chained::{name}(one) => &mut one.pNext,").unwrap();
    }
    writeln!(out, "}} }} }}").unwrap();
}

fn calls(out: &mut String, commands: &[Command]) {
    let served: Vec<&Command> = commands
        .iter()
        .filter(|c| served::SERVED.contains(&c.name.as_str()))
        .collect();
    for command in &served {
        let name = &command.name;
        writeln!(
            out,
            "#[derive(Debug, Clone, Default, PartialEq)]\npub struct {name} {{"
        )
        .unwrap();
        for field in &command.fields {
            writeln!(out, "pub {}: {},", ident(&field.name), field.kind.rust()).unwrap();
        }
        writeln!(out, "}}\nimpl {name} {{").unwrap();
        writeln!(
            out,
            "/// `recorded_in`: the call comes from a batch recorded into that command buffer, which does not name it again.
            pub fn read(input: &mut Reader<'_>, recorded_in: Option<u64>) -> Result<Self, WireError> {{ let _ = recorded_in;"
        )
        .unwrap();
        for (at, field) in command.fields.iter().enumerate() {
            let read = field.kind.read();
            if at == 0 && command.recorded {
                writeln!(
                    out,
                    "let {} = match recorded_in {{ Some(buffer) => buffer, None => {read} }};",
                    ident(&field.name)
                )
                .unwrap();
            } else {
                writeln!(out, "let {} = {read};", ident(&field.name)).unwrap();
            }
        }
        writeln!(out, "Ok({name} {{").unwrap();
        for field in &command.fields {
            writeln!(out, "{},", ident(&field.name)).unwrap();
        }
        writeln!(
            out,
            "}}) }}\npub fn write(&self, w: &mut Writer, recorded: bool) {{ let _ = recorded;"
        )
        .unwrap();
        for (at, field) in command.fields.iter().enumerate() {
            let place = format!("&self.{}", ident(&field.name));
            let write = field.kind.write(&place, "self.");
            if at == 0 && command.recorded {
                writeln!(out, "if !recorded {{ {write} }}").unwrap();
            } else {
                writeln!(out, "{write}").unwrap();
            }
        }
        writeln!(
            out,
            "}}\npub fn write_reply(&self, w: &mut Writer) {{ let _ = w;"
        )
        .unwrap();
        for field in command.fields.iter().filter(|f| f.replied) {
            let place = format!("&self.{}", ident(&field.name));
            writeln!(out, "{}", field.kind.write(&place, "self.")).unwrap();
        }
        writeln!(
            out,
            "}}\npub fn read_reply(&mut self, input: &mut Reader<'_>) -> Result<(), WireError> {{ let _ = &input;"
        )
        .unwrap();
        for field in &command.fields {
            if !field.replied {
                // A count that is not written back is the one the guest asked with.
                let used = command
                    .fields
                    .iter()
                    .filter(|f| f.replied)
                    .any(|f| f.kind.read().contains(&ident(&field.name)));
                if used {
                    writeln!(out, "let {0} = self.{0}.clone();", ident(&field.name)).unwrap();
                }
                continue;
            }
            writeln!(out, "let {} = {};", ident(&field.name), field.kind.read()).unwrap();
        }
        for field in command.fields.iter().filter(|f| f.replied) {
            writeln!(out, "self.{0} = {0};", ident(&field.name)).unwrap();
        }
        writeln!(out, "Ok(()) }} }}").unwrap();
    }

    writeln!(
        out,
        "/// One call of the guest's.\n#[allow(clippy::large_enum_variant)]\n#[derive(Debug, Clone, PartialEq)]\npub enum Call {{"
    )
    .unwrap();
    for command in &served {
        writeln!(out, "{0}({0}),", command.name).unwrap();
    }
    // An extension's name for a call that is served, with the same layout.
    let shape = |command: &Command| -> Vec<String> {
        let kinds = command.fields.iter();
        kinds
            .map(|f| format!("{} {:?} {}", f.name, f.kind, f.replied))
            .collect()
    };
    let mut opcodes: BTreeMap<&str, String> = BTreeMap::new();
    for command in &served {
        let mut all = command.opcode.to_string();
        for suffix in ["KHR", "EXT"] {
            let other = format!("{}{suffix}", command.name);
            if let Some(other) = commands.iter().find(|c| c.name == other) {
                assert!(
                    shape(other) == shape(command),
                    "{} is not {}",
                    other.name,
                    command.name
                );
                write!(all, " | {}", other.opcode).unwrap();
            }
        }
        opcodes.insert(&command.name, all);
    }
    writeln!(out, "}}\nimpl Call {{\npub fn read(opcode: u32, input: &mut Reader<'_>, recorded_in: Option<u64>) -> Result<Call, WireError> {{ Ok(match opcode {{").unwrap();
    for command in &served {
        // A batch holds only calls a command buffer records.
        let guard = if command.recorded {
            ""
        } else {
            " if recorded_in.is_none()"
        };
        writeln!(
            out,
            "{}{guard} => Call::{1}({1}::read(input, recorded_in)?),",
            opcodes[command.name.as_str()],
            command.name
        )
        .unwrap();
    }
    writeln!(out, "_ => return Err(WireError::Call(opcode)) }}) }}").unwrap();
    writeln!(
        out,
        "pub fn write(&self, w: &mut Writer, recorded: bool) {{ match self {{"
    )
    .unwrap();
    for command in &served {
        writeln!(
            out,
            "Call::{}(call) => call.write(w, recorded),",
            command.name
        )
        .unwrap();
    }
    writeln!(
        out,
        "}} }}\n/// The command buffer the call is recorded into, when it is one that records.
        pub fn records_into(&self) -> Option<u64> {{ match self {{"
    )
    .unwrap();
    for command in served.iter().filter(|c| c.recorded) {
        writeln!(
            out,
            "Call::{}(call) => Some(call.commandBuffer),",
            command.name
        )
        .unwrap();
    }
    writeln!(out, "_ => None,").unwrap();
    writeln!(out, "}} }}\npub fn opcode(&self) -> u32 {{ match self {{").unwrap();
    for command in &served {
        writeln!(out, "Call::{}(_) => {},", command.name, command.opcode).unwrap();
    }
    writeln!(
        out,
        "}} }}\n/// Whether the calls after this one may run while it is still waited for.
        pub fn lets_others_pass(&self) -> bool {{ matches!(self, {}) }}",
        served
            .iter()
            .filter(|c| c.early)
            .map(|c| format!("Call::{}(_)", c.name))
            .collect::<Vec<_>>()
            .join("|")
    )
    .unwrap();
    writeln!(
        out,
        "/// The answer the guest waits for: what the call wrote back, then `result` as the call's own type.
        /// `None` when the guest does not wait.
        pub fn reply(&self, result: i64) -> Option<Vec<u8>> {{ let mut w = Writer::new(); match self {{"
    )
    .unwrap();
    for command in &served {
        let name = &command.name;
        match command.result.as_deref() {
            None => writeln!(out, "Call::{name}(_) => return None,").unwrap(),
            Some("void") => {
                writeln!(out, "Call::{name}(call) => call.write_reply(&mut w),").unwrap()
            }
            Some(kind) => writeln!(
                out,
                "Call::{name}(call) => {{ call.write_reply(&mut w); w.{kind}(result as {kind}); }}"
            )
            .unwrap(),
        }
    }
    writeln!(
        out,
        "}} Some(w.into_bytes()) }}
        /// Takes the answer in, as the guest does: what was written back, and the result.
        pub fn read_reply(&mut self, input: &mut Reader<'_>) -> Result<i64, WireError> {{ match self {{"
    )
    .unwrap();
    for command in &served {
        let name = &command.name;
        match command.result.as_deref() {
            None => writeln!(out, "Call::{name}(_) => Ok(0),").unwrap(),
            Some("void") => writeln!(
                out,
                "Call::{name}(call) => {{ call.read_reply(input)?; Ok(0) }}"
            )
            .unwrap(),
            Some(kind) => writeln!(
                out,
                "Call::{name}(call) => {{ call.read_reply(input)?; Ok(input.{kind}()? as i64) }}"
            )
            .unwrap(),
        }
    }
    writeln!(out, "}} }} }}").unwrap();

    writeln!(
        out,
        "/// What gfxstream calls the call of `opcode`, served or not.\npub fn call_name(opcode: u32) -> Option<&'static str> {{ Some(match opcode {{"
    )
    .unwrap();
    for command in commands {
        writeln!(out, "{} => \"{}\",", command.opcode, command.name).unwrap();
    }
    writeln!(out, "_ => return None }}) }}").unwrap();
}
