//! Sparse files: a file whose ranges nothing was written to take no room on the volume.

use std::io;
use std::os::windows::io::AsRawHandle;
use std::path::Path;

use windows_sys::Win32::Foundation::HANDLE;
use windows_sys::Win32::System::IO::DeviceIoControl;

/// `FSCTL_SET_SPARSE`: marks a file sparse (no input buffer means "sparse").
const FSCTL_SET_SPARSE: u32 = 0x0009_00C4;

/// Makes `file` an NTFS sparse file, so the ranges the VHDX driver unmaps for the guest's
/// discards leave the volume. Space the file already holds stays until the guest discards it or
/// the file is compacted. Where a VM attaches the file, only on a build whose HCS and virtdisk take a
/// sparse file; clearing the flag again would allocate every hole.
pub fn make_sparse(file: &Path) -> Result<(), String> {
    let handle = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(file)
        .map_err(|e| format!("opening {} to make it sparse: {e}", file.display()))?;
    let mut returned = 0u32;
    // SAFETY: an open file handle; no input buffer (which means sparse) and no output buffer.
    let ok = unsafe {
        DeviceIoControl(
            handle.as_raw_handle() as HANDLE,
            FSCTL_SET_SPARSE,
            std::ptr::null(),
            0,
            std::ptr::null_mut(),
            0,
            &mut returned,
            std::ptr::null_mut(),
        )
    };
    if ok == 0 {
        return Err(format!(
            "making {} a sparse file: {}",
            file.display(),
            io::Error::last_os_error()
        ));
    }
    Ok(())
}
