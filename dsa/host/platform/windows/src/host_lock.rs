//! Whether a Windows account has a sign-in lock, for [`dsa_host_core::host_lock`].
//!
//! A domain account, a Microsoft Entra ID account and a local account linked to a Microsoft
//! account always sign in with a check of the person (a password, a PIN, Windows Hello). A
//! plain local account may have a blank password, and then Windows signs it in without any:
//! that account has no lock. Windows tells a blank password apart without knowing the real
//! one: a logon with an empty password succeeds, or is refused with
//! `ERROR_ACCOUNT_RESTRICTION` (blank passwords may sign in only at the console), only for an
//! account whose password is blank. Windows Hello cannot be set up without a password on a
//! local account, so a blank password also means no Hello.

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
        Ok(!blank_password(&name))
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

/// Whether the local account `name` has a blank password: a logon with an empty password
/// succeeds, or is refused only because blank passwords may not sign in from here.
fn blank_password(name: &str) -> bool {
    use windows_sys::Win32::Foundation::{CloseHandle, ERROR_ACCOUNT_RESTRICTION, HANDLE};
    use windows_sys::Win32::Security::{
        LogonUserW, LOGON32_LOGON_NETWORK, LOGON32_PROVIDER_DEFAULT,
    };
    let user = wide(name);
    let domain = wide(".");
    let empty = wide("");
    let mut token: HANDLE = std::ptr::null_mut();
    // SAFETY: NUL-terminated strings; the token is closed below.
    let logged_on = unsafe {
        LogonUserW(
            user.as_ptr(),
            domain.as_ptr(),
            empty.as_ptr(),
            LOGON32_LOGON_NETWORK,
            LOGON32_PROVIDER_DEFAULT,
            &mut token,
        )
    } != 0;
    if logged_on {
        // SAFETY: the token LogonUserW gave, closed once.
        unsafe { CloseHandle(token) };
        return true;
    }
    std::io::Error::last_os_error().raw_os_error() == Some(ERROR_ACCOUNT_RESTRICTION as i32)
}
