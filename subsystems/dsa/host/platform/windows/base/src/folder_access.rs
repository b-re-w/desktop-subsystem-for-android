//! The access lists of the folders the service makes for a user: a backup folder that stays
//! theirs, and any folder whose access list it replaces, as SDDL.

use std::path::Path;

pub use dsx_base::folder_access::{
    access_list, make_folder_as, protect_folder_as, users_folder_sddl as backup_folder_sddl, wide,
    win32,
};

/// Makes sure the backup folder of the user with SID `sid` exists. The service writes the backup as
/// SYSTEM, and the user can open, copy and remove it. A folder made here gets
/// [`backup_folder_sddl`], so it is the user's whatever their profile folder passes down; a
/// folder that is there already (one the user made or set up) keeps its own. A link is
/// refused, so the service never changes the access list of another folder.
pub fn prepare_backup_folder(folder: &Path, sid: &str) -> Result<(), String> {
    if std::fs::symlink_metadata(folder).is_ok() {
        dsx_files::safe_fs::GuardedDir::open(folder)?;
        return Ok(());
    }
    // Held until its access list is set.
    let _held = dsx_files::safe_fs::make_folder(folder)?;
    protect_folder_as(folder, &backup_folder_sddl(sid))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn nfr5_a_backup_folder_is_made_for_its_user_and_a_link_is_refused() {
        let me = dsx_base::user::current_user_sid().unwrap();
        let dir = std::env::temp_dir().join(format!("dsa-backup-folder-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let other = dir.join("other");
        fs::create_dir_all(&other).unwrap();

        let folder = dir.join("profile").join("DSA Backup");
        prepare_backup_folder(&folder, &me).unwrap();
        assert_eq!(fs::read_dir(&folder).unwrap().count(), 0);
        fs::write(folder.join("backup"), b"kept").unwrap();
        prepare_backup_folder(&folder, &me).unwrap();
        assert_eq!(fs::read(folder.join("backup")).unwrap(), b"kept");

        let link = dir.join("link");
        let made = std::process::Command::new("cmd")
            .args(["/D", "/C", "mklink", "/J"])
            .arg(&link)
            .arg(&other)
            .output()
            .unwrap();
        assert!(made.status.success(), "{made:?}");
        assert!(prepare_backup_folder(&link, &me).is_err());
        assert!(prepare_backup_folder(&link.join("DSA Backup"), &me).is_err());
        assert_eq!(fs::read_dir(&other).unwrap().count(), 0);
        fs::remove_dir(&link).unwrap();
        fs::remove_dir_all(&dir).unwrap();
    }
}
