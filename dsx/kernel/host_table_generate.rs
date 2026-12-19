// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
//! Reads `host_table.calls`, the only definition of the table the host process gives the
//! kernel, and writes that table for each side: the kernel's `asm/host_table.h` and the host's
//! `HostTable` with what start.rs needs around it. `build.rs` and `tests/host_table.rs` include
//! this file, so it uses nothing but the standard library.

use std::collections::HashSet;
use std::fmt::Write;

/// What a call that never comes back returns.
const NEVER: &str = "never";

/// A name for a type, as each language spells it.
struct Type {
    name: String,
    c: String,
    rust: String,
}

enum Kind {
    /// A value the host fills in, of this type.
    Value(String),
    /// A call the host answers: its arguments, and what it returns.
    Call {
        arguments: Vec<(String, String)>,
        returns: Option<String>,
    },
}

struct Entry {
    comment: Vec<String>,
    name: String,
    kind: Kind,
}

/// The table, in the order its entries lie in memory.
pub struct Table {
    types: Vec<Type>,
    entries: Vec<Entry>,
}

impl Table {
    fn ty(&self, name: &str) -> &Type {
        self.types
            .iter()
            .find(|ty| ty.name == name)
            .expect("a type parse() checked")
    }

    /// The entry names, in their order.
    pub fn names(&self) -> Vec<&str> {
        self.entries
            .iter()
            .map(|entry| entry.name.as_str())
            .collect()
    }
}

fn is_name(word: &str) -> bool {
    let mut chars = word.chars();
    chars
        .next()
        .is_some_and(|first| first.is_ascii_lowercase() || first == '_')
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
}

/// Reads the definition. Each error names the line it is on.
pub fn parse(text: &str) -> Result<Table, String> {
    let mut table = Table {
        types: Vec::new(),
        entries: Vec::new(),
    };
    let mut comment = Vec::new();
    let mut names = HashSet::new();
    for (index, line) in text.lines().enumerate() {
        let at = |what: String| format!("host_table.calls line {}: {what}", index + 1);
        let line = line.trim_end();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(rest) = line.strip_prefix("///") {
            comment.push(rest.strip_prefix(' ').unwrap_or(rest).to_owned());
            continue;
        }
        let (keyword, rest) = line
            .split_once(' ')
            .ok_or_else(|| at(format!("`{line}` says nothing")))?;
        match keyword {
            "type" => {
                if !comment.is_empty() {
                    return Err(at("a type carries no comment".into()));
                }
                let (name, spelled) = rest
                    .split_once(' ')
                    .ok_or_else(|| at("a type needs a name, its C and its Rust".into()))?;
                let (c, rust) = spelled
                    .split_once('|')
                    .ok_or_else(|| at("a type's C and Rust are parted by `|`".into()))?;
                if !is_name(name) || name == NEVER || table.types.iter().any(|t| t.name == name) {
                    return Err(at(format!("`{name}` cannot name a type")));
                }
                table.types.push(Type {
                    name: name.to_owned(),
                    c: c.trim().to_owned(),
                    rust: rust.trim().to_owned(),
                });
            }
            "value" => {
                let (name, ty) = rest
                    .split_once(' ')
                    .ok_or_else(|| at("a value needs a name and a type".into()))?;
                known(&table, ty).map_err(at)?;
                table.entries.push(Entry {
                    comment: std::mem::take(&mut comment),
                    name: name.to_owned(),
                    kind: Kind::Value(ty.to_owned()),
                });
            }
            "call" => {
                let (name, rest) = rest
                    .split_once('(')
                    .ok_or_else(|| at("a call's arguments are in parentheses".into()))?;
                let (inside, after) = rest
                    .split_once(')')
                    .ok_or_else(|| at("a call's arguments are in parentheses".into()))?;
                let mut arguments = Vec::new();
                for argument in inside.split(',').map(str::trim).filter(|a| !a.is_empty()) {
                    let (argument, ty) = argument
                        .split_once(':')
                        .ok_or_else(|| at(format!("`{argument}` needs `name: type`")))?;
                    let (argument, ty) = (argument.trim(), ty.trim());
                    if !is_name(argument) {
                        return Err(at(format!("`{argument}` cannot name an argument")));
                    }
                    known(&table, ty).map_err(at)?;
                    arguments.push((argument.to_owned(), ty.to_owned()));
                }
                let after = after.trim();
                let returns = if after.is_empty() {
                    None
                } else {
                    let ty = after
                        .strip_prefix("->")
                        .ok_or_else(|| at(format!("`{after}` is not `-> type`")))?
                        .trim();
                    if ty != NEVER {
                        known(&table, ty).map_err(at)?;
                    }
                    Some(ty.to_owned())
                };
                table.entries.push(Entry {
                    comment: std::mem::take(&mut comment),
                    name: name.trim().to_owned(),
                    kind: Kind::Call { arguments, returns },
                });
            }
            _ => return Err(at(format!("`{keyword}` is not type, value or call"))),
        }
        if keyword != "type" {
            let name = &table.entries[table.entries.len() - 1].name;
            if !is_name(name) || !names.insert(name.clone()) {
                return Err(at(format!("`{name}` cannot name an entry, or names two")));
            }
        }
    }
    if !comment.is_empty() {
        return Err("host_table.calls ends with a comment that no entry carries".into());
    }
    Ok(table)
}

fn known(table: &Table, ty: &str) -> Result<(), String> {
    if table.types.iter().any(|t| t.name == ty) {
        Ok(())
    } else {
        Err(format!("no type is called `{ty}`"))
    }
}

/// `type name`, with no space after a pointer's star.
fn c_spelled(ty: &str, name: &str) -> String {
    if ty.ends_with('*') {
        format!("{ty}{name}")
    } else {
        format!("{ty} {name}")
    }
}

/// The kernel's `asm/host_table.h`.
pub fn c_header(table: &Table) -> String {
    let mut out = String::from(
        "/* SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0 */\n\
         /*\n \
         * Generated from dsx/kernel/host_table.calls by dsx/kernel/host_table_generate.rs. Do\n \
         * not edit: change host_table.calls, then write this file again with\n \
         * UPDATE_HOST_TABLE=1 cargo test -p dsx-kernel --test host_table.\n \
         */\n\
         #ifndef _ASM_HOSTED_HOST_TABLE_H\n\
         #define _ASM_HOSTED_HOST_TABLE_H\n\
         \n\
         struct hosted_host {\n",
    );
    for entry in &table.entries {
        match entry.comment.as_slice() {
            [] => {}
            [line] => {
                let _ = writeln!(out, "\t/* {line} */");
            }
            lines => {
                out.push_str("\t/*\n");
                for line in lines {
                    if line.is_empty() {
                        out.push_str("\t *\n");
                    } else {
                        let _ = writeln!(out, "\t * {line}");
                    }
                }
                out.push_str("\t */\n");
            }
        }
        match &entry.kind {
            Kind::Value(ty) => {
                let _ = writeln!(out, "\t{};", c_spelled(&table.ty(ty).c, &entry.name));
            }
            Kind::Call { arguments, returns } => {
                let arguments = if arguments.is_empty() {
                    "void".to_owned()
                } else {
                    arguments
                        .iter()
                        .map(|(name, ty)| c_spelled(&table.ty(ty).c, name))
                        .collect::<Vec<_>>()
                        .join(", ")
                };
                let (returns, after) = match returns.as_deref() {
                    None => ("void", ""),
                    Some(NEVER) => ("void", " __attribute__((noreturn))"),
                    Some(ty) => (table.ty(ty).c.as_str(), ""),
                };
                let called = format!("(*{})({arguments}){after}", entry.name);
                let _ = writeln!(out, "\t{};", c_spelled(returns, &called));
            }
        }
    }
    out.push_str("};\n\n#endif\n");
    out
}

/// The arguments and what follows them in a Rust function's type.
fn rust_signature(table: &Table, arguments: &[(String, String)], returns: Option<&str>) -> String {
    let arguments = arguments
        .iter()
        .map(|(name, ty)| format!("{name}: {}", table.ty(ty).rust))
        .collect::<Vec<_>>()
        .join(", ");
    match returns {
        None => format!("({arguments})"),
        Some(NEVER) => format!("({arguments}) -> !"),
        Some(ty) => format!("({arguments}) -> {}", table.ty(ty).rust),
    }
}

/// The host's `HostTable`, the calls that move to the host thread's stack, their declarations,
/// `host_table!` that fills the calls in, and the place of each entry for the tests. start.rs
/// includes it after `on_the_hosts_stack!`.
pub fn rust(table: &Table) -> String {
    let mut out = String::from(
        "// Generated from host_table.calls by host_table_generate.rs. Do not edit.\n\
         \n\
         /// What the host gives the kernel, as the kernel's `asm/host_table.h` lays it out. The\n\
         /// kernel reads it; nothing here does.\n\
         #[allow(dead_code)]\n\
         #[repr(C)]\n\
         pub struct HostTable {\n",
    );
    for entry in &table.entries {
        for line in &entry.comment {
            if line.is_empty() {
                out.push_str("    //\n");
            } else {
                let _ = writeln!(out, "    // {line}");
            }
        }
        match &entry.kind {
            Kind::Value(ty) => {
                let _ = writeln!(out, "    {}: {},", entry.name, table.ty(ty).rust);
            }
            Kind::Call { arguments, returns } => {
                let signature = rust_signature(table, arguments, returns.as_deref());
                let unsafety = if returns.as_deref() == Some(NEVER) {
                    ""
                } else {
                    "unsafe "
                };
                let _ = writeln!(
                    out,
                    "    {}: kernel_abi!(type {unsafety}fn{signature}),",
                    entry.name
                );
            }
        }
    }
    out.push_str("}\n\non_the_hosts_stack! {\n");
    let stacked = || {
        table.entries.iter().filter_map(|entry| match &entry.kind {
            Kind::Call { arguments, returns } if returns.as_deref() != Some(NEVER) => {
                Some((entry, arguments, returns.as_deref()))
            }
            _ => None,
        })
    };
    for (entry, _, _) in stacked() {
        let _ = writeln!(out, "    table_{0} => {0};", entry.name);
    }
    out.push_str("}\n\nkernel_abi! { extern {\n");
    for (entry, arguments, returns) in stacked() {
        let signature = rust_signature(table, arguments, returns);
        let _ = writeln!(out, "    fn table_{}{signature};", entry.name);
    }
    out.push_str(
        "} }\n\
         \n\
         /// The table with its calls filled in: the values are given, as in a struct expression.\n\
         macro_rules! host_table {\n    \
             ($($value:ident $(: $is:expr)?),* $(,)?) => {\n        \
                 HostTable {\n            \
                     $($value $(: $is)?,)*\n",
    );
    for entry in &table.entries {
        match &entry.kind {
            Kind::Call { returns, .. } if returns.as_deref() == Some(NEVER) => {
                let _ = writeln!(out, "            {},", entry.name);
            }
            Kind::Call { .. } => {
                let _ = writeln!(out, "            {0}: table_{0},", entry.name);
            }
            Kind::Value(_) => {}
        }
    }
    let _ = write!(
        out,
        "        }}\n    \
             }};\n\
         }}\n\
         \n\
         /// Each entry's name and where it lies in [`HostTable`].\n\
         #[cfg(test)]\n\
         const HOST_TABLE_LAYOUT: [(&str, usize); {}] = [\n",
        table.entries.len()
    );
    for entry in &table.entries {
        let _ = writeln!(
            out,
            "    (\"{0}\", std::mem::offset_of!(HostTable, {0})),",
            entry.name
        );
    }
    out.push_str("];\n");
    out
}
