//! Running this program again, briefly, to ask something of a driver stack.
//!
//! Some questions a host program has to answer (which video formats the GPU decodes, which
//! cameras the computer has) load a driver stack and its DLLs to answer. A DLL loaded once
//! stays loaded, with its heap, for the life of the process, so the program asks a child copy
//! of itself instead: the child loads the stack, prints the answer and ends, and its memory
//! goes with it. The stack loads into the program only once the guest uses the device.

/// What a child printed: its standard output and its standard error.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ChildOutput {
    pub stdout: String,
    pub stderr: String,
}

// Running the child on Windows.
#[cfg(windows)]
#[path = "child_probe.mingw.rs"]
pub mod host;
#[cfg(windows)]
pub use host::run_self;
