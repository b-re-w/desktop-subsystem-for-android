//! The rules of the firewall for the programs Android's processes run as: DSA's names, words and
//! programs for [`dsx_setup::firewall`], which decides who may connect.
//!
//! The installer makes the rules of `dsa-process.exe` ([`make`], `dsa-hostd set-firewall-rules`),
//! and a value in DSA's registry key says so. They are for Android's own processes, and for an
//! app without a program. Each app's processes run from a program of the app's own
//! ([`crate::app_programs`]), which gets the same rules under the app's name as it is made
//! ([`OfApps`]), and loses them with the app.
//!
//! No other program of DSA's listens on an address that other computers reach, so none gets a
//! rule.

use std::path::{Path, PathBuf};

use dsa_exe_resources::shell::FIREWALL_RULE_DESCRIPTION;
use dsx_setup::firewall::{self, Made, Mark, Network, Rules};

use crate::host_config::GUEST_PROGRAM;
use crate::paths::{read_dsa_value, remove_dsa_value, write_dsa_value};

/// The value of DSA's registry key that says the rules were made.
pub const MADE: &str = "FirewallRules";

struct InRegistry;

impl Mark for InRegistry {
    fn is_set(&self) -> bool {
        read_dsa_value(MADE).is_some()
    }

    fn set(&self) -> Result<(), String> {
        write_dsa_value(MADE, "1")
    }

    fn clear(&self) -> Result<(), String> {
        remove_dsa_value(MADE)
    }
}

/// The name of the rule for `network` of the program that is no app's own.
pub fn shared_rule_name(network: Network) -> String {
    format!("Desktop Subsystem for Android apps ({})", network.words())
}

/// Makes the rules for the program in `program_folder`, once.
pub fn make(program_folder: &Path) -> Result<Made, String> {
    let wanted = Rules {
        program: &program_folder.join(GUEST_PROGRAM),
        name: &shared_rule_name,
        description: &described_in(program_folder),
    };
    firewall::make_once(&wanted, &InRegistry)
}

/// Removes every rule of the program in `program_folder`.
pub fn remove(program_folder: &Path) -> Result<(), String> {
    firewall::remove_and_forget(&program_folder.join(GUEST_PROGRAM), &InRegistry)
}

/// Takes back what [`make`] did in an installation that fails.
pub fn undo(program_folder: &Path) -> Result<(), String> {
    firewall::undo(&program_folder.join(GUEST_PROGRAM), &InRegistry)
}

/// What the rules say of themselves, which Windows shows each user in their own language.
fn described_in(program_folder: &Path) -> String {
    format!(
        "@{},-{FIREWALL_RULE_DESCRIPTION}",
        program_folder.join("dsa-app-window.exe").display()
    )
}

/// The name of an app's rule for `network`. It never starts with the app's own words: Windows reads
/// a name that starts with `@` as the place of a text in some file.
pub fn rule_name(app: &str, network: Network) -> String {
    // Windows keeps a rule as text with `|` between its parts.
    format!("DSA: {} ({})", app.replace('|', " "), network.words())
}

/// The name of the rule `name` once its app is called `app`, or none for a rule that the user made
/// or named.
pub fn renamed(name: &str, app: &str) -> Option<String> {
    let network = Network::ALL.into_iter().find(|network| {
        name.starts_with("DSA: ") && name.ends_with(&format!("({})", network.words()))
    })?;
    Some(rule_name(app, network))
}

/// The rules of the apps' own programs.
pub struct OfApps {
    /// Where DSA's programs are.
    pub program_folder: PathBuf,
}

impl crate::app_programs::Rules for OfApps {
    /// Rules that were there before, as when an app is installed again after its folder was lost,
    /// stay as they are.
    fn make(&self, program: &Path, app: &str) -> Result<(), String> {
        firewall::make(&Rules {
            program,
            name: &|network| rule_name(app, network),
            description: &described_in(&self.program_folder),
        })
        .map(|_| ())
    }

    fn follow(&self, from: &Path, to: &Path, app: &str) -> Result<(), String> {
        firewall::follow(from, to, |name| renamed(name, app))
    }

    fn remove(&self, programs: &[PathBuf]) -> Result<(), String> {
        let programs: Vec<&Path> = programs.iter().map(PathBuf::as_path).collect();
        firewall::remove(&programs)
    }
}
