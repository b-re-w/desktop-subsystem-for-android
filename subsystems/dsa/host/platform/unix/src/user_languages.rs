//! The languages a user's Android starts in, read as it starts.
//!
//! What a desktop says of its user's languages, regional format and clock comes from more than
//! one place, and some of it is kept by a process from when it began. So the service runs its own
//! program again, as the user, for one answer: it reads the settings with the code the user's own
//! program reads them with afterwards ([`answer`]), so both give Android the same languages. The
//! service hears the answer when that program ends.

use std::io::Write;
use std::process::{Command, ExitCode, Stdio};

use dsa_host_core::system_settings::{SystemSettings, UserLanguages};

/// The hidden subcommand of the service's program that answers with the user's languages.
pub const HELPER_ARG: &str = "user-languages-helper";

/// Reads the languages of a user's system through the service's own program, which the command
/// it is made with runs as the user.
pub struct AskedLanguages(pub Box<dyn Fn() -> Result<Command, String> + Send>);

impl UserLanguages for AskedLanguages {
    fn read(&self) -> Result<Vec<String>, String> {
        let output = (self.0)()?
            .arg(HELPER_ARG)
            .stdin(Stdio::null())
            .stderr(Stdio::piped())
            .output()
            .map_err(|why| format!("the program that reads them cannot be run: {why}"))?;
        if !output.status.success() {
            return Err(format!(
                "the program that reads them ended with {}: {}",
                output.status,
                String::from_utf8_lossy(&output.stderr).trim()
            ));
        }
        // What it could not find out, and what it took instead.
        eprint!("{}", String::from_utf8_lossy(&output.stderr));
        languages_of(&output.stdout)
    }
}

/// The languages an answer names, one on a line.
fn languages_of(answer: &[u8]) -> Result<Vec<String>, String> {
    let text = std::str::from_utf8(answer).map_err(|_| "the answer is not text".to_string())?;
    let plain = |tag: &str| {
        tag.bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
    };
    let languages: Vec<String> = text.lines().map(str::to_owned).collect();
    match languages.iter().find(|tag| tag.is_empty() || !plain(tag)) {
        Some(tag) => Err(format!("the answer names {tag:?}, which is no language")),
        None => Ok(languages),
    }
}

/// Answers for [`AskedLanguages`] with the languages of `settings`, or with why they cannot be
/// read.
pub fn answer(settings: Result<SystemSettings, String>) -> ExitCode {
    let said = settings.and_then(|settings| {
        let mut text = settings.checked().guest_languages().join("\n");
        if !text.is_empty() {
            text.push('\n');
        }
        std::io::stdout()
            .write_all(text.as_bytes())
            .map_err(|why| why.to_string())
    });
    match said {
        Ok(()) => ExitCode::SUCCESS,
        Err(why) => {
            eprintln!("{why}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What a program that runs `script` answers.
    fn asked(script: &'static str) -> Result<Vec<String>, String> {
        AskedLanguages(Box::new(move || {
            let mut command = Command::new("sh");
            // The name of the subcommand becomes the script's `$0`.
            command.args(["-c", script]);
            Ok(command)
        }))
        .read()
    }

    #[test]
    fn fr30_a_start_hears_the_users_languages_from_a_program_run_as_them() {
        assert_eq!(
            asked("printf 'ko-KR-u-fw-sun-hc-h12\\nen-US-u-fw-sun-hc-h12-rg-krzzzz\\n'"),
            Ok(vec![
                "ko-KR-u-fw-sun-hc-h12".to_string(),
                "en-US-u-fw-sun-hc-h12-rg-krzzzz".to_string(),
            ])
        );
        assert_eq!(asked("test \"$0\" = user-languages-helper"), Ok(Vec::new()));
        let why = asked("echo 'no session' >&2; exit 1").unwrap_err();
        assert!(why.contains("no session"), "{why}");
    }

    #[test]
    fn fr30_an_answer_that_names_no_language_never_reaches_the_boot() {
        assert!(languages_of(b"ko-KR\"\nandroidboot.x = \"1\n").is_err());
        assert!(languages_of(b"ko-KR\n\nen-US\n").is_err());
        assert!(languages_of(&[0xff]).is_err());
    }
}
