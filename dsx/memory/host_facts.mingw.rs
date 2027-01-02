//! What a Windows computer says about itself: its physical memory and the memory it is
//! installed with.

/// What this computer says about itself, as Windows reports it.
pub struct ComputerFacts;

impl super::HostFacts for ComputerFacts {
    fn physical_memory_kb(&self) -> Option<u64> {
        read_memory().map(|(total_kb, _)| total_kb)
    }

    fn installed_memory_kb(&self) -> Option<u64> {
        read_installed_memory_kb()
    }
}

/// What Windows holds for this process: its own memory, in its two pools, where the records of
/// the process's views are, and the process's. The pages of its page tables are in neither pool,
/// and Windows does not say how many they are.
pub fn held_for_this_process() -> String {
    use windows_sys::Win32::System::ProcessStatus::{
        K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS,
    };
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    let size = std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
    let mut now = PROCESS_MEMORY_COUNTERS {
        cb: size,
        ..Default::default()
    };
    // SAFETY: a structure of `size` bytes that Windows fills in.
    if unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut now, size) } == 0 {
        return format!("Windows does not say: {}", std::io::Error::last_os_error());
    }
    format!(
        "nonpaged pool {} KiB (most {}), paged pool {} KiB (most {}), committed {} KiB, in \
         memory {} KiB",
        now.QuotaNonPagedPoolUsage / 1024,
        now.QuotaPeakNonPagedPoolUsage / 1024,
        now.QuotaPagedPoolUsage / 1024,
        now.QuotaPeakPagedPoolUsage / 1024,
        now.PagefileUsage / 1024,
        now.WorkingSetSize / 1024,
    )
}

/// The computer's physical memory, total and available, in KiB, or `None` when Windows
/// cannot say.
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
pub fn read_installed_memory_kb() -> Option<u64> {
    use windows_sys::Win32::System::SystemInformation::GetPhysicallyInstalledSystemMemory;
    let mut kb: u64 = 0;
    // SAFETY: a valid pointer to the 64-bit figure Windows fills in.
    let read = unsafe { GetPhysicallyInstalledSystemMemory(&mut kb) };
    (read != 0 && kb > 0).then_some(kb)
}
