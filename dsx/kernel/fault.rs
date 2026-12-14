//! A fault in the kernel's code, taken and reported instead of ending the process.
//!
//! The kernel runs as code of the host process, so when it touches memory that is not there
//! or runs an instruction that cannot run, the host tells the process. While a kernel is
//! running, a [`Watch`] takes what the host says. If the instruction is one of the kernel's,
//! the fault is written down and the thread is sent out of the kernel the way a halt sends
//! it. A fault anywhere else is not the kernel's and is left to whoever had it before.

use std::fmt;
use std::io;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

#[cfg_attr(windows, path = "fault.mingw.rs")]
#[cfg_attr(target_os = "linux", path = "fault.linux.rs")]
mod host;

/// What the kernel's code did that the processor or the host refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FaultKind {
    /// It read, wrote or ran memory it may not.
    Access,
    /// It ran an instruction that cannot run.
    Instruction,
    /// It divided by zero, or a like error of arithmetic.
    Arithmetic,
    /// Something else the host reports as a fault.
    Other,
}

/// A fault in the kernel's code.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Fault {
    pub kind: FaultKind,
    /// Where the instruction is, counted from the start of the kernel's image: the address
    /// the image's own symbols give it.
    pub at: u64,
    /// The address it touched, when the host says.
    pub address: Option<u64>,
}

impl fmt::Display for Fault {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let what = match self.kind {
            FaultKind::Access => "touched memory it may not",
            FaultKind::Instruction => "ran an instruction that cannot run",
            FaultKind::Arithmetic => "made an error of arithmetic",
            FaultKind::Other => "faulted",
        };
        write!(f, "the kernel {what} at image offset {:#x}", self.at)?;
        if let Some(address) = self.address {
            write!(f, " (address {address:#x})")?;
        }
        Ok(())
    }
}

// One kernel runs in a process, and what the host calls on a fault carries nothing of ours,
// so the image's place and the fault are words that call can read and write.
static IMAGE_START: AtomicU64 = AtomicU64::new(0);
static IMAGE_END: AtomicU64 = AtomicU64::new(0);
static LEAVE: AtomicU64 = AtomicU64::new(0);
static KIND: AtomicU32 = AtomicU32::new(0);
static AT: AtomicU64 = AtomicU64::new(0);
static ADDRESS: AtomicU64 = AtomicU64::new(0);
const NO_ADDRESS: u64 = u64::MAX;

/// Faults in the kernel's code are taken for as long as this lives.
pub(crate) struct Watch {
    _host: host::Installed,
}

impl Watch {
    /// Takes faults of code between `start` and `end`, and sends the thread to `leave`.
    pub(crate) fn new(start: u64, end: u64, leave: u64) -> io::Result<Watch> {
        KIND.store(0, Ordering::Release);
        LEAVE.store(leave, Ordering::Release);
        IMAGE_END.store(end, Ordering::Release);
        IMAGE_START.store(start, Ordering::Release);
        match host::Installed::new() {
            Ok(host) => Ok(Watch { _host: host }),
            Err(why) => {
                IMAGE_END.store(0, Ordering::Release);
                Err(why)
            }
        }
    }

    /// The fault that was taken, if one was.
    pub(crate) fn taken(&self) -> Option<Fault> {
        let kind = match KIND.load(Ordering::Acquire) {
            0 => return None,
            1 => FaultKind::Access,
            2 => FaultKind::Instruction,
            3 => FaultKind::Arithmetic,
            _ => FaultKind::Other,
        };
        let address = ADDRESS.load(Ordering::Acquire);
        Some(Fault {
            kind,
            at: AT.load(Ordering::Acquire),
            address: (address != NO_ADDRESS).then_some(address),
        })
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        IMAGE_END.store(0, Ordering::Release);
    }
}

/// Called by the host's handler. If `instruction` is the kernel's, the fault is written down
/// and the address to continue the thread at is returned.
fn note(instruction: u64, kind: FaultKind, address: Option<u64>) -> Option<u64> {
    let start = IMAGE_START.load(Ordering::Acquire);
    let end = IMAGE_END.load(Ordering::Acquire);
    if instruction < start || instruction >= end {
        return None;
    }
    AT.store(instruction - start, Ordering::Release);
    ADDRESS.store(address.unwrap_or(NO_ADDRESS), Ordering::Release);
    KIND.store(
        match kind {
            FaultKind::Access => 1,
            FaultKind::Instruction => 2,
            FaultKind::Arithmetic => 3,
            FaultKind::Other => 4,
        },
        Ordering::Release,
    );
    Some(LEAVE.load(Ordering::Acquire))
}
