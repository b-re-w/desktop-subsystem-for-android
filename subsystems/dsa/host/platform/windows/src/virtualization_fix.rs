//! `dsa virtualization fix` on Windows: turns on what keeps the hypervisor off
//! ([`dsx_setup::virtualization_fix`]). Every line it says goes to `virtualization-fix.log` in the
//! machine's DSA logs folder too, since a run through the administrator prompt has no window, and
//! setup's has no console.

use dsa_host_core::host_virtualization::VirtualizationCause;
use dsa_host_core::virtualization_fix::FixOutcome;

/// The name of the log file in the machine's DSA logs folder.
pub const LOG_FILE: &str = "virtualization-fix.log";

/// The log file in the machine's DSA folder `root`.
pub fn log_file(root: &crate::paths::MachineRoot) -> std::path::PathBuf {
    root.logs().join(LOG_FILE)
}

/// Runs the helper for the causes `asked` (each one software can change). Returns the outcome, whose
/// exit code the settings app reads, and the lines it said, which also go to [`LOG_FILE`].
pub fn run(asked: &[VirtualizationCause], from_setup: bool) -> (FixOutcome, Vec<String>) {
    let by = if from_setup {
        "setup"
    } else {
        "DSA Settings or dsa"
    };
    let (outcome, lines) = dsx_setup::virtualization_fix::run(asked, by);
    write_log(&lines);
    for line in &lines {
        eprintln!("{line}");
    }
    (outcome, lines)
}

/// Appends `lines` to [`LOG_FILE`], with the time. A log that cannot be written loses them; the
/// change has been made or not either way.
fn write_log(lines: &[String]) {
    use std::io::Write;
    let path = log_file(&crate::paths::MachineRoot::installed());
    if let Some(folder) = path.parent() {
        let _ = std::fs::create_dir_all(folder);
    }
    let seconds = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|since| since.as_secs())
        .unwrap_or(0);
    match std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
    {
        Ok(mut file) => {
            for line in lines {
                let _ = writeln!(file, "[{seconds}] {line}");
            }
        }
        Err(why) => eprintln!("virtualization fix: {} not written: {why}", path.display()),
    }
}
