// SPDX-License-Identifier: GPL-2.0-only OR Apache-2.0
//! What a guest process on Linux needs of its host process's registers on an x86-64 processor.

/// A new process has the registers this one has: nothing is left to do before its program.
pub(crate) fn before_program() -> std::io::Result<()> {
    Ok(())
}
