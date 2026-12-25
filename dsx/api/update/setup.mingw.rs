//! Windows: the exit codes of Windows Installer and of the setup programs built on it.

use super::SetupOutcome;

/// Windows Installer's "the installation worked; restart to finish it" (setup ends with it
/// when a file was in use and is replaced at the next start).
pub const ERROR_SUCCESS_REBOOT_REQUIRED: u32 = 3010;
/// "The installation worked, and setup has started the restart" (not with `/norestart`, but
/// it means installed all the same).
pub const ERROR_SUCCESS_REBOOT_INITIATED: u32 = 1641;
/// "The installation worked; restart to use it", the bundle's own form of 3010.
pub const ERROR_SUCCESS_RESTART_REQUIRED: u32 = 3011;

/// What setup's exit code says. Windows Installer and its setup programs end with 0, or with
/// one of the codes that say the installation worked and a restart would tidy up after it;
/// every other code is a failure.
pub fn setup_outcome(code: u32) -> SetupOutcome {
    match code {
        0 => SetupOutcome::Installed,
        ERROR_SUCCESS_REBOOT_REQUIRED
        | ERROR_SUCCESS_REBOOT_INITIATED
        | ERROR_SUCCESS_RESTART_REQUIRED => SetupOutcome::InstalledRestartPending,
        _ => SetupOutcome::Failed,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fr15_setup_that_installed_and_asks_for_a_restart_counts_as_installed() {
        assert_eq!(setup_outcome(0), SetupOutcome::Installed);
        // ERROR_SUCCESS_REBOOT_REQUIRED (0xbc2), as setup ended when a file was in use.
        assert_eq!(setup_outcome(0xbc2), SetupOutcome::InstalledRestartPending);
        assert_eq!(setup_outcome(1641), SetupOutcome::InstalledRestartPending);
        assert_eq!(setup_outcome(3011), SetupOutcome::InstalledRestartPending);
        for failed in [1, 1602, 1603, 1618, 0x8007_0005] {
            assert_eq!(setup_outcome(failed), SetupOutcome::Failed, "{failed}");
        }
    }
}
