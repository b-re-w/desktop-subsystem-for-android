//! A user's window settings for each app, as far as the window code takes them: what a task's
//! window does on a monitor of another scale. The settings themselves, their defaults and how
//! they are kept are the subsystem's.

/// Whether `name` names one of the guest's apps and may name the files the host keeps for it:
/// the guest's own rule for an app's name (`is_package`), and a first part no host keeps for a
/// device ([`dsx_files::safe_paths::is_device_name`]), so a name is refused alike on every host.
pub fn is_valid_package(is_package: fn(&str) -> bool, name: &str) -> bool {
    is_package(name)
        && !dsx_files::safe_paths::is_device_name(name.split('.').next().unwrap_or(name))
}

/// What a task's window does on a monitor of another scale, once the user's choice and the
/// app's own say are taken together.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScalingMode {
    /// The task takes each monitor's density.
    App,
    /// The task keeps its density and the window is scaled.
    System,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A guest whose app names are two or more parts of ASCII letters.
    fn letters(name: &str) -> bool {
        let parts: Vec<&str> = name.split('.').collect();
        parts.len() >= 2
            && parts
                .iter()
                .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_alphabetic()))
    }

    #[test]
    fn nfr5_an_app_name_takes_the_guests_rule_and_no_device_name() {
        assert!(is_valid_package(letters, "com.example"));
        assert!(!is_valid_package(letters, "com"));
        assert!(!is_valid_package(letters, "con.example"));
        assert!(is_valid_package(letters, "lpt.example"));
        assert!(!is_valid_package(|_| true, "COM1.x"));
        assert!(!is_valid_package(|_| true, "nul"));
        assert!(is_valid_package(|_| true, "com10.x"));
    }
}
