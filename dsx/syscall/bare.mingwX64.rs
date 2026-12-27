//! The kernel's own compartment on a Windows host: a partition of the Windows Hypervisor Platform with
//! one processor.
//!
//! The platform keeps the processor's own interrupt controller and its timer, so a processor that
//! waits sleeps in the host until there is something for it. The pool's memory is given to the
//! partition a piece at a time, as the code first reaches for it.

// The platform's constants keep the names its headers give them.
#![allow(non_upper_case_globals)]

use crate::bare::{
    described, is_on_way, then, Controller, Counts, Fault, Left, Standing, Start, Table, Then, Way,
    DOUBLE_FAULT, HYPERVISORS, PAGE_FAULT,
};
use crate::compartment::{host_cpuid, register_name, Aligned, BASE_ATTRIBUTES};
use crate::x86_64::{Reg, Value};
use dsx_memory::{Pool, PAGE, VIEW};
use std::cell::Cell;
use std::ffi::c_void;
use std::io::{Error, Result};
use std::sync::{Arc, Mutex, PoisonError};
use windows_sys::Win32::System::Hypervisor::*;

/// What of the extended exits is asked for: `cpuid`, and the registers that the platform does not know.
const EXITS: u64 = 0b11;
/// A state segment of 64 bits that a processor has loaded.
const STATE_SEGMENT: u16 = 0x008B;
/// A general protection fault with a code of 0, as [`WHvRegisterPendingInterruption`] has it: it waits, is
/// an exception, brings a code, and is number 13.
const REFUSED: u64 = 1 | 3 << 1 | 1 << 4 | (PROTECTION as u64) << 16;
const PROTECTION: u8 = 13;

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

pub fn ticks() -> Result<u64> {
    let (mut ticks, mut written) = (0u64, 0u32);
    // SAFETY: room for the eight bytes that the capability has.
    check("WHvGetCapability", unsafe {
        WHvGetCapability(
            WHvCapabilityCodeProcessorClockFrequency,
            (&raw mut ticks).cast(),
            8,
            &mut written,
        )
    })?;
    Ok(ticks)
}

/// Why a processor stops for good.
const NO_WAY: &str = "a fault as the code went to a fault";

/// A partition, which goes with this value.
struct Partition(WHV_PARTITION_HANDLE, Stopper);

/// The partition for another thread, for as long as there is one.
#[derive(Clone)]
pub struct Stopper(Arc<Mutex<Option<WHV_PARTITION_HANDLE>>>);

impl Stopper {
    pub fn stop(&self) -> Result<()> {
        // Held until the call is over, so that the partition does not go meanwhile.
        let partition = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(partition) = *partition else {
            return Ok(());
        };
        // SAFETY: the partition is there, and any thread may ask for this.
        check("WHvCancelRunVirtualProcessor", unsafe {
            WHvCancelRunVirtualProcessor(partition, 0, 0)
        })
    }
}

impl Drop for Partition {
    fn drop(&mut self) {
        let stopper = &self.1 .0;
        *stopper.lock().unwrap_or_else(PoisonError::into_inner) = None;
        // SAFETY: the handle is this value's own, and its processor goes with it.
        unsafe { WHvDeletePartition(self.0) };
    }
}

pub struct Bare<'a> {
    partition: Partition,
    pool: &'a Pool,
    /// Which pieces of the pool the partition has.
    has: Vec<bool>,
    asked: Asked,
    steps: bool,
    /// The fault whose handler the processor was sent to last.
    sent: Option<Sent>,
    /// The pages that are looked at, and those of them that the code has for one instruction.
    looked_at: Vec<u64>,
    open: Vec<u64>,
    /// Every page is looked at, and those in the list are not there.
    all: bool,
    counts: Counts,
    /// The top of the stack as it was last asked for.
    seen: Cell<u64>,
}

/// A fault whose handler the processor was sent to, and where the code stood.
#[derive(Clone, Copy)]
struct Sent {
    vector: u8,
    at: u64,
    stack: u64,
}

/// The exceptions that are faults: not those of a debugger, and not the interrupt that nothing keeps off.
const FAULTS: u64 = 0xFFFF_FFFF & !(1 << 1 | 1 << 2 | 1 << 3);
/// What comes after an instruction that began with [`EACH`] among its flags.
const STEP: u8 = 1;
const EACH: u64 = 1 << 8;

impl<'a> Bare<'a> {
    pub fn new(pool: &'a Pool, watch: Option<bool>) -> Result<Self> {
        let mut handle: WHV_PARTITION_HANDLE = 0;
        // SAFETY: room for the handle.
        check("WHvCreatePartition", unsafe {
            WHvCreatePartition(&mut handle)
        })?;
        let partition = Partition(handle, Stopper(Arc::new(Mutex::new(Some(handle)))));
        let property = |code, value: u64, len: usize| {
            // SAFETY: a value of the length that the property has.
            check("WHvSetPartitionProperty", unsafe {
                WHvSetPartitionProperty(handle, code, (&raw const value).cast(), len as u32)
            })
        };
        property(WHvPartitionPropertyCodeProcessorCount, 1, 4)?;
        if watch.is_some() {
            let (mut can, mut written) = (0u64, 0u32);
            // SAFETY: room for the eight bytes that the capability has.
            check("WHvGetCapability", unsafe {
                WHvGetCapability(
                    WHvCapabilityCodeExceptionExitBitmap,
                    (&raw mut can).cast(),
                    8,
                    &mut written,
                )
            })?;
            let faults = can & (FAULTS | 1 << STEP);
            property(WHvPartitionPropertyCodeExceptionExitBitmap, faults, 8)?;
        }
        let exits = if watch.is_some() {
            EXITS | 1 << 2
        } else {
            EXITS
        };
        property(WHvPartitionPropertyCodeExtendedVmExits, exits, 8)?;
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
            has: vec![false; pool.len().div_ceil(VIEW) as usize],
            asked: Asked::Nothing,
            steps: watch == Some(true),
            sent: None,
            looked_at: Vec::new(),
            open: Vec::new(),
            all: false,
            counts: Counts::default(),
            seen: Cell::new(0),
        })
    }

    pub fn stopper(&self) -> Result<Stopper> {
        Ok(self.partition.1.clone())
    }

    pub fn counts(&self) -> Counts {
        self.counts
    }

    pub fn controller(&self) -> Option<Controller> {
        // Its registers are where they are in its own page.
        const LEN: usize = 4096;
        let mut page = vec![0u32; LEN / 4];
        let mut written = 0;
        // SAFETY: room for as many bytes as the call is told.
        let code = unsafe {
            WHvGetVirtualProcessorInterruptControllerState2(
                self.partition.0,
                0,
                page.as_mut_ptr().cast(),
                LEN as u32,
                &mut written,
            )
        };
        let word = |at: usize| (at + 4 <= written as usize).then(|| page[at / 4]);
        check("WHvGetVirtualProcessorInterruptControllerState2", code).ok()?;
        Some(Controller {
            on: word(0xF0)?,
            timer: word(0x320)?,
            begun: word(0x380)?,
            left: word(0x390)?,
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
        self.set(WHvX64RegisterTr, task)?;
        if self.steps {
            let flags = self.word(WHvX64RegisterRflags)?;
            self.set_word(WHvX64RegisterRflags, flags | EACH)?;
        }
        Ok(())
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
        if !self.all {
            self.map(start, len)?;
        }
        self.has[(at / VIEW) as usize] = true;
        Ok(true)
    }

    /// Gives the partition these bytes of the pool, which are committed.
    fn map(&self, start: u64, len: u64) -> Result<()> {
        // What the code may do with a page is in its own tables.
        const ALL: WHV_MAP_GPA_RANGE_FLAGS =
            WHvMapGpaRangeFlagRead | WHvMapGpaRangeFlagWrite | WHvMapGpaRangeFlagExecute;
        let memory: *const c_void = self.pool.address(start).cast();
        // SAFETY: committed memory of the pool, which outlives this value and so the partition.
        check("WHvMapGpaRange", unsafe {
            WHvMapGpaRange(self.partition.0, memory, start, len, ALL)
        })
    }

    fn unmap(&self, start: u64, len: u64) -> Result<()> {
        // SAFETY: the call takes the handle and plain values, and only the partition loses the pages.
        check("WHvUnmapGpaRange", unsafe {
            WHvUnmapGpaRange(self.partition.0, start, len)
        })
    }

    pub fn look_at(&mut self, stretches: &[(u64, u64)]) -> Result<()> {
        for (at, len) in stretches {
            for page in (at / PAGE..(at + len).div_ceil(PAGE)).map(|page| page * PAGE) {
                if !self.looked_at.contains(&page) {
                    self.bring(page)?;
                    self.unmap(page, PAGE)?;
                    self.looked_at.push(page);
                }
            }
        }
        Ok(())
    }

    /// Gives the partition back the pages that are looked at. Those that are open are its own already.
    fn look_away(&mut self) -> Result<()> {
        for page in std::mem::take(&mut self.looked_at) {
            if !self.open.contains(&page) {
                self.map(page, PAGE)?;
            }
        }
        self.open.clear();
        Ok(())
    }

    pub fn look_at_all(&mut self, all: bool) -> Result<()> {
        if self.all == all {
            return Ok(());
        }
        // From here on, what is there is there as a whole or not at all.
        if self.all {
            self.close()?;
        } else {
            self.look_away()?;
        }
        let pieces = (0u64..).zip(&self.has).filter(|(_, has)| **has);
        for start in pieces.map(|(index, _)| index * VIEW) {
            let len = VIEW.min(self.pool.len() - start);
            if all {
                self.unmap(start, len)?;
            } else {
                self.map(start, len)?;
            }
        }
        self.all = all;
        Ok(())
    }

    pub fn tell_steps(&mut self) -> Result<()> {
        self.look_away()?;
        self.steps = true;
        self.seen.set(self.word(WHvX64RegisterRsp)?);
        let flags = self.word(WHvX64RegisterRflags)?;
        self.set_word(WHvX64RegisterRflags, flags | EACH)
    }

    /// What a processor answers for a leaf that it has not: one of Intel's what it does for its last ordinary
    /// one, and any other nothing.
    fn beyond(&self, subleaf: u32) -> Result<[u32; 4]> {
        const INTELS: u32 = u32::from_le_bytes(*b"Genu");
        let [last, vendor, ..] = self.platforms(0, 0)?;
        if vendor != INTELS {
            return Ok([0; 4]);
        }
        self.platforms(last, subleaf)
    }

    /// What the platform itself says of its processor for a leaf.
    fn platforms(&self, leaf: u32, subleaf: u32) -> Result<[u32; 4]> {
        let mut said = WHV_CPUID_OUTPUT::default();
        // SAFETY: room for the four numbers.
        check("WHvGetVirtualProcessorCpuidOutput", unsafe {
            WHvGetVirtualProcessorCpuidOutput(self.partition.0, 0, leaf, subleaf, &mut said)
        })?;
        Ok([said.Eax, said.Ebx, said.Ecx, said.Edx])
    }

    /// Has the run end after the code's next instruction, from how it stood as it left.
    ///
    /// One that lets interrupts in keeps them off for one more instruction. A processor that is entered so,
    /// and is to tell of each instruction, tells of one before it did any, and would stay where it is for
    /// ever. So an interrupt may come that one instruction earlier here.
    fn tell_of_next(&self, stood: &WHV_VP_EXIT_CONTEXT) -> Result<()> {
        const KEPT_OFF: u16 = 1 << 12;
        // SAFETY: any bits are a value of the number.
        if unsafe { stood.ExecutionState.AsUINT16 } & KEPT_OFF != 0 {
            // The lowest bit is this one. Another keeps off what nothing else does.
            let kept = self.word(WHvRegisterInterruptState)?;
            self.set_word(WHvRegisterInterruptState, kept & !1)?;
        }
        if stood.Rflags & EACH == 0 {
            self.set_word(WHvX64RegisterRflags, stood.Rflags | EACH)?;
        }
        Ok(())
    }

    /// Has the run tell of instructions again if it does not, though it is to: an interrupt may give the processor
    /// to other code, which has flags of its own, and what comes back may have been put away without that one.
    ///
    /// Whoever handles an interrupt or a fault is left alone. It is on another stack, or further down on this one
    /// than the code that was told of.
    fn find_again(&mut self, stood: &WHV_VP_EXIT_CONTEXT) -> Result<()> {
        /// No stack of a kernel is longer.
        const LONGEST: u64 = 0x2_0000;
        if !self.steps || stood.Rflags & EACH != 0 {
            return Ok(());
        }
        let seen = self.seen.get();
        let stack = self.word(WHvX64RegisterRsp)?;
        if (seen..seen.saturating_add(LONGEST)).contains(&stack) {
            self.counts.lost += 1;
            self.set_word(WHvX64RegisterRflags, stood.Rflags | EACH)?;
        }
        Ok(())
    }

    /// Takes back what the code had for one instruction.
    fn close(&mut self) -> Result<()> {
        while let Some(page) = self.open.pop() {
            self.unmap(page, PAGE)?;
        }
        Ok(())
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
            if self.all || !self.looked_at.is_empty() {
                // What is done here for one instruction takes longer than the code's timer does, which would
                // interrupt it again and again before it did any. The next run has the time go on.
                // SAFETY: the call takes the handle, and the one processor is not running.
                check("WHvSuspendPartitionTime", unsafe {
                    WHvSuspendPartitionTime(self.partition.0)
                })?;
            }
            let at = context.VpContext.Rip;
            // The low four bits are the length of the instruction that left.
            let next = at.wrapping_add(u64::from(context.VpContext._bitfield & 0xF));
            let is_step = context.ExitReason == WHvRunVpExitReasonException
                // SAFETY: that is what the reason has.
                && unsafe { context.Anonymous.VpException.ExceptionType } == STEP;
            if !is_step {
                self.find_again(&context.VpContext)?;
            }
            match context.ExitReason {
                WHvRunVpExitReasonX64Cpuid => self.counts.cpuid += 1,
                WHvRunVpExitReasonMemoryAccess => self.counts.memory += 1,
                WHvRunVpExitReasonX64IoPortAccess => self.counts.ports += 1,
                WHvRunVpExitReasonX64MsrAccess => self.counts.registers += 1,
                _ => {}
            }
            // SAFETY: each arm reads the member of the union its exit reason fills, and any bits are a
            // value of the numbers in it.
            unsafe {
                match context.ExitReason {
                    WHvRunVpExitReasonX64Cpuid => {
                        let asked = &context.Anonymous.CpuidAccess;
                        let (leaf, subleaf) = (asked.Rax as u32, asked.Rcx as u32);
                        let mut values = match leaf {
                            // Its caches and how fast it is are the host's.
                            2 | 4 | 0x15 | 0x16 => host_cpuid(leaf, subleaf),
                            leaf if HYPERVISORS.contains(&leaf) => self.beyond(subleaf)?,
                            // What it can do is what the platform has registers for here, which it says
                            // itself. The host's own processor has more.
                            _ => [
                                asked.DefaultResultRax,
                                asked.DefaultResultRbx,
                                asked.DefaultResultRcx,
                                asked.DefaultResultRdx,
                            ]
                            .map(|word| word as u32),
                        };
                        // Its counter is the host's own, from another beginning, and the code never goes
                        // to another computer. So it runs as evenly as the host's, which the platform does
                        // not say.
                        const POWER: u32 = 0x8000_0007;
                        const EVEN: u32 = 1 << 8;
                        if leaf == POWER {
                            values[3] |= host_cpuid(leaf, subleaf)[3] & EVEN;
                        }
                        let on = self.word(WHvX64RegisterCr4)?;
                        let [eax, ebx, ecx, edx] = described(leaf, subleaf, values, on);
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
                        let (from, at) = (at, access.Gpa);
                        let page = at - at % PAGE;
                        let is_looked_at = match self.all {
                            true => page < self.pool.len(),
                            false => self.looked_at.contains(&page),
                        };
                        if is_looked_at && !self.open.contains(&page) {
                            // One that the pool never gave yet.
                            self.bring(page)?;
                            self.map(page, PAGE)?;
                            self.open.push(page);
                            self.tell_of_next(&context.VpContext)?;
                            let info = access.AccessInfo.AsUINT32;
                            return Ok(Left::Touch {
                                at,
                                write,
                                from,
                                runs: info & 3 == 2,
                                // The bit that says whether it is there.
                                address: (info & 1 << 3 != 0).then_some(access.Gva),
                            });
                        }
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
                    // Only a compartment that is watched leaves for one, and it is never the code's own.
                    WHvRunVpExitReasonException if is_step => {
                        // The code may have loaded flags of its own.
                        let flags = context.VpContext.Rflags;
                        self.close()?;
                        if !self.steps {
                            self.set_word(WHvX64RegisterRflags, flags & !EACH)?;
                            if self.all {
                                return Ok(Left::Step { at });
                            }
                            continue;
                        }
                        self.tell_of_next(&context.VpContext)?;
                        return Ok(Left::Step { at });
                    }
                    WHvRunVpExitReasonException => {
                        self.close()?;
                        let told = &context.Anonymous.VpException;
                        let fault = Fault {
                            vector: told.ExceptionType,
                            code: told.ErrorCode,
                            // Only a page fault is at an address.
                            address: match told.ExceptionType {
                                PAGE_FAULT => told.ExceptionParameter,
                                _ => 0,
                            },
                            at,
                        };
                        // The lowest bit says that it brings a code.
                        let has_code = told.ExceptionInfo.AsUINT32 & 1 != 0;
                        self.counts.faults += 1;
                        if !self.go_on_to(&fault, has_code)? {
                            return Ok(Left::Broken(NO_WAY.into()));
                        }
                        return Ok(Left::Fault(fault));
                    }
                    WHvRunVpExitReasonX64Halt => return Ok(Left::Halted),
                    WHvRunVpExitReasonCanceled => return Ok(Left::Interrupted),
                    WHvRunVpExitReasonUnrecoverableException => {
                        return Ok(Left::Broken(NO_WAY.into()))
                    }
                    other => {
                        return Ok(Left::Broken(format!("the host's platform says {other:#x}")))
                    }
                }
            }
        }
    }

    /// Has the processor go to the code's own handler of `fault`, as if nothing had been told. `false` when a
    /// processor stops for good instead. The platform would see to that itself, but not for a fault that
    /// was told of: it is as new to it as the first.
    fn go_on_to(&mut self, fault: &Fault, has_code: bool) -> Result<bool> {
        if fault.vector == PAGE_FAULT {
            self.set_word(WHvX64RegisterCr2, fault.address)?;
        }
        let stack = self.word(WHvX64RegisterRsp)?;
        let first = match self.sent.take() {
            Some(sent) if (sent.at, sent.stack) == (fault.at, stack) => {
                let way = self.way(sent.vector, stack)?;
                is_on_way(fault, &way).then_some(sent.vector)
            }
            _ => None,
        };
        let (vector, code) = match first.map_or(Then::Goes, |first| then(first, fault.vector)) {
            Then::Goes => (fault.vector, has_code.then_some(fault.code)),
            Then::Doubles => (DOUBLE_FAULT, Some(0)),
            Then::Stops => return Ok(false),
        };
        self.sent = Some(Sent {
            vector,
            at: fault.at,
            stack,
        });
        let mut waits = 1 | 3 << 1 | u64::from(vector) << 16;
        if let Some(code) = code {
            waits |= 1 << 4 | u64::from(code) << 32;
        }
        self.set_word(WHvRegisterPendingInterruption, waits)?;
        Ok(true)
    }

    /// The way to the handler of `vector` for code whose stack is at `stack`.
    fn way(&self, vector: u8, stack: u64) -> Result<Way> {
        let mut held: [Aligned; 4] =
            std::array::from_fn(|_| Aligned(WHV_REGISTER_VALUE::default()));
        let names = [
            WHvX64RegisterIdtr,
            WHvX64RegisterGdtr,
            WHvX64RegisterTr,
            WHvX64RegisterCs,
        ];
        for (name, held) in names.iter().zip(&mut held) {
            // SAFETY: one name and one value, as the call is told.
            check("WHvGetVirtualProcessorRegisters", unsafe {
                WHvGetVirtualProcessorRegisters(self.partition.0, 0, name, 1, &mut held.0)
            })?;
        }
        // SAFETY: the first two are tables and the others segments, and any bits are a value of either.
        let (gates, segments, task, code) = unsafe {
            (
                held[0].0.Table,
                held[1].0.Table,
                held[2].0.Segment,
                held[3].0.Segment,
            )
        };
        let gate = gates.Base.wrapping_add(u64::from(vector) * 16);
        // The gate may name one of seven stacks that the state segment has. Without one it is the same
        // stack, or the first of the state segment for a program's code.
        const FIRST: u64 = 4;
        const NAMED: u64 = 36;
        let named = self.held_at(gate).map_or(0, |gate| gate >> 32 & 7);
        let from = match named {
            0 if code.Selector & 3 == 0 => None,
            0 => Some(FIRST),
            named => Some(NAMED + (named - 1) * 8),
        };
        let stack = match from {
            Some(from) => self.held_at(task.Base.wrapping_add(from)).unwrap_or(0),
            None => stack,
        };
        Ok(Way {
            gate,
            segments: Table {
                base: segments.Base,
                limit: segments.Limit,
            },
            task: Table {
                base: task.Base,
                limit: task.Limit.min(u16::MAX.into()) as u16,
            },
            stack,
        })
    }

    /// The word at the code's address `at`. `None` where nothing is.
    fn held_at(&self, at: u64) -> Option<u64> {
        let mut word = [0; 8];
        // It may go from one page to the next.
        for (index, into) in word.iter_mut().enumerate() {
            let mut result = WHV_TRANSLATE_GVA_RESULT::default();
            let mut place = 0;
            // SAFETY: room for both answers.
            let code = unsafe {
                WHvTranslateGva(
                    self.partition.0,
                    0,
                    at.wrapping_add(index as u64),
                    WHvTranslateGvaFlagValidateRead | WHvTranslateGvaFlagPrivilegeExempt,
                    &mut result,
                    &mut place,
                )
            };
            if code < 0 || result.ResultCode != WHvTranslateGvaResultSuccess {
                return None;
            }
            let mut byte = [0];
            self.pool.commit(place, 1).ok()?;
            self.pool.read(place, &mut byte).ok()?;
            *into = byte[0];
        }
        Some(u64::from_le_bytes(word))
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
        self.sent = Some(Sent {
            vector: PROTECTION,
            at: self.word(WHvX64RegisterRip)?,
            stack: self.word(WHvX64RegisterRsp)?,
        });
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
        let stack = self.word(WHvX64RegisterRsp)?;
        self.seen.set(stack);
        Ok(Standing {
            at: self.word(WHvX64RegisterRip)?,
            stack,
            flags: self.word(WHvX64RegisterRflags)?,
            result: self.word(WHvX64RegisterRax)?,
            given: [
                self.word(WHvX64RegisterRcx)?,
                self.word(WHvX64RegisterRdx)?,
                self.word(WHvX64RegisterR8)?,
                self.word(WHvX64RegisterR9)?,
            ],
            kept: [
                self.word(WHvX64RegisterRbx)?,
                self.word(WHvX64RegisterRbp)?,
                self.word(WHvX64RegisterRsi)?,
                self.word(WHvX64RegisterRdi)?,
                self.word(WHvX64RegisterR12)?,
                self.word(WHvX64RegisterR13)?,
                self.word(WHvX64RegisterR14)?,
                self.word(WHvX64RegisterR15)?,
            ],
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
