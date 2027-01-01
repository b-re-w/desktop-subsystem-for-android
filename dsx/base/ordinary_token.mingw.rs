//! The rights a user has without being asked: never an administrator's.
//!
//! A user who is an administrator has two tokens under User Account Control: an ordinary one, and
//! an elevated one for what was opened as an administrator. A program that was started with the
//! elevated one and starts others that have no need of it, or that act for a guest, must not hand
//! it on: nobody was asked for that. They get a copy of the token without what makes it elevated.
//! A user without two tokens has one, and that is the ordinary one.

use std::io;
use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::{LocalFree, HANDLE};
use windows_sys::Win32::Security::Authorization::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, ConvertStringSidToSidW, SDDL_REVISION_1,
};
use windows_sys::Win32::Security::{
    CheckTokenMembership, CreateRestrictedToken, CreateWellKnownSid, DuplicateToken,
    GetSecurityDescriptorDacl, GetTokenInformation, SecurityIdentification, SetTokenInformation,
    TokenDefaultDacl, TokenElevationType, TokenElevationTypeFull, TokenIntegrityLevel, TokenOwner,
    WinBuiltinAdministratorsSid, WinMediumLabelSid, LUA_TOKEN, PSECURITY_DESCRIPTOR, PSID,
    SID_AND_ATTRIBUTES, TOKEN_ADJUST_DEFAULT, TOKEN_ASSIGN_PRIMARY, TOKEN_DEFAULT_DACL,
    TOKEN_DUPLICATE, TOKEN_ELEVATION_TYPE, TOKEN_INFORMATION_CLASS, TOKEN_MANDATORY_LABEL,
    TOKEN_OWNER, TOKEN_QUERY, WELL_KNOWN_SID_TYPE,
};
use windows_sys::Win32::System::SystemServices::SE_GROUP_INTEGRITY;
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

use super::{token_user_sid, OwnedHandle};

/// Room for any security identifier (`SECURITY_MAX_SID_SIZE` is 68 bytes).
type Sid = [u64; 9];

/// The token to start a program with so that it has no more than the user's ordinary rights, or
/// `None` when this process's own is an ordinary one. It fails rather than give one that is
/// elevated.
pub fn ordinary_token() -> io::Result<Option<OwnedHandle>> {
    let own = own_token()?;
    let mut kind: TOKEN_ELEVATION_TYPE = 0;
    let mut length = 0;
    // SAFETY: an open token, and a value of the size this information has.
    done(unsafe {
        GetTokenInformation(
            own.0,
            TokenElevationType,
            (&raw mut kind).cast(),
            size_of::<TOKEN_ELEVATION_TYPE>() as u32,
            &mut length,
        )
    })?;
    if kind == TokenElevationTypeFull {
        lowered(&own).map(Some)
    } else {
        Ok(None)
    }
}

/// This process's own token, to start a program with.
pub fn own_token() -> io::Result<OwnedHandle> {
    let access = TOKEN_QUERY | TOKEN_DUPLICATE | TOKEN_ASSIGN_PRIMARY | TOKEN_ADJUST_DEFAULT;
    let mut token: HANDLE = null_mut();
    // SAFETY: this process's own token, and a handle to fill.
    done(unsafe { OpenProcessToken(GetCurrentProcess(), access, &mut token) })?;
    Ok(OwnedHandle(token))
}

/// A copy of `token` in which Administrators can only refuse, without an administrator's
/// privileges, and which Windows keeps from the windows and processes of what is elevated.
fn lowered(token: &OwnedHandle) -> io::Result<OwnedHandle> {
    let mut administrators = well_known(WinBuiltinAdministratorsSid)?;
    let refusing = [SID_AND_ATTRIBUTES {
        Sid: administrators.as_mut_ptr().cast(),
        Attributes: 0,
    }];
    let mut made: HANDLE = null_mut();
    // SAFETY: an open token, one group, and a handle to fill.
    done(unsafe {
        CreateRestrictedToken(
            token.0,
            LUA_TOKEN,
            1,
            refusing.as_ptr(),
            0,
            null(),
            0,
            null(),
            &mut made,
        )
    })?;
    let lowered = OwnedHandle(made);
    let mut medium = well_known(WinMediumLabelSid)?;
    let label = TOKEN_MANDATORY_LABEL {
        Label: SID_AND_ATTRIBUTES {
            Sid: medium.as_mut_ptr().cast(),
            Attributes: SE_GROUP_INTEGRITY as u32,
        },
    };
    set(&lowered, TokenIntegrityLevel, &label)?;
    makes_things_of_the_users(&lowered)?;
    if is_administrator(&lowered)? {
        return Err(io::Error::other(
            "Windows made no token without an administrator's rights; start it from a program \
             that was not opened as an administrator",
        ));
    }
    Ok(lowered)
}

/// Has what a program with this token makes belong to the user, and not to the Administrators.
fn makes_things_of_the_users(token: &OwnedHandle) -> io::Result<()> {
    let user = token_user_sid(token)?;
    let wide = |text: &str| -> Vec<u16> { text.encode_utf16().chain([0]).collect() };
    let mut sid: PSID = null_mut();
    // SAFETY: a string that ends with a zero, and a pointer to fill, which is freed below.
    done(unsafe { ConvertStringSidToSidW(wide(&user).as_ptr(), &mut sid) })?;
    let owned = set(token, TokenOwner, &TOKEN_OWNER { Owner: sid });
    // SAFETY: made above, and nothing uses it any more.
    unsafe { LocalFree(sid) };
    owned?;

    // The user and the system may do everything, and nobody else anything.
    let rights = wide(&format!("D:(A;;GA;;;{user})(A;;GA;;;SY)"));
    let mut descriptor: PSECURITY_DESCRIPTOR = null_mut();
    // SAFETY: a string that ends with a zero, and a pointer to fill, which is freed below.
    done(unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            rights.as_ptr(),
            SDDL_REVISION_1,
            &mut descriptor,
            null_mut(),
        )
    })?;
    let (mut there, mut by_default, mut list) = (0, 0, null_mut());
    // SAFETY: the descriptor made above, which the list is in, and values to fill.
    let found = done(unsafe {
        GetSecurityDescriptorDacl(descriptor, &mut there, &mut list, &mut by_default)
    });
    let given = found.and_then(|()| {
        let list = TOKEN_DEFAULT_DACL { DefaultDacl: list };
        set(token, TokenDefaultDacl, &list)
    });
    // SAFETY: made above, and nothing uses it any more.
    unsafe { LocalFree(descriptor) };
    given
}

fn set<T>(token: &OwnedHandle, what: TOKEN_INFORMATION_CLASS, value: &T) -> io::Result<()> {
    // SAFETY: an open token and a value of this kind, whose pointers live through the call.
    done(unsafe {
        SetTokenInformation(
            token.0,
            what,
            std::ptr::from_ref(value).cast(),
            size_of::<T>() as u32,
        )
    })
}

fn well_known(kind: WELL_KNOWN_SID_TYPE) -> io::Result<Sid> {
    let mut sid = Sid::default();
    let mut length = size_of::<Sid>() as u32;
    // SAFETY: room of this length.
    done(unsafe { CreateWellKnownSid(kind, null_mut(), sid.as_mut_ptr().cast(), &mut length) })?;
    Ok(sid)
}

/// Whether a program with this token has the rights of an administrator.
fn is_administrator(token: &OwnedHandle) -> io::Result<bool> {
    let mut asks: HANDLE = null_mut();
    // SAFETY: an open token and a handle to fill.
    done(unsafe { DuplicateToken(token.0, SecurityIdentification, &mut asks) })?;
    let asks = OwnedHandle(asks);
    let mut administrators = well_known(WinBuiltinAdministratorsSid)?;
    let mut is = 0;
    // SAFETY: an open token, a valid identifier and a value to fill.
    done(unsafe { CheckTokenMembership(asks.0, administrators.as_mut_ptr().cast(), &mut is) })?;
    Ok(is != 0)
}

fn done(result: i32) -> io::Result<()> {
    if result == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::background_process::{command_line, pipe, start, Console, Start};
    use crate::user::current_user_sid;
    use std::io::Read;
    use std::os::windows::io::AsHandle;
    use windows_sys::Win32::Security::{GetSidSubAuthority, GetSidSubAuthorityCount};

    /// What Windows gives a program that nobody opened as an administrator. High is 0x3000.
    const MEDIUM: u32 = 0x2000;

    fn integrity(token: &OwnedHandle) -> u32 {
        let mut label = [0u64; 32];
        let mut length = 0;
        // SAFETY: an open token and room for its label, which the identifier read below is in.
        unsafe {
            done(GetTokenInformation(
                token.0,
                TokenIntegrityLevel,
                label.as_mut_ptr().cast(),
                size_of_val(&label) as u32,
                &mut length,
            ))
            .unwrap();
            let sid = (*label.as_ptr().cast::<TOKEN_MANDATORY_LABEL>()).Label.Sid;
            let last = u32::from(*GetSidSubAuthorityCount(sid)) - 1;
            *GetSidSubAuthority(sid, last)
        }
    }

    // The computers that test this run it as an administrator, where there is most to lose.
    #[test]
    fn l_fr18_a_lowered_token_has_no_administrators_rights() {
        let lowered = lowered(&own_token().unwrap()).unwrap();
        assert!(!is_administrator(&lowered).unwrap());
        assert!(integrity(&lowered) <= MEDIUM, "{:#x}", integrity(&lowered));
        assert_eq!(
            token_user_sid(&lowered).unwrap(),
            current_user_sid().unwrap()
        );
    }

    #[test]
    fn l_fr18_an_ordinary_token_is_never_an_elevated_one() {
        if let Some(token) = ordinary_token().unwrap() {
            assert!(!is_administrator(&token).unwrap());
            assert!(integrity(&token) <= MEDIUM);
        }
    }

    #[test]
    #[ignore = "run by the test below, with another token"]
    fn says_whether_it_is_an_administrator() {
        println!(
            "administrator: {}",
            is_administrator(&own_token().unwrap()).unwrap()
        );
    }

    #[test]
    fn l_fr18_a_program_started_with_a_lowered_token_is_no_administrator() {
        let token = lowered(&own_token().unwrap()).unwrap();
        let program = std::env::current_exe().unwrap();
        let words = [
            "--ignored",
            "--nocapture",
            "says_whether_it_is_an_administrator",
        ];
        let line = command_line(&program.to_string_lossy(), &words.map(str::to_owned));
        let (mut said, says) = pipe().unwrap();
        let child = start(&Start {
            program: &program,
            line: &line,
            folder: None,
            env: &[],
            streams: [None, Some(says.as_handle()), Some(says.as_handle())],
            console: Console::None,
            token: Some(&token),
            under: None,
        })
        .unwrap();
        drop(says);
        let mut text = String::new();
        said.read_to_string(&mut text).unwrap();
        assert_eq!(child.wait_for(None).unwrap(), Some(0), "{text}");
        assert!(text.contains("administrator: false"), "{text}");
    }
}
