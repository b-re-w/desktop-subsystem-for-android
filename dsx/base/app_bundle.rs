//! The text of a macOS application bundle's `Info.plist`, for the bundles a subsystem makes for
//! its guest's apps: escaping, the bundle's names, and reading a value back.

/// `text` inside an XML element.
pub fn xml_escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            '\t' | '\n' => out.push(c),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out
}

/// What [`xml_escape`] was given.
pub fn xml_unescape(text: &str) -> String {
    text.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

/// The end of a bundle identifier made from an app's own: every character an identifier does
/// not take (letters, digits, `-` and `.`) replaced by `-`.
pub fn identifier_part(app: &str) -> String {
    app.chars()
        .map(|c| match c {
            c if c.is_ascii_alphanumeric() || c == '-' || c == '.' => c,
            _ => '-',
        })
        .collect()
}

/// The `<string>` that follows `<key>name</key>` in `plist`.
pub fn plist_string(plist: &str, name: &str) -> Option<String> {
    let key = format!("<key>{}</key>", xml_escape(name));
    let rest = &plist[plist.find(&key)? + key.len()..];
    let rest = rest.trim_start().strip_prefix("<string>")?;
    Some(xml_unescape(&rest[..rest.find("</string>")?]))
}

/// The languages a bundle declares (`CFBundleLocalizations`): the subsystems' fourteen, as
/// macOS names them. With these the entries AppKit adds to a program's own menus are in the
/// user's language too.
pub const LOCALIZATIONS: [&str; 14] = [
    "en", "ko", "ja", "zh-Hans", "zh-Hant", "es", "fr", "de", "pt-BR", "ru", "it", "vi", "id", "tr",
];

/// `items` as a plist array under `key`, or nothing when there is none.
pub fn plist_strings<S: AsRef<str>>(key: &str, items: &[S]) -> String {
    if items.is_empty() {
        return String::new();
    }
    let mut text = format!("<key>{}</key><array>", xml_escape(key));
    for item in items {
        text.push_str(&format!("<string>{}</string>", xml_escape(item.as_ref())));
    }
    text.push_str("</array>\n");
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_plist_value_reads_back_as_it_was_written() {
        let plist = format!(
            "<dict><key>Name</key>\n\t<string>{}</string><key>Other</key><true/></dict>",
            xml_escape("R&D <\"Tools\">")
        );
        assert_eq!(
            plist_string(&plist, "Name").as_deref(),
            Some("R&D <\"Tools\">")
        );
        assert_eq!(plist_string(&plist, "Other"), None);
        assert_eq!(plist_string(&plist, "Missing"), None);
    }

    #[test]
    fn an_identifier_holds_only_what_macos_takes() {
        assert_eq!(identifier_part("org.x.App_2 한"), "org.x.App-2--");
    }

    #[test]
    fn a_list_without_items_is_left_out() {
        assert_eq!(plist_strings::<&str>("K", &[]), "");
        assert_eq!(
            plist_strings("K", &["a", "b"]),
            "<key>K</key><array><string>a</string><string>b</string></array>\n"
        );
    }
}
