//! What the heap of the kernel's process keeps of the computer's memory.

extern "C" {
    fn malloc_zone_pressure_relief(zone: *mut libc::c_void, goal: usize) -> usize;
}

/// Gives the host back what this process's heap keeps and has no block in.
pub fn give_back() {
    // SAFETY: no zone stands for all of them, and a goal of 0 for as much as there is.
    unsafe { malloc_zone_pressure_relief(std::ptr::null_mut(), 0) };
}
