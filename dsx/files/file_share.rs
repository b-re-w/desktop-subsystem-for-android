//! The user's host folders in their Android: which are shared, and where they are.
//!
//! The guest's kernel shows each shared folder as a file system of its own ([`crate::folder`]),
//! and the guest mounts it under Android's shared storage. What reaches the user's files does so
//! through the platform's [`ShareHost`], with the signed-in user's own rights, so what the host's
//! file system lets that user do is what the guest may do, and nothing more.
//!
//! The other way, the host's programs open Android's whole file tree by path: see
//! [`crate::guest_view`].

// Each host's `ShareHost`: how it finds the user's folders and acts as the user.
#[cfg(windows)]
#[path = "file_share.mingw.rs"]
pub mod host;
#[cfg(target_os = "linux")]
#[path = "file_share.linux.rs"]
pub mod host;
#[cfg(target_os = "macos")]
#[path = "file_share.macos.rs"]
pub mod host;

use std::path::PathBuf;

/// The folder in Android's shared storage the user's host folders go under, on every host:
/// `Host/Documents`, `Host/Pictures` and so on.
pub const LOCATION: &str = "Host";

/// The folders a user can share, by the names the guest shows them under, in the order a
/// client lists them.
pub const FOLDERS: [&str; 6] = [
    "Documents",
    "Downloads",
    "Pictures",
    "Music",
    "Videos",
    "Desktop",
];

/// Every folder, as the default setting has them.
pub fn all_folders() -> Vec<String> {
    FOLDERS.iter().map(|name| name.to_string()).collect()
}

/// The folder names in `names` that are known, spelt as [`FOLDERS`] spells them, each once,
/// in the order of [`FOLDERS`].
pub fn known_folders(names: &[String]) -> Vec<String> {
    FOLDERS
        .iter()
        .filter(|known| {
            names
                .iter()
                .any(|name| name.trim().eq_ignore_ascii_case(known))
        })
        .map(|known| known.to_string())
        .collect()
}

/// Checks a list of folders a client sent: each must be one of [`FOLDERS`], in any case. The
/// result has each once, in the order of [`FOLDERS`].
pub fn normalise_folders(names: &[String]) -> Result<Vec<String>, String> {
    for name in names {
        if !FOLDERS
            .iter()
            .any(|known| name.trim().eq_ignore_ascii_case(known))
        {
            return Err(format!(
                "{name:?} is not a folder that can be shared; use any of {}",
                FOLDERS.join(", ")
            ));
        }
    }
    Ok(known_folders(names))
}

/// What the platform gives: where each folder is, and the user's rights.
pub trait ShareHost: Send + Sync {
    /// The host folder shared under `name` (one of [`FOLDERS`]), if the user has one.
    fn folder(&self, name: &str) -> Option<PathBuf>;
    /// Runs `serve` with the signed-in user's own rights, so the host's file system decides
    /// what they may read and write. An error means it could not, and `serve` did not run.
    fn as_user(&self, serve: &mut dyn FnMut()) -> Result<(), String>;
}

/// A [`ShareHost`] over plain folders with the process's own rights, for tests and for hosts
/// whose service runs as the user.
pub struct PlainShareHost {
    pub folders: Vec<(String, PathBuf)>,
}

impl ShareHost for PlainShareHost {
    fn folder(&self, name: &str) -> Option<PathBuf> {
        self.folders
            .iter()
            .find(|(folder, _)| folder == name)
            .map(|(_, path)| path.clone())
    }

    fn as_user(&self, serve: &mut dyn FnMut()) -> Result<(), String> {
        serve();
        Ok(())
    }
}

/// Which folders are shared now, as the user's setting says.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Sharing {
    pub on: bool,
    pub folders: Vec<String>,
}

impl Sharing {
    /// Whether `name` is shared now.
    pub fn shares(&self, name: &str) -> bool {
        self.on && self.folders.iter().any(|folder| folder == name)
    }

    /// The folders shared now.
    pub fn names(&self) -> Vec<String> {
        match self.on {
            true => self.folders.clone(),
            false => Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fr29_folder_names_are_checked_and_put_in_order() {
        assert_eq!(
            normalise_folders(&["videos".into(), "Documents".into(), "VIDEOS".into()]).unwrap(),
            ["Documents", "Videos"]
        );
        assert!(normalise_folders(&["..".into()]).is_err());
        assert!(normalise_folders(&["C:\\Users".into()]).is_err());
        assert_eq!(normalise_folders(&[]).unwrap(), Vec::<String>::new());
        assert_eq!(all_folders().len(), FOLDERS.len());
    }

    #[test]
    fn fr29_only_named_folders_are_shared_and_none_while_off() {
        let sharing = Sharing {
            on: true,
            folders: vec!["Pictures".into()],
        };
        assert!(sharing.shares("Pictures"));
        assert!(!sharing.shares("Documents"));
        let off = Sharing {
            on: false,
            ..sharing
        };
        assert!(!off.shares("Pictures"));
    }
}
