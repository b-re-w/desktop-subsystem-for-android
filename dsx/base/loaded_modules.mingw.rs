//! The libraries loaded in this process, as Windows lists them.

use windows_sys::Win32::Foundation::HMODULE;
use windows_sys::Win32::System::ProcessStatus::{K32EnumProcessModules, K32GetModuleBaseNameW};
use windows_sys::Win32::System::Threading::GetCurrentProcess;

/// The file names of the libraries loaded in this process now, for [`super::ModuleWatch`].
/// Empty when Windows does not list them.
pub fn loaded() -> Vec<String> {
    // SAFETY: our own process's pseudo handle.
    let process = unsafe { GetCurrentProcess() };
    let mut handles: Vec<HMODULE> = vec![std::ptr::null_mut(); 512];
    let width = std::mem::size_of::<HMODULE>();
    loop {
        let mut needed = 0u32;
        // SAFETY: room for `handles.len()` handles, as the size given says.
        let listed = unsafe {
            K32EnumProcessModules(
                process,
                handles.as_mut_ptr(),
                (handles.len() * width) as u32,
                &mut needed,
            )
        };
        if listed == 0 {
            return Vec::new();
        }
        let count = needed as usize / width;
        if count <= handles.len() {
            handles.truncate(count);
            break;
        }
        // More libraries than room: again with room for them, and for a few loaded meanwhile.
        handles.resize(count + 64, std::ptr::null_mut());
    }
    handles
        .iter()
        .filter_map(|&module| {
            let mut name = [0u16; 260];
            // SAFETY: a module of this process (one unloaded meanwhile only fails), and a
            // buffer of the length given.
            let length = unsafe {
                K32GetModuleBaseNameW(process, module, name.as_mut_ptr(), name.len() as u32)
            } as usize;
            (length > 0).then(|| String::from_utf16_lossy(&name[..length.min(name.len())]))
        })
        .collect()
}
