// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
//! The ID registers on Windows: the system writes each processor's under
//! `HKLM\HARDWARE\DESCRIPTION\System\CentralProcessor\<n>` as a value `CP xxxx`, a REG_QWORD
//! whose name is the register's encoding in hexadecimal: (op0 & 1) << 14 | op1 << 11 |
//! CRn << 7 | CRm << 3 | op2. A program of the host may read them, though not the registers.

use windows_sys::Win32::System::Registry::{RegGetValueW, HKEY_LOCAL_MACHINE, RRF_RT_REG_QWORD};

use super::IDS;

/// The first processor's key. Every processor of a computer has the same features, and the
/// kernel's processors are all the host's.
const KEY: &str = "HARDWARE\\DESCRIPTION\\System\\CentralProcessor\\0";

/// The encoding of op0 3, op1 0, CRn 0: what each register's CRm * 8 + op2 is added to.
const ID_SPACE: usize = 1 << 14;

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

pub(super) fn read() -> [u64; IDS] {
    let key = wide(KEY);
    std::array::from_fn(|index| {
        let name = wide(&format!("CP {:04X}", ID_SPACE + index));
        let mut value = 0u64;
        let mut size = std::mem::size_of::<u64>() as u32;
        // SAFETY: the key and the name are zero-terminated, and the value is a QWORD with room
        // for the bytes `size` says.
        let read = unsafe {
            RegGetValueW(
                HKEY_LOCAL_MACHINE,
                key.as_ptr(),
                name.as_ptr(),
                RRF_RT_REG_QWORD,
                std::ptr::null_mut(),
                std::ptr::from_mut(&mut value).cast(),
                &mut size,
            )
        };
        // A register the system did not write is one it does not tell of.
        if read == 0 {
            value
        } else {
            0
        }
    })
}
