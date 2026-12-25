//! Finding the programs the service starts: DSA's own, and the system's such as `curl`.

use std::path::{Path, PathBuf};

/// Where DSA's Linux packages put its programs.
pub const PACKAGE_PROGRAMS: &str = "/usr/lib/dsa/bin";

/// Finds `program` beside this program, in DSA's package folder, on the `PATH`, or in the
/// system's program folders.
pub fn find_program(program: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    let beside = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf));
    program_folders(beside, std::env::split_paths(&path).collect())
        .into_iter()
        .map(|dir| dir.join(program))
        .find(|candidate| is_executable(candidate))
}

/// The folders `find_program` looks in, in order. DSA's package folder comes before the `PATH`
/// and the system's folders: the passt of a distribution's own packages has no vhost-user on
/// older releases, and a service that does not run from the package folder would otherwise
/// start that passt instead of DSA's own.
pub fn program_folders(beside: Option<PathBuf>, path: Vec<PathBuf>) -> Vec<PathBuf> {
    beside
        .into_iter()
        .chain(std::iter::once(PathBuf::from(PACKAGE_PROGRAMS)))
        .chain(path)
        .chain(
            [
                "/usr/bin",
                "/usr/sbin",
                "/usr/local/bin",
                "/usr/libexec",
                "/bin",
                "/sbin",
            ]
            .into_iter()
            .map(PathBuf::from),
        )
        .collect()
}

fn is_executable(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    }
    #[cfg(not(unix))]
    {
        path.is_file()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fr28_dsas_own_passt_comes_before_a_distributions() {
        let folders = program_folders(
            Some(PathBuf::from("/work/target/debug")),
            vec![PathBuf::from("/usr/local/bin"), PathBuf::from("/usr/bin")],
        );
        assert_eq!(folders[0], PathBuf::from("/work/target/debug"));
        assert_eq!(folders[1], PathBuf::from(PACKAGE_PROGRAMS));
        let package = folders
            .iter()
            .position(|d| d == Path::new(PACKAGE_PROGRAMS));
        let system = folders.iter().position(|d| d == Path::new("/usr/bin"));
        assert!(package < system, "{folders:?}");
        assert_eq!(
            program_folders(None, Vec::new())[0],
            PathBuf::from(PACKAGE_PROGRAMS)
        );
    }
}
