//! Memory of which only a few pages are ever written, on a host that would give it in huge ones.

use std::io::Error;

/// Has the host give the `len` bytes at `address`, private memory of which only a few pages are
/// written, a page at a time. A host set to use huge pages everywhere would otherwise give one
/// for the first byte written, and hold all that lies around it.
///
/// It is advice: where the host does not take it everything works, and may take more memory,
/// which is said once. A host with no huge pages refuses it too, and that costs nothing.
///
/// # Safety
///
/// The bytes are a mapping of the caller's.
pub(crate) unsafe fn small_pages(address: u64, len: u64) {
    static SAID: std::sync::Once = std::sync::Once::new();
    // SAFETY: the caller's contract; what is in the memory stays.
    let done = unsafe {
        libc::madvise(
            address as *mut libc::c_void,
            len as usize,
            libc::MADV_NOHUGEPAGE,
        )
    };
    if done == 0 {
        return;
    }
    let why = Error::last_os_error();
    if std::path::Path::new("/sys/kernel/mm/transparent_hugepage").exists() {
        SAID.call_once(|| {
            eprintln!(
                "the host does not keep memory that is mostly empty in small pages ({why}): \
                 one entry in use may take a whole huge page of memory"
            );
        });
    }
}
