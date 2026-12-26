//! macOS gives programs its hypervisor through Hypervisor.framework, on every Mac with Apple
//! silicon but where macOS itself is in a virtual machine.

use super::Unusable;
use std::ffi::c_int;

pub fn usable() -> Result<(), Unusable> {
    let mut supported: c_int = 0;
    let mut length = size_of::<c_int>();
    // SAFETY: a name with its end, and an out pointer to a local of the length given.
    let read = unsafe {
        libc::sysctlbyname(
            c"kern.hv_support".as_ptr(),
            (&raw mut supported).cast(),
            &mut length,
            std::ptr::null_mut(),
            0,
        )
    };
    match read == 0 && supported == 1 {
        true => Ok(()),
        false => Err(Unusable::NotForPrograms),
    }
}
