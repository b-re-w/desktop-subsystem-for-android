//! What the heap of the kernel's process keeps of the computer's memory.

/// Gives the host back what this process's heap keeps and has no block in: the C library keeps
/// the free pages between blocks until it is asked.
pub fn give_back() {
    // SAFETY: the call takes how much to keep at the heap's end, and touches free pages alone.
    #[cfg(target_env = "gnu")]
    unsafe {
        libc::malloc_trim(0)
    };
}
