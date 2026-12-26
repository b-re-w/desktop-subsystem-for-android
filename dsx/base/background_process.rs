//! Starting a helper program in the background, without the busy pointer.
//!
//! A subsystem starts programs of its own that the user did not ask for: a short-lived copy of
//! itself that lists the cameras or the video formats, a graphics renderer, its window
//! manager, the setup program of an update. When Windows starts a program it
//! shows the "app starting" pointer until the program first waits for input or a few seconds
//! pass, unless the start says not to (`STARTF_FORCEOFFFEEDBACK`). A helper with no window
//! never waits for input, so each start would spin the pointer for seconds while the user
//! works in another program.
//!
//! The standard library's `Command` sets no start-up flags, so a helper started through it
//! always shows the pointer. Helpers are started through [`spawn`] instead, and the places
//! that call `CreateProcessW` themselves take their start-up information from
//! [`startup_info`].

/// Joins `program` and `args` into one Windows command line, quoted so the program splits it
/// back into the same arguments (as `CommandLineToArgvW` and the C runtime split it): an
/// argument with a space, a tab or a quote, or an empty one, goes in quotes, a quote inside
/// is escaped, and the backslashes before a quote are doubled.
pub fn command_line(program: &str, args: &[String]) -> String {
    let mut line = format!("\"{program}\"");
    for arg in args {
        line.push(' ');
        quote_into(arg, &mut line);
    }
    line
}

fn quote_into(arg: &str, line: &mut String) {
    let plain = !arg.is_empty() && !arg.contains([' ', '\t', '"', '\n', '\x0b']);
    if plain {
        line.push_str(arg);
        return;
    }
    line.push('"');
    let mut backslashes = 0usize;
    for c in arg.chars() {
        match c {
            '\\' => backslashes += 1,
            '"' => {
                // The backslashes before a quote are doubled, and the quote escaped.
                line.extend(std::iter::repeat_n('\\', backslashes * 2 + 1));
                line.push('"');
                backslashes = 0;
                continue;
            }
            _ => {}
        }
        if c != '\\' {
            line.extend(std::iter::repeat_n('\\', backslashes));
            backslashes = 0;
            line.push(c);
        }
    }
    // The backslashes before the closing quote are doubled too.
    line.extend(std::iter::repeat_n('\\', backslashes * 2));
    line.push('"');
}

// Starting a helper on Windows.
#[cfg(windows)]
#[path = "background_process.mingw.rs"]
pub mod host;
#[cfg(windows)]
pub use host::{
    pipe, spawn, start, startup_info, Background, BackgroundChild, Console, Output, PipeOutput,
    Start,
};

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|a| a.to_string()).collect()
    }

    #[test]
    fn nfr1_a_helper_command_line_splits_back_into_its_arguments() {
        assert_eq!(
            command_line(
                r"C:\Program Files\Subsystem\host-wm.exe",
                &args(&["--list-cameras"])
            ),
            r#""C:\Program Files\Subsystem\host-wm.exe" --list-cameras"#
        );
        // A camera's link has backslashes but no space: it goes as it is.
        assert_eq!(
            command_line("host-wm.exe", &args(&[r"\\?\usb#vid_1#{65e8}\global"])),
            r#""host-wm.exe" \\?\usb#vid_1#{65e8}\global"#
        );
        assert_eq!(
            command_line("p", &args(&["", "a b", r#"say "hi""#, r"dir\", r#"x\"y"#])),
            r#""p" "" "a b" "say \"hi\"" dir\ "x\\\"y""#
        );
        // Backslashes before the closing quote are doubled, so the quote still closes.
        assert_eq!(command_line("p", &args(&[r"C:\a b\"])), r#""p" "C:\a b\\""#);
    }
}
