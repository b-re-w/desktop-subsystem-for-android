//! A name a user reads (an app's, a document's) made into the name of a file.

use crate::safe_paths::is_device_name;

/// The longest name a file gets from a label, in characters, before its extension. Paths in a
/// user's profile stay well under Windows' classic 260-character limit with it.
pub const MAX_NAME: usize = 64;

/// `label` as a file's name, without an extension: what no host allows in a name is taken out,
/// and a name some hosts keep for a device gets a `_` after it. `fallback` stands in when
/// nothing usable is left; it must be a file name already.
pub fn file_stem(label: &str, fallback: &str) -> String {
    let cleaned: String = label
        .chars()
        .filter(|c| !c.is_control() && !"<>:\"/\\|?*".contains(*c))
        .collect();
    let mut name: String = cleaned.trim().chars().take(MAX_NAME).collect();
    // Windows drops trailing dots and spaces from a file name, and a leading dot hides the
    // file on Linux and macOS.
    name.truncate(name.trim_end_matches(['.', ' ']).len());
    let name = name.trim_start_matches(['.', ' ']).to_string();
    if name.is_empty() {
        return fallback.to_string();
    }
    // A name whose part before the first dot is a device's (`CON`, `COM1`) opens the device,
    // with a superscript digit too.
    let stem = name
        .split('.')
        .next()
        .unwrap_or("")
        .trim_end()
        .replace('\u{b9}', "1")
        .replace('\u{b2}', "2")
        .replace('\u{b3}', "3");
    if is_device_name(&stem) {
        return format!("{name}_");
    }
    name
}

/// The first of `candidates` a program may use for its own file in a folder it shares with
/// other programs: the name its file has already (`current`), or one that none of its other
/// files has (`ours`) and nothing else in the folder has (`exists`). Names are compared without
/// regard to case, as Windows and macOS compare them. `None` when every candidate is taken.
pub fn free_name(
    candidates: impl IntoIterator<Item = String>,
    current: Option<&str>,
    ours: impl Fn(&str) -> bool,
    exists: impl Fn(&str) -> bool,
) -> Option<String> {
    let current = current.map(str::to_lowercase);
    candidates.into_iter().find(|name| {
        let lower = name.to_lowercase();
        current.as_deref() == Some(lower.as_str()) || (!ours(&lower) && !exists(name))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_label_becomes_a_name_every_host_takes() {
        assert_eq!(file_stem("Text Editor", "x"), "Text Editor");
        assert_eq!(file_stem("AC/DC: Live?", "x"), "ACDC Live");
        assert_eq!(file_stem("Wait...", "x"), "Wait");
        assert_eq!(file_stem(".hidden", "x"), "hidden");
        assert_eq!(file_stem("  ", "org.example.App"), "org.example.App");
        assert_eq!(file_stem("???", "org.example.App"), "org.example.App");
        assert_eq!(file_stem("Con", "x"), "Con_");
        assert_eq!(file_stem("COM\u{b9}.port", "x"), "COM\u{b9}.port_");
        assert_eq!(file_stem("텍스트 편집기", "x"), "텍스트 편집기");
        assert_eq!(file_stem(&"a".repeat(200), "x").len(), MAX_NAME);
    }

    #[test]
    fn a_name_someone_else_has_is_left_to_them() {
        let two = || ["Files.lnk".to_string(), "Files (id).lnk".to_string()];
        let none = |_: &str| false;
        assert_eq!(free_name(two(), None, none, none).unwrap(), "Files.lnk");
        // Another program's file.
        let theirs = |name: &str| name == "Files.lnk";
        assert_eq!(
            free_name(two(), None, none, theirs).unwrap(),
            "Files (id).lnk"
        );
        // The entry's own file, though it is there.
        assert_eq!(
            free_name(two(), Some("files.lnk"), none, theirs).unwrap(),
            "Files.lnk"
        );
        assert_eq!(free_name(two(), None, |_| true, none), None);
    }
}
