//! The compartment itself, on a host that can make one ([`crate::bare`]).

use super::{Left, Standing, Start, LOCAL_APIC};
use dsx_memory::Pool;
use std::io::{Error, Result};

#[cfg(target_os = "linux")]
#[path = "bare.linuxX64.rs"]
mod host;
#[cfg(windows)]
#[path = "bare.mingwX64.rs"]
mod host;

/// A compartment with one processor and the whole of a pool as its memory.
pub struct Bare<'a> {
    host: host::Bare<'a>,
}

impl<'a> Bare<'a> {
    /// One whose memory is `pool`, from address 0. `name` is the hypervisor's, as the code reads it.
    /// Nothing of the pool is taken for it: what is not there yet comes as the code reaches for it.
    pub fn new(pool: &'a Pool, name: &[u8; 12]) -> Result<Self> {
        if pool.len() > LOCAL_APIC {
            return Err(Error::other(
                "the guest's memory reaches the address of the processor's own interrupt controller",
            ));
        }
        Ok(Self {
            host: host::Bare::new(pool, *name)?,
        })
    }

    pub fn start(&mut self, start: &Start) -> Result<()> {
        self.host.start(start)
    }

    /// Runs the code until it leaves. A read that was not answered reads zeros.
    pub fn run(&mut self) -> Result<Left> {
        self.host.run()
    }

    /// Answers the read that the last run ended with.
    pub fn give(&mut self, value: u64) -> Result<()> {
        self.host.give(value)
    }

    /// Has the instruction that the last run ended with fail, as one does for a register that a
    /// processor has not.
    pub fn refuse(&mut self) -> Result<()> {
        self.host.refuse()
    }

    pub fn standing(&self) -> Result<Standing> {
        self.host.standing()
    }
}
