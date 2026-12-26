//! What a Mac says about itself, from `sysctl`.

use super::HostFacts;

/// What macOS holds for this process, which nothing here reads.
pub fn held_for_this_process() -> String {
    "not read on macOS".to_owned()
}

/// What this Mac says about itself.
pub struct MacFacts;

impl HostFacts for MacFacts {
    fn physical_memory_kb(&self) -> Option<u64> {
        let mut bytes: u64 = 0;
        let mut len = std::mem::size_of::<u64>();
        let name = c"hw.memsize";
        // SAFETY: hw.memsize is a 64-bit integer, and the buffer holds one.
        let result = unsafe {
            libc::sysctlbyname(
                name.as_ptr(),
                (&mut bytes as *mut u64).cast(),
                &mut len,
                std::ptr::null_mut(),
                0,
            )
        };
        (result == 0).then_some(bytes / 1024)
    }
}
