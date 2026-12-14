//! The guest's real kernel as a host process.
//!
//! The kernel is built from its own source with one new architecture (`linux/arch/hosted/`),
//! which makes it an ordinary position independent image of x86-64 code that begins at
//! address 0. The host process puts it wherever its address space has room, applies its
//! relocations, and calls its entry point with a table of what the host gives it.
//!
//! - [`image`]: reading the kernel's image and placing it in memory.

pub mod image;
