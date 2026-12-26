//! The text of a freedesktop.org desktop entry (a `.desktop` file): its values' escapes and the
//! quoting of its commands. A subsystem writes such entries for its apps on a Linux host, and a
//! Linux guest's own apps are described by them.

/// `value` as an entry's string value: the specification's escapes for backslashes, tabs and
/// line breaks. Other control characters are left out.
pub fn escape(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len());
    for c in value.chars() {
        match c {
            '\\' => escaped.push_str("\\\\"),
            '\n' => escaped.push_str("\\n"),
            '\r' => escaped.push_str("\\r"),
            '\t' => escaped.push_str("\\t"),
            c if c.is_control() => {}
            c => escaped.push(c),
        }
    }
    escaped
}

/// A string value as it was before [`escape`].
pub fn unescape(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('r') => out.push('\r'),
            Some('t') => out.push('\t'),
            Some('s') => out.push(' '),
            // A list keeps its separators' escapes for `list` to read.
            Some(other) => out.push(other),
            None => out.push('\\'),
        }
    }
    out
}

/// The items of a list value: they end at `;`, and `\;` is a semicolon in one.
pub fn list(value: &str) -> Vec<String> {
    let mut items = Vec::new();
    let mut item = String::new();
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        match c {
            ';' => items.push(std::mem::take(&mut item)),
            '\\' => {
                item.push('\\');
                item.extend(chars.next());
            }
            c => item.push(c),
        }
    }
    items.push(item);
    items
        .iter()
        .map(|item| unescape(item.trim()))
        .filter(|item| !item.is_empty())
        .collect()
}

/// An argument of `Exec`, quoted when it has to be, as the specification quotes them.
pub fn exec_argument(argument: &str) -> String {
    let plain = argument
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || "/-_.+=:,@".contains(c));
    if plain && !argument.is_empty() {
        return argument.to_string();
    }
    let mut quoted = String::from("\"");
    for c in argument.chars() {
        if matches!(c, '"' | '`' | '$' | '\\') {
            quoted.push('\\');
        }
        if c == '%' {
            quoted.push('%');
        }
        quoted.push(c);
    }
    quoted.push('"');
    // The value is read as a string first, so every backslash doubles again.
    quoted.replace('\\', "\\\\")
}

/// The command line that runs `program` with `arguments`, for `Exec`.
pub fn exec<'a>(program: &str, arguments: impl IntoIterator<Item = &'a str>) -> String {
    let mut line = exec_argument(program);
    for argument in arguments {
        line.push(' ');
        line.push_str(&exec_argument(argument));
    }
    line
}

/// The keys and values of group `group` in `text`, in order, each value as it is written. The
/// spaces the specification allows around `=` are left out.
pub fn group<'a>(text: &'a str, group: &'a str) -> impl Iterator<Item = (&'a str, &'a str)> {
    let mut inside = false;
    text.lines().filter_map(move |line| {
        let line = line.trim_end_matches('\r');
        if let Some(name) = line.strip_prefix('[') {
            inside = name.trim_end().strip_suffix(']') == Some(group);
            return None;
        }
        if !inside || line.trim_start().starts_with('#') {
            return None;
        }
        let (key, value) = line.split_once('=')?;
        Some((key.trim(), value.trim()))
    })
}

/// The value of `key` in the `[Desktop Entry]` group, unescaped: the first line of that key.
pub fn value(text: &str, key: &str) -> Option<String> {
    group(text, "Desktop Entry")
        .find(|(name, _)| *name == key)
        .map(|(_, value)| unescape(value))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_value_reads_back_as_it_was_written() {
        for text in ["plain", "a\\b", "two\nlines", "tab\there", "끝"] {
            assert_eq!(unescape(&escape(text)), text);
        }
        assert_eq!(unescape("a\\sb"), "a b");
    }

    #[test]
    fn a_list_splits_at_semicolons_that_are_not_escaped() {
        assert_eq!(list("text/plain;image/png;"), ["text/plain", "image/png"]);
        assert_eq!(list("a\\;b;c"), ["a;b", "c"]);
        assert!(list("").is_empty());
    }

    #[test]
    fn a_command_is_quoted_as_the_specification_says() {
        assert_eq!(
            exec("/opt/dsl/dsl-open", ["ubuntu", "org.x.App"]),
            "/opt/dsl/dsl-open ubuntu org.x.App"
        );
        assert_eq!(exec_argument("two words"), "\"two words\"");
        assert_eq!(exec_argument("100%"), "\"100%%\"");
        assert_eq!(exec_argument("a$b"), "\"a\\\\$b\"");
        assert_eq!(exec_argument(""), "\"\"");
    }

    #[test]
    fn a_value_is_read_from_its_own_group_only() {
        let text = "[Desktop Entry]\r\nName = App\r\n#Name=no\r\n[Desktop Action x]\r\nName=X\r\n";
        assert_eq!(value(text, "Name").as_deref(), Some("App"));
        assert_eq!(value("[Other]\nName=X", "Name"), None);
        assert_eq!(group(text, "Desktop Action x").count(), 1);
    }
}
