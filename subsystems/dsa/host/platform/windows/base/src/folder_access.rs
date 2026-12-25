//! The access lists of the folders the service makes for a user: a backup folder that stays
//! theirs, and any folder whose access list it replaces, as SDDL.

use std::io;
use std::path::Path;

use windows_sys::Win32::Foundation::{LocalFree, ERROR_SUCCESS, HLOCAL};
use windows_sys::Win32::Security::Authorization::{
    ConvertSecurityDescriptorToStringSecurityDescriptorW,
    ConvertStringSecurityDescriptorToSecurityDescriptorW, GetNamedSecurityInfoW,
    SetNamedSecurityInfoW, SDDL_REVISION_1, SE_FILE_OBJECT,
};
use windows_sys::Win32::Security::{
    GetSecurityDescriptorDacl, ACL, DACL_SECURITY_INFORMATION, PROTECTED_DACL_SECURITY_INFORMATION,
    PSECURITY_DESCRIPTOR,
};

/// `path` as the NUL-terminated UTF-16 text Windows takes.
pub fn wide(path: &Path) -> Vec<u16> {
    path.as_os_str()
        .to_string_lossy()
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect()
}

/// `Ok` for `ERROR_SUCCESS`, else the error `code` says, after `what`.
pub fn win32(code: u32, what: &str) -> Result<(), String> {
    if code == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(format!(
            "{what}: {}",
            io::Error::from_raw_os_error(code as i32)
        ))
    }
}

/// The access list of a user's backup folder: the user, SYSTEM and Administrators, inherited
/// by everything in it. The service writes the backup as SYSTEM, and the user still owns what
/// is there: they can open, copy and remove it.
pub fn backup_folder_sddl(sid: &str) -> String {
    format!("D:P(A;OICI;FA;;;{sid})(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)")
}

/// Makes sure the backup folder of the user with SID `sid` exists. A folder made here gets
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

/// Makes `folder` with the access list `sddl`, which everything made in it takes over. A folder
/// that is there already keeps its own: giving it another would give that to the files in it as
/// well, and a file with names in other folders has one access list for all of them. The folder
/// it goes in must be there and guarded by the caller.
pub fn make_folder_as(folder: &Path, sddl: &str) -> Result<(), String> {
    use windows_sys::Win32::Foundation::ERROR_ALREADY_EXISTS;
    use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
    use windows_sys::Win32::Storage::FileSystem::CreateDirectoryW;
    let sddl: Vec<u16> = sddl.encode_utf16().chain(std::iter::once(0)).collect();
    let mut descriptor: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
    // SAFETY: a NUL-terminated SDDL string; the descriptor is freed below.
    if unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl.as_ptr(),
            SDDL_REVISION_1,
            &mut descriptor,
            std::ptr::null_mut(),
        )
    } == 0
    {
        return Err(format!(
            "parsing the folder's access list: {}",
            io::Error::last_os_error()
        ));
    }
    let attributes = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: descriptor,
        bInheritHandle: 0,
    };
    let path = wide(folder);
    // SAFETY: a NUL-terminated path, and attributes that outlive the call.
    let made = unsafe { CreateDirectoryW(path.as_ptr(), &attributes) } != 0;
    let error = io::Error::last_os_error();
    // SAFETY: allocated by ConvertStringSecurityDescriptorToSecurityDescriptorW.
    unsafe { LocalFree(descriptor as HLOCAL) };
    match made || error.raw_os_error() == Some(ERROR_ALREADY_EXISTS as i32) {
        true => Ok(()),
        false => Err(format!("making {}: {error}", folder.display())),
    }
}

/// Replaces the folder's access list with `sddl`, protected from what it would inherit.
pub fn protect_folder_as(folder: &Path, sddl: &str) -> Result<(), String> {
    let sddl: Vec<u16> = sddl.encode_utf16().chain(std::iter::once(0)).collect();
    let mut descriptor: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
    // SAFETY: a NUL-terminated SDDL string; the descriptor is freed below.
    if unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl.as_ptr(),
            SDDL_REVISION_1,
            &mut descriptor,
            std::ptr::null_mut(),
        )
    } == 0
    {
        return Err(format!(
            "parsing the folder's access list: {}",
            io::Error::last_os_error()
        ));
    }
    let result = (|| {
        let mut present = 0;
        let mut defaulted = 0;
        let mut dacl: *mut ACL = std::ptr::null_mut();
        // SAFETY: a valid descriptor; the DACL points into it.
        if unsafe { GetSecurityDescriptorDacl(descriptor, &mut present, &mut dacl, &mut defaulted) }
            == 0
        {
            return Err(format!(
                "reading the folder's access list: {}",
                io::Error::last_os_error()
            ));
        }
        let path = wide(folder);
        // SAFETY: a NUL-terminated path and a DACL that outlives the call.
        let code = unsafe {
            SetNamedSecurityInfoW(
                path.as_ptr(),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                dacl,
                std::ptr::null(),
            )
        };
        win32(code, &format!("restricting access to {}", folder.display()))
    })();
    // SAFETY: allocated by ConvertStringSecurityDescriptorToSecurityDescriptorW.
    unsafe { LocalFree(descriptor as HLOCAL) };
    result
}

/// The access list of `path` as SDDL, for checks and diagnostics.
pub fn access_list(path: &Path) -> Result<String, String> {
    let wide_path = wide(path);
    let mut descriptor: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
    // SAFETY: a NUL-terminated path; the descriptor is freed below.
    let code = unsafe {
        GetNamedSecurityInfoW(
            wide_path.as_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut descriptor,
        )
    };
    win32(
        code,
        &format!("reading the access list of {}", path.display()),
    )?;
    let mut text: *mut u16 = std::ptr::null_mut();
    // SAFETY: a valid descriptor; the string is freed below.
    let ok = unsafe {
        ConvertSecurityDescriptorToStringSecurityDescriptorW(
            descriptor,
            SDDL_REVISION_1,
            DACL_SECURITY_INFORMATION,
            &mut text,
            std::ptr::null_mut(),
        )
    };
    let result = if ok == 0 {
        Err(format!(
            "formatting an access list: {}",
            io::Error::last_os_error()
        ))
    } else {
        // SAFETY: a NUL-terminated string from LocalAlloc, freed once.
        Ok(unsafe {
            let len = (0..).take_while(|&i| *text.add(i) != 0).count();
            let value = String::from_utf16_lossy(std::slice::from_raw_parts(text, len));
            LocalFree(text as HLOCAL);
            value
        })
    };
    // SAFETY: allocated by GetNamedSecurityInfoW.
    unsafe { LocalFree(descriptor as HLOCAL) };
    result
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
