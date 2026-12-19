//! This Windows build's number and update revision.

/// This Windows build's number and update revision, as the registry records them.
pub fn windows_build() -> Option<(u32, u32)> {
    use std::ptr::null_mut;
    use windows_sys::Win32::Foundation::ERROR_SUCCESS;
    use windows_sys::Win32::System::Registry::{
        RegGetValueW, HKEY_LOCAL_MACHINE, RRF_RT_REG_DWORD, RRF_RT_REG_SZ,
    };
    let wide = |text: &str| text.encode_utf16().chain([0]).collect::<Vec<u16>>();
    let key = wide(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion");
    let build_name = wide("CurrentBuildNumber");
    let ubr_name = wide("UBR");
    let mut build = [0u16; 16];
    let mut size = std::mem::size_of_val(&build) as u32;
    // SAFETY: the buffer and its size in bytes describe the same memory.
    let code = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            key.as_ptr(),
            build_name.as_ptr(),
            RRF_RT_REG_SZ,
            null_mut(),
            build.as_mut_ptr().cast(),
            &mut size,
        )
    };
    if code != ERROR_SUCCESS {
        return None;
    }
    let len = build.iter().position(|&c| c == 0).unwrap_or(build.len());
    let build: u32 = String::from_utf16_lossy(&build[..len])
        .trim()
        .parse()
        .ok()?;
    let mut ubr = 0u32;
    let mut size = std::mem::size_of::<u32>() as u32;
    // SAFETY: as above, for a DWORD. A build without UBR reads as revision 0.
    let code = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            key.as_ptr(),
            ubr_name.as_ptr(),
            RRF_RT_REG_DWORD,
            null_mut(),
            (&mut ubr as *mut u32).cast(),
            &mut size,
        )
    };
    if code != ERROR_SUCCESS {
        ubr = 0;
    }
    Some((build, ubr))
}
