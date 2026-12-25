//! The user's folders, shared with their Android, as Windows finds them.
//!
//! Each shared folder is one of the user's known folders (Documents, Downloads, Pictures,
//! Music, Videos, Desktop), found with the user's own token, so a folder the user moved (to
//! OneDrive, say) is shared where it is now. The service runs as SYSTEM, which could read
//! anything; the file server therefore runs each connection impersonating the signed-in user,
//! so Windows checks every open against that user's rights, exactly as for a program the user
//! runs. When the user is not signed in to any session there is no token, and nothing is
//! served, unless one was kept from before ([`UserFolders::signed_in`]).

use std::io;
use std::path::{Path, PathBuf};

use crate::file_share::ShareHost;
use windows_sys::core::GUID;
use windows_sys::Win32::Foundation::HANDLE;
use windows_sys::Win32::Security::{ImpersonateLoggedOnUser, RevertToSelf};
use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
use windows_sys::Win32::System::Com::CoTaskMemFree;
use windows_sys::Win32::UI::Shell::{
    FOLDERID_Desktop, FOLDERID_Documents, FOLDERID_Downloads, FOLDERID_Music, FOLDERID_Pictures,
    FOLDERID_Videos, SHGetKnownFolderPath, KF_FLAG_DONT_VERIFY,
};

use dsx_base::user::{current_user_sid, OwnedHandle};
use dsx_base::user_folders::UserFolder;

/// The folder in Android's shared storage the user's folders go under.
pub const LOCATION: &str = crate::file_share::LOCATION;

/// The known folder each shared folder name stands for.
fn known_folder(name: &str) -> Option<GUID> {
    Some(match name {
        "Documents" => FOLDERID_Documents,
        "Downloads" => FOLDERID_Downloads,
        "Pictures" => FOLDERID_Pictures,
        "Music" => FOLDERID_Music,
        "Videos" => FOLDERID_Videos,
        "Desktop" => FOLDERID_Desktop,
        _ => return None,
    })
}

/// The same, for the user this process runs as.
fn own_folder(name: &str) -> Option<UserFolder> {
    Some(match name {
        "Documents" => UserFolder::Documents,
        "Downloads" => UserFolder::Downloads,
        "Pictures" => UserFolder::Pictures,
        "Music" => UserFolder::Music,
        "Videos" => UserFolder::Videos,
        "Desktop" => UserFolder::Desktop,
        _ => return None,
    })
}

/// The user with SID `sid`, whose folders are shared.
pub struct UserFolders {
    sid: String,
    /// The user's token, where it is kept.
    kept: Option<OwnedHandle>,
}

impl UserFolders {
    pub fn new(sid: &str) -> UserFolders {
        UserFolders {
            sid: sid.to_string(),
            kept: None,
        }
    }

    /// The same for a user who is signed in now, whose rights are kept as long as this is: for
    /// what started with them and goes on after the user signed out.
    pub fn signed_in(sid: &str) -> io::Result<UserFolders> {
        let mut folders = UserFolders::new(sid);
        folders.kept = folders.token()?;
        Ok(folders)
    }

    /// Does `work` with the user's token, or with `None` when this process is the user's own.
    fn with_token<T>(&self, work: impl FnOnce(Option<HANDLE>) -> T) -> io::Result<T> {
        if let Some(kept) = &self.kept {
            return Ok(work(Some(kept.0)));
        }
        let token = self.token()?;
        Ok(work(token.as_ref().map(|token| token.0)))
    }

    /// The user's token, or `None` when this process is the user's own (`dsa-hostd serve`
    /// run by hand), which needs none.
    fn token(&self) -> io::Result<Option<OwnedHandle>> {
        if self.is_this_process() {
            return Ok(None);
        }
        dsx_base::user::user_token(&self.sid).map(Some)
    }

    fn is_this_process(&self) -> bool {
        current_user_sid().is_ok_and(|me| me == self.sid)
    }
}

impl ShareHost for UserFolders {
    fn folder(&self, name: &str) -> Option<PathBuf> {
        let id = known_folder(name)?;
        if self.is_this_process() {
            // Windows would go by this process's environment, which whoever started it gave it.
            return dsx_base::user_folders::own_folder(own_folder(name)?).ok();
        }
        let mut path = std::ptr::null_mut();
        // Where the folder is, whether or not it is there now: looking for one on another
        // computer that is off would take long, and whoever opens it finds out.
        let result = self
            .with_token(|token| {
                let token = token.unwrap_or(std::ptr::null_mut());
                // SAFETY: a known folder ID, the user's token (or none for this process's
                // user), and an out pointer the shell fills and the caller frees.
                unsafe { SHGetKnownFolderPath(&id, KF_FLAG_DONT_VERIFY as u32, token, &mut path) }
            })
            .ok()?;
        if result < 0 || path.is_null() {
            if !path.is_null() {
                // SAFETY: the shell's allocation, freed once.
                unsafe { CoTaskMemFree(path.cast()) };
            }
            return None;
        }
        // SAFETY: a NUL-terminated string the shell allocated, read before it is freed.
        let text = unsafe {
            let mut len = 0;
            while *path.add(len) != 0 {
                len += 1;
            }
            String::from_utf16_lossy(std::slice::from_raw_parts(path, len))
        };
        // SAFETY: the shell's allocation, freed once.
        unsafe { CoTaskMemFree(path.cast()) };
        Some(PathBuf::from(text))
    }

    fn as_user(&self, serve: &mut dyn FnMut()) -> Result<(), String> {
        self.with_token(|token| {
            let Some(token) = token else {
                serve();
                return Ok(());
            };
            // SAFETY: the user's token; this thread acts as the user until it reverts below.
            if unsafe { ImpersonateLoggedOnUser(token) } == 0 {
                return Err(format!(
                    "cannot act as the user: {}",
                    io::Error::last_os_error()
                ));
            }
            // Reverting must happen even if serving panics, or the thread would stay the user's.
            struct Revert;
            impl Drop for Revert {
                fn drop(&mut self) {
                    // SAFETY: ends this thread's impersonation.
                    unsafe { RevertToSelf() };
                }
            }
            let _revert = Revert;
            serve();
            Ok(())
        })
        .map_err(|e| format!("the user is not signed in, so their folders are not served ({e})"))?
    }

    fn space(&self, path: &Path) -> Option<(u64, u64)> {
        let wide: Vec<u16> = path
            .as_os_str()
            .to_string_lossy()
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        let (mut available, mut total, mut free) = (0u64, 0u64, 0u64);
        // SAFETY: a NUL-terminated path and three out values.
        let ok =
            unsafe { GetDiskFreeSpaceExW(wide.as_ptr(), &mut available, &mut total, &mut free) };
        (ok != 0).then_some((total, available))
    }

    fn location(&self) -> String {
        LOCATION.into()
    }
}
