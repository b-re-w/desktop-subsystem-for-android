//! Pointer authentication as the host's kernel gives it to a program on an ARM64 processor.
//!
//! Each process has keys of its own, which the host's kernel chooses and tells nobody. A guest's
//! fork goes on in another host process, where a pointer its maker's code signed is not
//! authentic, so a guest process has the keys off before any of its code runs
//! (`guest.linuxArm64.rs`), and the guest's kernel shows its programs a processor without them.

/// `PR_PAC_SET_ENABLED_KEYS`: turns keys on and off for the thread, and what it makes later.
pub(crate) const SET_ENABLED: u64 = 60;
/// `PR_PAC_GET_ENABLED_KEYS`: the keys that are on.
const GET_ENABLED: libc::c_int = 61;
/// The four keys that sign addresses: `PR_PAC_APIAKEY` to `PR_PAC_APDBKEY`.
pub(crate) const ADDRESS: u64 = 0b1111;

/// Whether the keys of a guest process can be turned off here: the processor has none, or the
/// host's kernel is one that lets a program (Linux 5.13 and later).
pub fn can_be_off() -> bool {
    // SAFETY: plain values; the calls only read this process's own state.
    unsafe {
        libc::getauxval(libc::AT_HWCAP) & libc::HWCAP_PACA == 0
            || libc::prctl(GET_ENABLED, 0, 0, 0, 0) >= 0
    }
}
