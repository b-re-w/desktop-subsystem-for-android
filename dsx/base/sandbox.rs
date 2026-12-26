//! When a subsystem is a sandbox, and how its apps are named then.
//!
//! A guest of the same system as the host is a sandbox: the host may have the same app
//! installed, so an app of the sandbox says in its name which of the two it is. The name is the
//! same everywhere the host shows it (its menu, its taskbar, window titles, its list of
//! processes, its volume mixer), so everything that shows one takes it from [`app_name`].

/// The systems a guest or a host is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum System {
    Android,
    Linux,
    MacOs,
    Windows,
}

impl System {
    /// The host this program runs on. `None` for one no subsystem runs on.
    pub fn host() -> Option<System> {
        System::named(std::env::consts::OS)
    }

    /// The system of this name, as Rust names it.
    fn named(name: &str) -> Option<System> {
        Some(match name {
            "android" => System::Android,
            "linux" => System::Linux,
            "macos" => System::MacOs,
            "windows" => System::Windows,
            _ => return None,
        })
    }

    /// Whether a guest of this system is a sandbox on `host`.
    pub fn is_sandbox_on(self, host: Option<System>) -> bool {
        host == Some(self)
    }
}

/// What follows the name of a sandbox's app.
const SUFFIX: &str = " (Sandbox)";

/// The name the host shows for the app `name` of a subsystem that is a sandbox or is not. A name
/// that says so already stays as it is, so a name may pass here more than once.
pub fn app_name(name: &str, sandbox: bool) -> String {
    if sandbox && !name.ends_with(SUFFIX) {
        format!("{name}{SUFFIX}")
    } else {
        name.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn x_fr12_a_guest_of_the_hosts_own_system_is_a_sandbox() {
        assert!(System::Linux.is_sandbox_on(Some(System::Linux)));
        for host in [Some(System::Windows), Some(System::MacOs), None] {
            assert!(!System::Linux.is_sandbox_on(host));
        }
        assert_eq!(System::named("linux"), Some(System::Linux));
        assert_eq!(System::named("freebsd"), None);
    }

    #[test]
    fn x_fr12_a_sandboxs_app_says_so_in_its_name_once() {
        assert_eq!(app_name("Files", true), "Files (Sandbox)");
        assert_eq!(app_name(&app_name("Files", true), true), "Files (Sandbox)");
        assert_eq!(app_name("Files", false), "Files");
    }
}
