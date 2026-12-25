//! macOS: a subsystem's profiles for the Terminal app, one `.terminal` settings file each.
//! Terminal has no folder it reads profiles from by itself, so the files go in the product's
//! own folder, and opening one (from the product's menu or the Finder) imports the profile and
//! opens a window running its command.

use std::path::{Path, PathBuf};

use super::TerminalProfile;

fn xml(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// A shell command for Terminal: each argument in single quotes.
fn shell_command(command: &[String]) -> String {
    command
        .iter()
        .map(|a| format!("'{}'", a.replace('\'', r"'\''")))
        .collect::<Vec<_>>()
        .join(" ")
}

/// The `.terminal` settings of `profile`: its name, the command it runs, and the folder it
/// starts in.
pub fn settings_plist(profile: &TerminalProfile) -> String {
    let command = format!(
        "cd {} && exec {}",
        match profile.starting_folder.strip_prefix('~') {
            // The home folder, which only an unquoted `~` or `$HOME` names.
            Some(rest) => format!("\"$HOME\"{}", shell_command(&[rest.to_string()])),
            None => shell_command(std::slice::from_ref(&profile.starting_folder)),
        },
        shell_command(&profile.command)
    );
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
<plist version=\"1.0\">\n<dict>\n\
\t<key>name</key>\n\t<string>{}</string>\n\
\t<key>type</key>\n\t<string>Window Settings</string>\n\
\t<key>CommandString</key>\n\t<string>{}</string>\n\
\t<key>RunCommandAsShell</key>\n\t<false/>\n\
\t<key>ProfileCurrentVersion</key>\n\t<real>2.07</real>\n\
</dict>\n</plist>\n",
        xml(&profile.name),
        xml(&command)
    )
}

/// The file name of `profile`'s settings.
pub fn file_name(profile: &TerminalProfile) -> String {
    let safe: String = profile
        .name
        .chars()
        .map(|c| if c == '/' || c == ':' { '-' } else { c })
        .collect();
    format!("{safe}.terminal")
}

/// Writes one settings file for each profile in `folder`, and removes the `.terminal` files
/// there that are no profile's any more.
pub fn write_in(folder: &Path, profiles: &[TerminalProfile]) -> Result<Vec<PathBuf>, String> {
    std::fs::create_dir_all(folder).map_err(|e| format!("{}: {e}", folder.display()))?;
    let wanted: Vec<String> = profiles.iter().map(file_name).collect();
    if let Ok(entries) = std::fs::read_dir(folder) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.ends_with(".terminal") && !wanted.contains(&name) {
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }
    let mut written = Vec::new();
    for (profile, name) in profiles.iter().zip(wanted) {
        let path = folder.join(name);
        std::fs::write(&path, settings_plist(profile))
            .map_err(|e| format!("{}: {e}", path.display()))?;
        written.push(path);
    }
    Ok(written)
}

/// Removes the settings files in `folder`, and the folder when nothing else is in it.
pub fn remove_in(folder: &Path) -> Result<(), String> {
    if !folder.exists() {
        return Ok(());
    }
    write_in(folder, &[])?;
    // Refused while it holds a file of the user's own, which stays.
    let _ = std::fs::remove_dir(folder);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::terminal::{profile, NameBegins};

    #[test]
    fn fr46_a_terminal_profile_runs_the_shell_command() {
        let p = profile(
            NameBegins::Product,
            "DSL",
            "Ubuntu",
            vec![
                "/Applications/DSL.app/Contents/MacOS/dsl".into(),
                "shell".into(),
            ],
            "",
            "~",
        );
        let plist = settings_plist(&p);
        assert!(plist.contains("<string>DSL (Ubuntu)</string>"));
        assert!(plist.contains("exec '/Applications/DSL.app/Contents/MacOS/dsl' 'shell'"));
    }
}
