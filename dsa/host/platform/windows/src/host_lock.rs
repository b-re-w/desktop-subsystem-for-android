//! Whether a Windows account has a sign-in lock, for [`dsa_host_core::host_lock`].
//!
//! A domain account, a Microsoft Entra ID account and a local account linked to a Microsoft
//! account always sign in with a check of the person (a password, a PIN, Windows Hello). A
//! plain local account may have a blank password, and then Windows signs it in without any:
//! that account has no lock. No logon is tried to find this out, because a failed logon
//! counts toward the account's lockout. The answer is read from the account database
//! instead: the service runs as LocalSystem, which may read the SAM, and an account's `V`
//! value there gives the length of its stored NT hash. A password leaves a hash of 20 bytes
//! (the RC4 layout) or 56 bytes (the AES layout); a blank password leaves only the 4 or 24
//! byte header. Any other length, or a SAM that cannot be read, is taken as locked: the safe
//! side, since a wrong "no lock" would open the user's Android data without a check.

use dsa_host_core::host_lock::HostSignIn;

/// The sign-in lock of the account with SID `sid`.
pub struct WindowsSignIn {
    sid: String,
}

impl WindowsSignIn {
    pub fn new(sid: &str) -> WindowsSignIn {
        WindowsSignIn {
            sid: sid.to_string(),
        }
    }
}

impl HostSignIn for WindowsSignIn {
    fn secured(&self) -> Result<bool, String> {
        let (domain, name) = account_of(&self.sid)?;
        if !domain.eq_ignore_ascii_case(&computer_name()?) {
            // A domain or Entra ID account: its sign-in always checks the person.
            return Ok(true);
        }
        if linked_to_microsoft_account(&name)? {
            return Ok(true);
        }
        Ok(!blank_password(&self.sid).unwrap_or(false))
    }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

/// The account's domain (the computer's name for a local account) and its name.
fn account_of(sid: &str) -> Result<(String, String), String> {
    use windows_sys::Win32::Foundation::{LocalFree, HLOCAL};
    use windows_sys::Win32::Security::Authorization::ConvertStringSidToSidW;
    use windows_sys::Win32::Security::{LookupAccountSidW, PSID};
    let text = wide(sid);
    let mut binary: PSID = std::ptr::null_mut();
    // SAFETY: a NUL-terminated string; the SID is freed below.
    if unsafe { ConvertStringSidToSidW(text.as_ptr(), &mut binary) } == 0 {
        return Err(format!(
            "{sid} is no SID: {}",
            std::io::Error::last_os_error()
        ));
    }
    let mut name = [0u16; 256];
    let mut domain = [0u16; 256];
    let (mut name_len, mut domain_len, mut kind) = (256u32, 256u32, 0);
    // SAFETY: a valid SID and buffers of the sizes given.
    let found = unsafe {
        LookupAccountSidW(
            std::ptr::null(),
            binary,
            name.as_mut_ptr(),
            &mut name_len,
            domain.as_mut_ptr(),
            &mut domain_len,
            &mut kind,
        )
    } != 0;
    let error = std::io::Error::last_os_error();
    // SAFETY: the SID ConvertStringSidToSidW allocated, freed once.
    unsafe { LocalFree(binary as HLOCAL) };
    if !found {
        return Err(format!("Windows cannot name the account {sid}: {error}"));
    }
    let text = |buffer: &[u16], len: u32| {
        String::from_utf16_lossy(&buffer[..(len as usize).min(buffer.len())])
    };
    Ok((text(&domain, domain_len), text(&name, name_len)))
}

/// The computer's NetBIOS name, which is the domain of its local accounts.
fn computer_name() -> Result<String, String> {
    use windows_sys::Win32::System::SystemInformation::{ComputerNameNetBIOS, GetComputerNameExW};
    let mut buffer = [0u16; 64];
    let mut len = buffer.len() as u32;
    // SAFETY: a buffer of the size given.
    if unsafe { GetComputerNameExW(ComputerNameNetBIOS, buffer.as_mut_ptr(), &mut len) } == 0 {
        return Err(format!(
            "the computer's name cannot be read: {}",
            std::io::Error::last_os_error()
        ));
    }
    Ok(String::from_utf16_lossy(
        &buffer[..(len as usize).min(buffer.len())],
    ))
}

/// Whether the local account `name` signs in with a Microsoft account (USER_INFO_24).
fn linked_to_microsoft_account(name: &str) -> Result<bool, String> {
    use windows_sys::Win32::NetworkManagement::NetManagement::{
        NetApiBufferFree, NetUserGetInfo, USER_INFO_24,
    };
    let user = wide(name);
    let mut buffer: *mut u8 = std::ptr::null_mut();
    // SAFETY: a NUL-terminated name; the buffer is freed below.
    let status = unsafe { NetUserGetInfo(std::ptr::null(), user.as_ptr(), 24, &mut buffer) };
    if status != 0 || buffer.is_null() {
        return Err(format!(
            "Windows cannot read the account {name} (status {status})"
        ));
    }
    // SAFETY: level 24 fills a USER_INFO_24.
    let linked = unsafe { (*(buffer as *const USER_INFO_24)).usri24_internet_identity } != 0;
    // SAFETY: the buffer NetUserGetInfo allocated, freed once.
    unsafe { NetApiBufferFree(buffer as *const _) };
    Ok(linked)
}

/// Whether the local account with SID `sid` has a blank password, from the length of the
/// NT hash the SAM keeps for it. `None` when the SAM cannot be read or the length is not one
/// of the known layouts.
fn blank_password(sid: &str) -> Option<bool> {
    let rid: u32 = sid.rsplit('-').next()?.parse().ok()?;
    let value = sam_user_value(rid)?;
    blank_in(&value)
}

/// The blank-password answer for a SAM `V` value: the NT hash entry's offset sits at 0xA8 and
/// its length at 0xAC, both counted from the end of the 0xCC byte header.
fn blank_in(value: &[u8]) -> Option<bool> {
    let field = |at: usize| -> Option<u32> {
        Some(u32::from_le_bytes(value.get(at..at + 4)?.try_into().ok()?))
    };
    match field(0xAC)? {
        20 | 56 => Some(false),
        4 | 24 => Some(true),
        _ => None,
    }
}

/// The `V` value of the account with relative ID `rid` in the local SAM.
fn sam_user_value(rid: u32) -> Option<Vec<u8>> {
    use windows_sys::Win32::System::Registry::{
        RegGetValueW, HKEY_LOCAL_MACHINE, RRF_RT_REG_BINARY,
    };
    let path = wide(&format!(r"SAM\SAM\Domains\Account\Users\{rid:08X}"));
    let name = wide("V");
    let mut size = 0u32;
    // SAFETY: NUL-terminated strings; a size query with no buffer.
    let code = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            path.as_ptr(),
            name.as_ptr(),
            RRF_RT_REG_BINARY,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut size,
        )
    };
    if code != 0 || size == 0 {
        return None;
    }
    let mut value = vec![0u8; size as usize];
    // SAFETY: a buffer of the size given.
    let code = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            path.as_ptr(),
            name.as_ptr(),
            RRF_RT_REG_BINARY,
            std::ptr::null_mut(),
            value.as_mut_ptr().cast(),
            &mut size,
        )
    };
    if code != 0 {
        return None;
    }
    value.truncate(size as usize);
    Some(value)
}

#[cfg(test)]
mod tests {
    use super::blank_in;

    fn value_with_hash_length(length: u32) -> Vec<u8> {
        let mut value = vec![0u8; 0xCC];
        value[0xAC..0xB0].copy_from_slice(&length.to_le_bytes());
        value
    }

    #[test]
    fn fr36_the_host_sign_in_decides_whether_android_is_secured_without_a_logon() {
        assert_eq!(blank_in(&value_with_hash_length(56)), Some(false));
        assert_eq!(blank_in(&value_with_hash_length(20)), Some(false));
        assert_eq!(blank_in(&value_with_hash_length(24)), Some(true));
        assert_eq!(blank_in(&value_with_hash_length(4)), Some(true));
        // An unknown layout or a short value is not taken as "no lock".
        assert_eq!(blank_in(&value_with_hash_length(40)), None);
        assert_eq!(blank_in(&[0u8; 16]), None);
    }
}
