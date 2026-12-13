//! What a Windows computer says about itself: its physical memory and the memory it is
//! installed with.

/// What this computer says about itself, as Windows reports it.
pub struct ComputerFacts;

impl super::HostFacts for ComputerFacts {
    fn physical_memory_kb(&self) -> Option<u64> {
        #[cfg(windows)]
        {
            read_memory().map(|(total_kb, _)| total_kb)
        }
        #[cfg(not(windows))]
        {
            None
        }
    }

    fn installed_memory_kb(&self) -> Option<u64> {
        #[cfg(windows)]
        {
            read_installed_memory_kb()
        }
        #[cfg(not(windows))]
        {
            None
        }
    }
}

/// The computer's physical memory, total and available, in KiB, or `None` when Windows
/// cannot say.
#[cfg(windows)]
pub fn read_memory() -> Option<(u64, u64)> {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    // SAFETY: a plain structure Windows fills in.
    let mut status: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
    status.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
    // SAFETY: a valid pointer to that structure, its length set as Windows requires.
    if unsafe { GlobalMemoryStatusEx(&mut status) } == 0 {
        return None;
    }
    Some((status.ullTotalPhys / 1024, status.ullAvailPhys / 1024))
}

/// The memory the computer is installed with, in KiB, as its firmware reports the modules
/// (`GetPhysicallyInstalledSystemMemory`): 32 GiB on a "32 GB" PC, where [`read_memory`] says
/// less, as the firmware and the graphics hardware keep some. `None` when Windows cannot say
/// (some virtual machines).
#[cfg(windows)]
pub fn read_installed_memory_kb() -> Option<u64> {
    use windows_sys::Win32::System::SystemInformation::GetPhysicallyInstalledSystemMemory;
    let mut kb: u64 = 0;
    // SAFETY: a valid pointer to the 64-bit figure Windows fills in.
    let read = unsafe { GetPhysicallyInstalledSystemMemory(&mut kb) };
    (read != 0 && kb > 0).then_some(kb)
}
