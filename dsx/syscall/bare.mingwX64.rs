//! The kernel's own compartment on a Windows host: a partition of the Windows Hypervisor Platform with
//! one processor.
//!
//! The platform keeps the processor's own interrupt controller and its timer, so a processor that
//! waits sleeps in the host until there is something for it. The pool's memory is given to the
//! partition a piece at a time, as the code first reaches for it.

// The platform's constants keep the names its headers give them.
#![allow(non_upper_case_globals)]

use crate::bare::{described, Left, Standing, Start, Table};
use crate::compartment::{host_cpuid, register_name, Aligned, BASE_ATTRIBUTES};
use crate::x86_64::{Reg, Value};
use dsx_memory::{Pool, VIEW};
use std::ffi::c_void;
use std::io::{Error, Result};
use windows_sys::Win32::System::Hypervisor::*;

/// What of the extended exits is asked for: `cpuid`, and the registers that the platform does not know.
const EXITS: u64 = 0b11;
/// A state segment of 64 bits that a processor has loaded.
const STATE_SEGMENT: u16 = 0x008B;
/// A general protection fault with a code of 0, as [`WHvRegisterPendingInterruption`] has it: it waits, is
/// an exception, brings a code, and is number 13.
const REFUSED: u64 = 1 | 3 << 1 | 1 << 4 | 13 << 16;

fn check(call: &str, code: i32) -> Result<()> {
    match code {
        0.. => Ok(()),
        _ => Err(Error::other(format!(
            "{call}: {}",
            Error::from_raw_os_error(code)
        ))),
    }
}

/// The read or write that the last run ended with, and where the code goes on after it.
enum Asked {
    Nothing,
    Port { len: u8, rax: u64, next: u64 },
    ReadRegister { next: u64 },
    WroteRegister { at: u64 },
}

/// A partition, which goes with this value.
struct Partition(WHV_PARTITION_HANDLE);

impl Drop for Partition {
    fn drop(&mut self) {
        // SAFETY: the handle is this value's own, and its processor goes with it.
        unsafe { WHvDeletePartition(self.0) };
    }
}

pub struct Bare<'a> {
    partition: Partition,
    pool: &'a Pool,
    name: [u8; 12],
    /// Which pieces of the pool the partition has.
    has: Vec<bool>,
    asked: Asked,
}

impl<'a> Bare<'a> {
    pub fn new(pool: &'a Pool, name: [u8; 12]) -> Result<Self> {
        let mut handle: WHV_PARTITION_HANDLE = 0;
        // SAFETY: room for the handle.
        check("WHvCreatePartition", unsafe {
            WHvCreatePartition(&mut handle)
        })?;
        let partition = Partition(handle);
        let property = |code, value: u64, len: usize| {
            // SAFETY: a value of the length that the property has.
            check("WHvSetPartitionProperty", unsafe {
                WHvSetPartitionProperty(handle, code, (&raw const value).cast(), len as u32)
            })
        };
        property(WHvPartitionPropertyCodeProcessorCount, 1, 4)?;
        property(WHvPartitionPropertyCodeExtendedVmExits, EXITS, 8)?;
        property(
            WHvPartitionPropertyCodeLocalApicEmulationMode,
            WHvX64LocalApicEmulationModeXApic as u64,
            4,
        )?;
        // SAFETY: both calls take the handle and plain values.
        unsafe {
            check("WHvSetupPartition", WHvSetupPartition(handle))?;
            check(
                "WHvCreateVirtualProcessor",
                WHvCreateVirtualProcessor(handle, 0, 0),
            )?;
        }
        Ok(Self {
            partition,
            pool,
            name,
            has: vec![false; pool.len().div_ceil(VIEW) as usize],
            asked: Asked::Nothing,
        })
    }

    fn set(&self, name: WHV_REGISTER_NAME, value: WHV_REGISTER_VALUE) -> Result<()> {
        let value = Aligned(value);
        // SAFETY: one name and one value, as the call is told.
        check("WHvSetVirtualProcessorRegisters", unsafe {
            WHvSetVirtualProcessorRegisters(self.partition.0, 0, &name, 1, &value.0)
        })
    }

    fn set_word(&self, name: WHV_REGISTER_NAME, word: u64) -> Result<()> {
        self.set(name, WHV_REGISTER_VALUE { Reg64: word })
    }

    fn word(&self, name: WHV_REGISTER_NAME) -> Result<u64> {
        let mut value = Aligned(WHV_REGISTER_VALUE::default());
        // SAFETY: one name and one value, as the call is told, and any bits are a word.
        unsafe {
            check(
                "WHvGetVirtualProcessorRegisters",
                WHvGetVirtualProcessorRegisters(self.partition.0, 0, &name, 1, &mut value.0),
            )?;
            Ok(value.0.Reg64)
        }
    }

    pub fn start(&mut self, start: &Start) -> Result<()> {
        let segment = |base: u64, limit: u32, selector: u16, attributes: u16| {
            let mut held = WHV_X64_SEGMENT_REGISTER {
                Base: base,
                Limit: limit,
                Selector: selector,
                ..Default::default()
            };
            held.Anonymous.Attributes = attributes;
            WHV_REGISTER_VALUE { Segment: held }
        };
        for (reg, value) in &start.registers {
            match (*reg, *value) {
                (Reg::FsBase | Reg::GsBase, Value::Word(base)) => {
                    let value = segment(base, u32::MAX, 0, BASE_ATTRIBUTES);
                    self.set(register_name(*reg), value)?;
                }
                (reg, Value::Word(word)) => self.set_word(register_name(reg), word)?,
                (reg, Value::Segment(it)) => {
                    let value = segment(0, u32::MAX, it.selector, it.attributes);
                    self.set(register_name(reg), value)?;
                    if reg == Reg::Ss {
                        // The segments of data are all the stack's.
                        self.set(WHvX64RegisterDs, value)?;
                        self.set(WHvX64RegisterEs, value)?;
                    }
                }
            }
        }
        let table = |held: Table| WHV_REGISTER_VALUE {
            Table: WHV_X64_TABLE_REGISTER {
                Base: held.base,
                Limit: held.limit,
                ..Default::default()
            },
        };
        self.set(WHvX64RegisterGdtr, table(start.segments))?;
        self.set(WHvX64RegisterIdtr, table(start.gates))?;
        let (selector, task) = start.task;
        let task = segment(task.base, task.limit.into(), selector, STATE_SEGMENT);
        self.set(WHvX64RegisterTr, task)
    }

    /// Gives the partition the piece of the pool that has the byte `at`. `false` when it has it, or there
    /// is none.
    fn bring(&mut self, at: u64) -> Result<bool> {
        let Some(has) = self.has.get_mut((at / VIEW) as usize) else {
            return Ok(false);
        };
        if *has {
            return Ok(false);
        }
        let start = at - at % VIEW;
        let len = VIEW.min(self.pool.len() - start);
        self.pool.commit(start, len)?;
        // What the code may do with a page is in its own tables.
        const ALL: WHV_MAP_GPA_RANGE_FLAGS =
            WHvMapGpaRangeFlagRead | WHvMapGpaRangeFlagWrite | WHvMapGpaRangeFlagExecute;
        let memory: *const c_void = self.pool.address(start).cast();
        // SAFETY: committed memory of the pool, which outlives this value and so the partition.
        check("WHvMapGpaRange", unsafe {
            WHvMapGpaRange(self.partition.0, memory, start, len, ALL)
        })?;
        *has = true;
        Ok(true)
    }

    pub fn run(&mut self) -> Result<Left> {
        // A read that nobody answered reads zeros, and a write goes by.
        match std::mem::replace(&mut self.asked, Asked::Nothing) {
            Asked::Nothing | Asked::WroteRegister { .. } => {}
            asked => {
                self.asked = asked;
                self.give(0)?;
            }
        }
        loop {
            let mut context = WHV_RUN_VP_EXIT_CONTEXT::default();
            // SAFETY: the buffer is the exit context the call fills, of the size given.
            check("WHvRunVirtualProcessor", unsafe {
                WHvRunVirtualProcessor(
                    self.partition.0,
                    0,
                    (&raw mut context).cast(),
                    size_of::<WHV_RUN_VP_EXIT_CONTEXT>() as u32,
                )
            })?;
            let at = context.VpContext.Rip;
            // The low four bits are the length of the instruction that left.
            let next = at.wrapping_add(u64::from(context.VpContext._bitfield & 0xF));
            // SAFETY: each arm reads the member of the union its exit reason fills, and any bits are a
            // value of the numbers in it.
            unsafe {
                match context.ExitReason {
                    WHvRunVpExitReasonX64Cpuid => {
                        let asked = &context.Anonymous.CpuidAccess;
                        let (leaf, subleaf) = (asked.Rax as u32, asked.Rcx as u32);
                        let values = host_cpuid(leaf, subleaf);
                        let [eax, ebx, ecx, edx] = described(leaf, subleaf, values, &self.name);
                        self.set_word(WHvX64RegisterRax, eax.into())?;
                        self.set_word(WHvX64RegisterRbx, ebx.into())?;
                        self.set_word(WHvX64RegisterRcx, ecx.into())?;
                        self.set_word(WHvX64RegisterRdx, edx.into())?;
                        self.set_word(WHvX64RegisterRip, next)?;
                    }
                    WHvRunVpExitReasonMemoryAccess => {
                        let access = &context.Anonymous.MemoryAccess;
                        // The low two bits say what it was: read, write or run.
                        let write = access.AccessInfo.AsUINT32 & 3 == 1;
                        let at = access.Gpa;
                        if !self.bring(at)? {
                            return Ok(Left::Missing { at, write });
                        }
                    }
                    WHvRunVpExitReasonX64IoPortAccess => {
                        let access = &context.Anonymous.IoPortAccess;
                        // Whether it writes, three bits of how many bytes, and whether it goes through
                        // memory.
                        let info = access.AccessInfo.AsUINT32;
                        let (port, len) = (access.PortNumber, (info >> 1 & 7) as u8);
                        if info >> 4 & 1 != 0 {
                            return Ok(Left::Broken(format!(
                                "a string of port {port:#x}, of which no device is there"
                            )));
                        }
                        let rax = access.Rax;
                        if info & 1 != 0 {
                            self.set_word(WHvX64RegisterRip, next)?;
                            let value = (rax & mask(len)) as u32;
                            return Ok(Left::PortWrite { port, len, value });
                        }
                        self.asked = Asked::Port { len, rax, next };
                        return Ok(Left::PortRead { port, len });
                    }
                    WHvRunVpExitReasonX64MsrAccess => {
                        let access = &context.Anonymous.MsrAccess;
                        let number = access.MsrNumber;
                        if access.AccessInfo.AsUINT32 & 1 == 0 {
                            self.asked = Asked::ReadRegister { next };
                            return Ok(Left::RegisterRead { number });
                        }
                        self.set_word(WHvX64RegisterRip, next)?;
                        self.asked = Asked::WroteRegister { at };
                        let value = access.Rdx << 32 | access.Rax & mask(4);
                        return Ok(Left::RegisterWrite { number, value });
                    }
                    WHvRunVpExitReasonX64Halt => return Ok(Left::Halted),
                    WHvRunVpExitReasonCanceled => return Ok(Left::Interrupted),
                    WHvRunVpExitReasonUnrecoverableException => {
                        return Ok(Left::Broken("a fault as the code went to a fault".into()))
                    }
                    other => {
                        return Ok(Left::Broken(format!("the host's platform says {other:#x}")))
                    }
                }
            }
        }
    }

    pub fn give(&mut self, value: u64) -> Result<()> {
        match std::mem::replace(&mut self.asked, Asked::Nothing) {
            Asked::Port { len, rax, next } => {
                // Four bytes clear the upper half of the register, and fewer leave the rest.
                let kept = if len == 4 { 0 } else { rax & !mask(len) };
                self.set_word(WHvX64RegisterRax, kept | value & mask(len))?;
                self.set_word(WHvX64RegisterRip, next)
            }
            Asked::ReadRegister { next } => {
                self.set_word(WHvX64RegisterRax, value & mask(4))?;
                self.set_word(WHvX64RegisterRdx, value >> 32)?;
                self.set_word(WHvX64RegisterRip, next)
            }
            _ => Err(nothing_asked()),
        }
    }

    pub fn refuse(&mut self) -> Result<()> {
        match std::mem::replace(&mut self.asked, Asked::Nothing) {
            // The code stands at the instruction still.
            Asked::ReadRegister { .. } => {}
            Asked::WroteRegister { at } => self.set_word(WHvX64RegisterRip, at)?,
            _ => return Err(nothing_asked()),
        }
        self.set_word(WHvRegisterPendingInterruption, REFUSED)
    }

    pub fn standing(&self) -> Result<Standing> {
        let mut code = Aligned(WHV_REGISTER_VALUE::default());
        // SAFETY: one name and one value, as the call is told, and any bits are a segment.
        let selector = unsafe {
            check(
                "WHvGetVirtualProcessorRegisters",
                WHvGetVirtualProcessorRegisters(
                    self.partition.0,
                    0,
                    &WHvX64RegisterCs,
                    1,
                    &mut code.0,
                ),
            )?;
            code.0.Segment.Selector
        };
        Ok(Standing {
            at: self.word(WHvX64RegisterRip)?,
            stack: self.word(WHvX64RegisterRsp)?,
            flags: self.word(WHvX64RegisterRflags)?,
            result: self.word(WHvX64RegisterRax)?,
            tables: self.word(WHvX64RegisterCr3)?,
            fault: self.word(WHvX64RegisterCr2)?,
            program: selector & 3 != 0,
        })
    }
}

/// The lowest `len` bytes of a word.
fn mask(len: u8) -> u64 {
    match len {
        8.. => u64::MAX,
        _ => (1 << (8 * u32::from(len))) - 1,
    }
}

fn nothing_asked() -> Error {
    Error::other("the code asked for nothing that could be answered so")
}
