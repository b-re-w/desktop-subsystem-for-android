// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
//! What an ARM64 guest thread has on Linux, where its host process runs its code itself: the
//! addresses and the vector registers the host's kernel gives a program.

use dsx_syscall::{aarch64, Call};
use std::sync::OnceLock;

/// How many bits a program's addresses have, as an ARM64 kernel with pages of 4 KiB may be
/// built: the most first. One built for 52 gives a program 48 unless it asks for more.
const WIDTHS: [u32; 3] = [48, 42, 39];

/// The addresses a guest process has: those the host's kernel gives a program. How many they are
/// is that kernel's own choice, which it tells nobody but by refusing an address past their end.
pub(crate) fn addresses() -> (u64, u64) {
    static END: OnceLock<u64> = OnceLock::new();
    let end = *END.get_or_init(|| 1 << width(is_an_address));
    (aarch64::USER_START, end)
}

/// The most of [`WIDTHS`] whose last page `has` says a program can have, or the least of them.
fn width(has: impl Fn(u64) -> bool) -> u32 {
    (WIDTHS.into_iter())
        .find(|&width| has((1 << width) - dsx_memory::PAGE))
        .unwrap_or(WIDTHS[WIDTHS.len() - 1])
}

/// Whether the page at `at` is one a program can have: it maps there, or something of this
/// process already is there.
fn is_an_address(at: u64) -> bool {
    let len = dsx_memory::PAGE as usize;
    let flags = libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | libc::MAP_FIXED_NOREPLACE;
    // SAFETY: a new mapping with no access, where nothing of this process is.
    let made = unsafe { libc::mmap(at as *mut libc::c_void, len, libc::PROT_NONE, flags, -1, 0) };
    if made == libc::MAP_FAILED {
        return std::io::Error::last_os_error().raw_os_error() == Some(libc::EEXIST);
    }
    // SAFETY: the mapping was made just now, and nothing uses it.
    unsafe { libc::munmap(made, len) };
    made as u64 == at
}

/// The length in bytes of the SVE vector registers every guest thread has: the length this
/// process has, which each guest process is started with, or 0 without SVE.
pub(crate) fn vector_length() -> u64 {
    dsx_syscall::trap::sve_length().map_or(0, u64::from)
}

/// The call a thread makes on the host for its calls there to take tagged addresses, or not. The
/// host's kernel refuses them from each thread until then, as the guest's does.
pub(crate) fn tagged_call(on: bool) -> Option<Call> {
    /// `PR_SET_TAGGED_ADDR_CTRL`, with `PR_TAGGED_ADDR_ENABLE` or nothing.
    const SET: u64 = 55;
    Some(Call {
        number: libc::SYS_prctl as u64,
        arguments: [SET, u64::from(on), 0, 0, 0, 0],
        next: 0,
    })
}

/// Has the programs that this thread starts next begin with vector registers as long as this process's:
/// the host's kernel starts a program with a length of its own choice otherwise, which another program may
/// have changed since. A new process has this from the thread that made it, and nothing else of that
/// thread's changes: it runs no other program itself.
pub(crate) fn before_program() -> std::io::Result<()> {
    const PR_SVE_SET_VL: libc::c_int = 50;
    const PR_SVE_SET_VL_ONEXEC: libc::c_ulong = 1 << 18;
    let Some(length) = dsx_syscall::trap::sve_length() else {
        return Ok(());
    };
    let asked = libc::c_ulong::from(length) | PR_SVE_SET_VL_ONEXEC;
    // SAFETY: plain values; only the next program changes, and not this thread.
    match unsafe { libc::prctl(PR_SVE_SET_VL, asked, 0, 0, 0) } {
        -1 => Err(std::io::Error::last_os_error()),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fr49_a_guest_has_the_addresses_the_hosts_kernel_gives_a_program() {
        for given in WIDTHS {
            assert_eq!(width(|at| at < 1 << given), given);
        }
        let (start, end) = addresses();
        assert_eq!(start, 0);
        // This test's own stack is a program's address, near the end of them.
        let here = &raw const end as u64;
        assert!(here < end, "{here:#x} is not below {end:#x}");
        assert!(is_an_address(end - dsx_memory::PAGE));
        assert!(!is_an_address(end), "{end:#x} is an address too");
    }
}
