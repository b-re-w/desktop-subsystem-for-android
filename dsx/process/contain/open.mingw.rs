//! What the host already lets a container do in a folder, asked of the host itself: it weighs
//! the folder's list for the token that programs inside run with, as it does when they open a file.

use dsx_base::user::OwnedHandle;
use std::ffi::c_void;
use std::io::{Error, Result};
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use windows_sys::Win32::Foundation::{LocalFree, ERROR_SUCCESS, HANDLE};
use windows_sys::Win32::Security::Authorization::{GetNamedSecurityInfoW, SE_FILE_OBJECT};
use windows_sys::Win32::Security::{
    AccessCheck, DuplicateTokenEx, EqualSid, GetAce, SecurityIdentification, TokenImpersonation,
    ACCESS_ALLOWED_ACE, ACE_HEADER, ACL, DACL_SECURITY_INFORMATION, GENERIC_MAPPING,
    GROUP_SECURITY_INFORMATION, INHERITED_ACE, LABEL_SECURITY_INFORMATION,
    OWNER_SECURITY_INFORMATION, PRIVILEGE_SET, PSECURITY_DESCRIPTOR, PSID, SECURITY_CAPABILITIES,
    TOKEN_ALL_ACCESS, TOKEN_QUERY,
};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_ALL_ACCESS, FILE_GENERIC_EXECUTE, FILE_GENERIC_READ, FILE_GENERIC_WRITE,
};
use windows_sys::Win32::System::SystemServices::{ACCESS_ALLOWED_ACE_TYPE, ACCESS_DENIED_ACE_TYPE};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

// Declared by Windows' own headers, and not by the crate its other calls come from.
#[link(name = "kernelbase", kind = "raw-dylib")]
extern "system" {
    fn CreateAppContainerToken(
        token: HANDLE,
        capabilities: *const SECURITY_CAPABILITIES,
        made: *mut HANDLE,
    ) -> i32;
}

/// The token of a program that `user`'s token starts in the container `inside`. A null `user` is
/// this process's.
pub(super) fn made(user: HANDLE, inside: &SECURITY_CAPABILITIES) -> Result<OwnedHandle> {
    let own;
    let user = if user.is_null() {
        let mut opened = null_mut();
        // SAFETY: this process's own token, written to a place of this function's.
        if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_ALL_ACCESS, &mut opened) } == 0 {
            return Err(Error::last_os_error());
        }
        own = OwnedHandle(opened);
        own.0
    } else {
        user
    };
    let mut started = null_mut();
    // SAFETY: an open token, and `inside` with what it points to outlives the call.
    if unsafe { CreateAppContainerToken(user, inside, &mut started) } == 0 {
        return Err(Error::last_os_error());
    }
    Ok(OwnedHandle(started))
}

/// `started` for questions only.
pub(super) fn to_ask(started: &OwnedHandle) -> Result<OwnedHandle> {
    let mut asked = null_mut();
    // SAFETY: an open token, and an out pointer that outlives the call.
    let copied = unsafe {
        DuplicateTokenEx(
            started.0,
            TOKEN_QUERY,
            null(),
            SecurityIdentification,
            TokenImpersonation,
            &mut asked,
        )
    };
    if copied == 0 {
        return Err(Error::last_os_error());
    }
    Ok(OwnedHandle(asked))
}

/// Whether `token` reads and runs all that is in `folder` and below it: the first place that is
/// closed to it, if there is one. What a link leads to is not in the folder.
pub(super) fn reads(token: &OwnedHandle, folder: &Path) -> Result<Option<PathBuf>> {
    if !may_read(token, folder)? {
        return Ok(Some(folder.to_path_buf()));
    }
    for entry in std::fs::read_dir(folder)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        let refused = if kind.is_dir() {
            reads(token, &entry.path())?
        } else if kind.is_file() && !may_read(token, &entry.path())? {
            Some(entry.path())
        } else {
            None
        };
        if refused.is_some() {
            return Ok(refused);
        }
    }
    Ok(None)
}

/// Whether the access list of `folder` has an entry for `container`, or one of its own, which it
/// has not from the folder it is in.
pub(super) fn names(folder: &Path, container: PSID, its_own: bool) -> Result<bool> {
    let kept = Kept::of(folder, DACL_SECURITY_INFORMATION)?;
    if kept.list.is_null() {
        return Ok(false);
    }
    // SAFETY: a whole list, which `kept` holds.
    let entries = unsafe { (*kept.list).AceCount };
    for number in 0..entries {
        let mut entry: *mut c_void = null_mut();
        // SAFETY: an entry the list has. Entries that allow and those that refuse are laid out
        // the same, and end with the identifier they are for.
        let same = unsafe {
            if GetAce(kept.list, u32::from(number), &mut entry) == 0 {
                return Err(Error::last_os_error());
            }
            let header = *entry.cast::<ACE_HEADER>();
            let kind = u32::from(header.AceType);
            let counts = !its_own || u32::from(header.AceFlags) & INHERITED_ACE == 0;
            counts && (kind == ACCESS_ALLOWED_ACE_TYPE || kind == ACCESS_DENIED_ACE_TYPE) && {
                let who = &raw mut (*entry.cast::<ACCESS_ALLOWED_ACE>()).SidStart;
                EqualSid(who.cast(), container) != 0
            }
        };
        if same {
            return Ok(true);
        }
    }
    Ok(false)
}

fn may_read(token: &OwnedHandle, path: &Path) -> Result<bool> {
    may(token, path, FILE_GENERIC_READ | FILE_GENERIC_EXECUTE)
}

/// What a question needs to know of who may use something.
pub(super) const ASKED: u32 = OWNER_SECURITY_INFORMATION
    | GROUP_SECURITY_INFORMATION
    | DACL_SECURITY_INFORMATION
    | LABEL_SECURITY_INFORMATION;

/// Whether `token` has every one of `rights` to the file or folder at `path`.
pub(super) fn may(token: &OwnedHandle, path: &Path, rights: u32) -> Result<bool> {
    let kept = Kept::of(path, ASKED)?;
    let files = GENERIC_MAPPING {
        GenericRead: FILE_GENERIC_READ,
        GenericWrite: FILE_GENERIC_WRITE,
        GenericExecute: FILE_GENERIC_EXECUTE,
        GenericAll: FILE_ALL_ACCESS,
    };
    // SAFETY: a whole descriptor, which `kept` holds.
    unsafe { allows(token, kept.descriptor, rights, &files) }
}

/// Whether `descriptor` gives `token` every one of `rights`.
///
/// # Safety
///
/// `descriptor` is a whole one, with what [`ASKED`] names.
pub(super) unsafe fn allows(
    token: &OwnedHandle,
    descriptor: PSECURITY_DESCRIPTOR,
    rights: u32,
    generic: &GENERIC_MAPPING,
) -> Result<bool> {
    // SAFETY: plain data, which the call fills.
    let mut privileges: PRIVILEGE_SET = unsafe { std::mem::zeroed() };
    let mut room = size_of::<PRIVILEGE_SET>() as u32;
    let (mut granted, mut allowed) = (0, 0);
    // SAFETY: a whole descriptor with its owner and group, a token to ask with, and places of
    // this function's for the answer.
    let answered = unsafe {
        AccessCheck(
            descriptor,
            token.0,
            rights,
            generic,
            &mut privileges,
            &mut room,
            &mut granted,
            &mut allowed,
        )
    };
    if answered == 0 {
        return Err(Error::last_os_error());
    }
    Ok(allowed != 0)
}

/// What the host keeps on who may use a file, freed when this is dropped.
struct Kept {
    descriptor: PSECURITY_DESCRIPTOR,
    list: *mut ACL,
}

impl Kept {
    fn of(path: &Path, what: u32) -> Result<Self> {
        let path = super::wide(path.as_os_str());
        let mut kept = Self {
            descriptor: null_mut(),
            list: null_mut(),
        };
        // SAFETY: the path ends with a zero, and the places are this function's.
        let read = unsafe {
            GetNamedSecurityInfoW(
                path.as_ptr(),
                SE_FILE_OBJECT,
                what,
                null_mut(),
                null_mut(),
                &mut kept.list,
                null_mut(),
                &mut kept.descriptor,
            )
        };
        if read != ERROR_SUCCESS {
            return Err(Error::from_raw_os_error(read as i32));
        }
        Ok(kept)
    }
}

impl Drop for Kept {
    fn drop(&mut self) {
        // SAFETY: the call above allocated it, or it is null, which is nothing to free.
        unsafe { LocalFree(self.descriptor.cast()) };
    }
}
