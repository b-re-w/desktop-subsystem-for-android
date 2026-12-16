//! A compartment on Windows: a partition of the Windows Hypervisor Platform with nothing in it
//! but the memory attached to it, and virtual processors for the threads that run
//! ([`processors`]).
//!
//! A partition takes about 2 MiB of the computer's memory while it exists, and most processes
//! wait nearly all the time. So it can go while no thread uses it ([`Compartment::rest`]). What
//! is attached is remembered beside it, and the first thread that runs again makes another, to
//! which each piece of memory is attached when the code first reaches for it.

// The platform's constants keep the names its headers give them.
#![allow(non_upper_case_globals)]

#[path = "processors.mingw.rs"]
mod processors;

use super::{Error, SyscallTrap, Ways};
use crate::x86_64::{Reg, Value, TOP_TABLE};
use dsx_memory::Pool;
use processors::{Processor, Processors, Seat, Seats};
use std::collections::BTreeMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, RwLock, RwLockReadGuard};
use std::time::Duration;
use windows_sys::Win32::System::Hypervisor::*;
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleA, GetProcAddress};

fn check(call: &'static str, code: i32) -> Result<(), Error> {
    if code < 0 {
        Err(Error { call, code })
    } else {
        Ok(())
    }
}

pub fn available() -> bool {
    let mut present = 0i32;
    let mut written = 0u32;
    // SAFETY: the buffer is the four bytes the capability takes.
    let code = unsafe {
        WHvGetCapability(
            WHvCapabilityCodeHypervisorPresent,
            (&mut present as *mut i32).cast(),
            size_of::<i32>() as u32,
            &mut written,
        )
    };
    code >= 0 && present != 0
}

pub struct Compartment {
    trap: SyscallTrap,
    /// `None` while the compartment rests. Whoever uses the partition holds this for reading,
    /// also for as long as a thread's code runs.
    partition: RwLock<Option<Partition>>,
    /// Held by whoever makes the partition again. Without it a second one would wait to write
    /// until the first one's code leaves, and nobody could stop that code meanwhile.
    waking: Mutex<()>,
    /// Its view is there only while the partition is, if the memory attached is a pool's.
    pool: Option<Arc<Pool>>,
    /// The memory that is attached, by where it is in the compartment.
    regions: Mutex<BTreeMap<u64, Region>>,
    /// The page tables, which are folded while the compartment rests. Taken before the
    /// partition and the regions.
    ways: Mutex<Ways>,
    seats: Seats,
    /// How often the processors were told to forget the ways their page tables led.
    forgets: AtomicU64,
    /// Where the one who tells waits for the threads that were inside.
    followed: (Mutex<()>, Condvar),
}

/// Keeps the compartment from resting.
pub struct Awake<'a>(#[allow(dead_code)] RwLockReadGuard<'a, Option<Partition>>);

/// The hypervisor's part of a compartment.
struct Partition {
    handle: WHV_PARTITION_HANDLE,
    processors: Processors,
}

/// Host memory that is attached to a compartment.
struct Region {
    memory: *mut u8,
    len: u64,
    write: bool,
    /// Whether the partition has it already.
    there: bool,
}

// SAFETY: an address that only the hypervisor is given.
unsafe impl Send for Region {}

/// A processor while a thread uses it, and the partition with it.
struct Held<'a> {
    partition: RwLockReadGuard<'a, Option<Partition>>,
    index: u32,
    place: usize,
}

impl Held<'_> {
    fn partition(&self) -> &Partition {
        let partition = self.partition.as_ref();
        partition.expect("a thread on a processor has a partition")
    }

    fn processor(&self) -> &Processor {
        self.partition().processors.processor(self.index)
    }
}

impl Drop for Held<'_> {
    fn drop(&mut self) {
        self.partition().processors.rest(self.index, self.place);
    }
}

/// How many threads one compartment can have: the places a line of stops has marks for.
pub const MAX_THREADS: usize = crate::stop::PLACES;

const INVALID_OPCODE: u64 = 6;
/// The processor's exceptions, vectors 0 to 31, without the non-maskable interrupt (2).
const EXCEPTIONS: u64 = 0xFFFF_FFFB;
const E_NOTIMPL: i32 = 0x8000_4001u32 as i32;

impl Partition {
    fn new(trap: SyscallTrap) -> Result<Self, Error> {
        let mut handle: WHV_PARTITION_HANDLE = 0;
        // SAFETY: the calls take the handle and plain values that live across each call.
        unsafe {
            check("WHvCreatePartition", WHvCreatePartition(&mut handle))?;
            let made = Partition {
                handle,
                processors: Processors::new(handle),
            };
            made.property(WHvPartitionPropertyCodeProcessorCount, &processors::MOST)?;
            // Every exception leaves the compartment: there is no handler inside it. Bit 2 of
            // the extended exits asks for that, for the exceptions the bitmap names. The
            // invalid opcode exception must be among them when `syscall` is left undefined.
            let mut can_exit = 0u64;
            let mut written = 0u32;
            check(
                "WHvGetCapability",
                WHvGetCapability(
                    WHvCapabilityCodeExceptionExitBitmap,
                    (&mut can_exit as *mut u64).cast(),
                    size_of::<u64>() as u32,
                    &mut written,
                ),
            )?;
            let exceptions = can_exit & EXCEPTIONS;
            if trap == SyscallTrap::Undefined && exceptions & (1 << INVALID_OPCODE) == 0 {
                return Err(Error {
                    call: "WHvGetCapability",
                    code: E_NOTIMPL,
                });
            }
            // Bit 0 asks for `cpuid` to leave the compartment, so the code gets the host
            // processor's own answers rather than the hypervisor's.
            made.property(WHvPartitionPropertyCodeExtendedVmExits, &5u64)?;
            made.property(WHvPartitionPropertyCodeExceptionExitBitmap, &exceptions)?;
            check("WHvSetupPartition", WHvSetupPartition(handle))?;
            Ok(made)
        }
    }

    unsafe fn property<T>(
        &self,
        code: WHV_PARTITION_PROPERTY_CODE,
        value: &T,
    ) -> Result<(), Error> {
        check(
            "WHvSetPartitionProperty",
            WHvSetPartitionProperty(
                self.handle,
                code,
                (value as *const T).cast(),
                size_of::<T>() as u32,
            ),
        )
    }

    /// Attaches a region at `at`.
    fn map(&self, at: u64, region: &mut Region) -> Result<(), Error> {
        // What the code may do with each page is in the page tables.
        let mut flags = WHvMapGpaRangeFlagRead | WHvMapGpaRangeFlagExecute;
        if region.write {
            flags |= WHvMapGpaRangeFlagWrite;
        }
        // SAFETY: whoever attached the memory keeps it valid until it is detached.
        check("WHvMapGpaRange", unsafe {
            WHvMapGpaRange(
                self.handle,
                region.memory as *const c_void,
                at,
                region.len,
                flags,
            )
        })?;
        region.there = true;
        Ok(())
    }
}

impl Drop for Partition {
    fn drop(&mut self) {
        // SAFETY: the handle is this partition's own and is not used again.
        unsafe {
            WHvDeletePartition(self.handle);
        }
    }
}

impl Compartment {
    pub fn new(trap: SyscallTrap, pool: Option<Arc<Pool>>, ways: Ways) -> Result<Self, Error> {
        Ok(Compartment {
            trap,
            pool,
            partition: RwLock::new(Some(Partition::new(trap)?)),
            waking: Mutex::default(),
            regions: Mutex::default(),
            ways: Mutex::new(ways),
            seats: Seats::default(),
            forgets: AtomicU64::new(0),
            followed: (Mutex::new(()), Condvar::new()),
        })
    }

    /// The partition, or `None` while the compartment rests.
    fn partition(&self) -> RwLockReadGuard<'_, Option<Partition>> {
        self.partition
            .read()
            .unwrap_or_else(|held| held.into_inner())
    }

    /// The partition, made again if the compartment rested.
    fn standing(&self) -> Result<RwLockReadGuard<'_, Option<Partition>>, Error> {
        loop {
            let held = self.partition();
            if held.is_some() {
                return Ok(held);
            }
            drop(held);
            let _waking = self.waking.lock().unwrap_or_else(|held| held.into_inner());
            if self.rests() {
                if let Some(pool) = &self.pool {
                    pool.come_back()?;
                }
                drop(self.ways());
                let made = Partition::new(self.trap)?;
                *(self.partition.write()).unwrap_or_else(|held| held.into_inner()) = Some(made);
            }
        }
    }

    /// The page tables, unfolded if the compartment rested since they were last used. No
    /// partition has them while they are folded: the next one is given where they are now.
    pub fn ways(&self) -> MutexGuard<'_, Ways> {
        let mut ways = self.ways.lock().unwrap_or_else(|held| held.into_inner());
        ways.tables.unfold(|at, memory| {
            if let Some(region) = self.regions().get_mut(&at) {
                region.memory = memory;
            }
        });
        ways
    }

    /// Taken after the partition, never before it.
    fn regions(&self) -> MutexGuard<'_, BTreeMap<u64, Region>> {
        self.regions.lock().unwrap_or_else(|held| held.into_inner())
    }

    pub fn rest(&self, quiet: Duration) -> Result<bool, Error> {
        let Ok(mut ways) = self.ways.try_lock() else {
            return Ok(false);
        };
        let Ok(mut held) = self.partition.try_write() else {
            return Ok(false);
        };
        let Some(partition) = held.as_ref() else {
            return Ok(false);
        };
        if !partition.processors.unused_for(quiet) {
            return Ok(false);
        }
        partition.processors.clear(&self.seats)?;
        for region in self.regions().values_mut() {
            region.there = false;
        }
        *held = None;
        ways.tables.fold();
        if let Some(pool) = &self.pool {
            // SAFETY: no partition has its pages, and whoever else reaches them holds the
            // partition for reading ([`Compartment::awake`]), which nobody does now.
            unsafe { pool.leave() }?;
        }
        Ok(true)
    }

    pub fn awake(&self) -> Result<Awake<'_>, Error> {
        Ok(Awake(self.standing()?))
    }

    pub fn rests(&self) -> bool {
        self.partition().is_none()
    }

    /// # Safety
    /// The `len` bytes at `memory` stay valid until they are detached.
    pub unsafe fn attach(
        &self,
        at: u64,
        memory: *mut u8,
        len: usize,
        write: bool,
    ) -> Result<(), Error> {
        let mut region = Region {
            memory,
            len: len as u64,
            write,
            there: false,
        };
        let partition = self.partition();
        let mut regions = self.regions();
        if let Some(partition) = &*partition {
            partition.map(at, &mut region)?;
        }
        regions.insert(at, region);
        Ok(())
    }

    /// Attaches the region `at` is in, if the partition does not have it yet. `None` when there
    /// is no such region, and `false` when the partition has it.
    fn attach_late(&self, partition: &Partition, at: u64) -> Result<Option<bool>, Error> {
        let mut regions = self.regions();
        let Some((&start, region)) = regions.range_mut(..=at).next_back() else {
            return Ok(None);
        };
        if at - start >= region.len {
            return Ok(None);
        }
        if region.there {
            return Ok(Some(false));
        }
        partition.map(start, region)?;
        Ok(Some(true))
    }

    /// Has the hypervisor take up pages the code was just given, in one call. Otherwise it does
    /// so for each page when the code first touches it, which takes about 12 us a page; here it
    /// takes less than 1 us (measured on Windows 11 build 26300).
    ///
    /// Pages the host wrote to its disk are left for the code's touch: it may never come.
    /// That touch settles whatever is left out here, so a failure of the call changes nothing.
    pub fn fill(&self, at: u64, len: u64, write: bool) {
        const AVOID_HARD_FAULTS: u32 = 1 << 1;
        static ADVISE: OnceLock<Option<Advise>> = OnceLock::new();
        let advise = ADVISE.get_or_init(|| {
            let found = platform_call("WHvAdviseGpaRange\0").ok()?;
            // SAFETY: the call has this signature in the platform's header.
            Some(unsafe {
                std::mem::transmute::<unsafe extern "system" fn() -> isize, Advise>(found)
            })
        });
        let Some(advise) = advise else { return };
        let partition = self.partition();
        let Some(partition) = &*partition else { return };
        let range = WHV_MEMORY_RANGE_ENTRY {
            GuestAddress: at,
            SizeInBytes: len,
        };
        let how = WHV_ADVISE_GPA_RANGE_POPULATE {
            Flags: WHV_ADVISE_GPA_RANGE_POPULATE_FLAGS {
                AsUINT32: AVOID_HARD_FAULTS,
            },
            AccessType: if write {
                WHvMemoryAccessWrite
            } else {
                WHvMemoryAccessRead
            },
        };
        // SAFETY: the range and the buffer live across the call, which takes their sizes.
        unsafe {
            advise(
                partition.handle,
                &range,
                1,
                WHvAdviseGpaRangeCodePopulate,
                (&how as *const WHV_ADVISE_GPA_RANGE_POPULATE).cast(),
                size_of::<WHV_ADVISE_GPA_RANGE_POPULATE>() as u32,
            );
        }
    }

    pub fn detach(&self, at: u64, len: u64) -> Result<(), Error> {
        let partition = self.partition();
        let region = self.regions().remove(&at);
        match &*partition {
            // SAFETY: the call takes plain values.
            Some(partition) if region.is_some_and(|region| region.there) => {
                check("WHvUnmapGpaRange", unsafe {
                    WHvUnmapGpaRange(partition.handle, at, len)
                })
            }
            _ => Ok(()),
        }
    }

    pub fn thread(&self) -> Result<Thread<'_>, Error> {
        Ok(Thread {
            compartment: self,
            seat: self.seats.seat()?,
        })
    }

    /// How many processors the compartment has.
    pub fn processors(&self) -> usize {
        let partition = self.partition();
        partition.as_ref().map_or(0, |one| one.processors.made())
    }

    pub fn stop(&self, place: usize) -> Result<(), Error> {
        let partition = self.partition();
        let Some(seat) = self.seats.at(place) else {
            return Ok(());
        };
        match (seat.ask_stop(), &*partition) {
            (Some(index), Some(partition)) => partition.processors.cancel(index),
            _ => Ok(()),
        }
    }

    /// Returns once no processor of the compartment remembers where its page tables led
    /// before this call. A thread that runs its code leaves for it and goes on by itself.
    pub fn forget_ways(&self) -> Result<(), Error> {
        let told = self.forgets.fetch_add(1, Ordering::SeqCst) + 1;
        let partition = self.partition();
        // The processors that a resting compartment gets next have nothing to forget.
        let Some(partition) = &*partition else {
            return Ok(());
        };
        let processors = &partition.processors;
        // A thread says it is inside before it looks for a telling, so one that is not seen
        // inside here follows this one before its code runs again.
        for (index, one) in (0..).zip(processors.all()) {
            if one.behind(told) {
                processors.cancel(index)?;
            }
        }
        let (lock, left) = &self.followed;
        let mut held = lock.lock().unwrap_or_else(|held| held.into_inner());
        while processors.all().any(|one| one.behind(told)) {
            held = left.wait(held).unwrap_or_else(|held| held.into_inner());
        }
        Ok(())
    }

    /// Tells the one who waits in [`Compartment::forget_ways`] that a thread moved.
    fn moved(&self) {
        let (lock, left) = &self.followed;
        drop(lock.lock().unwrap_or_else(|held| held.into_inner()));
        left.notify_all();
    }
}

pub struct Thread<'a> {
    compartment: &'a Compartment,
    /// Where the thread stands: on a processor, or beside them all with its registers kept.
    seat: Arc<Seat>,
}

pub enum Left {
    Halted {
        at: u64,
    },
    Exception {
        vector: u8,
        at: u64,
        instruction: [u8; 2],
        code: u32,
        address: u64,
    },
    /// The page tables led to `at`, where the host has no memory.
    Memory {
        at: u64,
        reason: i32,
    },
    Stopped {
        at: u64,
    },
    Broken {
        reason: i32,
    },
}

fn name(register: Reg) -> WHV_REGISTER_NAME {
    match register {
        Reg::Rax => WHvX64RegisterRax,
        Reg::Rcx => WHvX64RegisterRcx,
        Reg::Rdx => WHvX64RegisterRdx,
        Reg::Rbx => WHvX64RegisterRbx,
        Reg::Rsp => WHvX64RegisterRsp,
        Reg::Rbp => WHvX64RegisterRbp,
        Reg::Rsi => WHvX64RegisterRsi,
        Reg::Rdi => WHvX64RegisterRdi,
        Reg::R8 => WHvX64RegisterR8,
        Reg::R9 => WHvX64RegisterR9,
        Reg::R10 => WHvX64RegisterR10,
        Reg::R11 => WHvX64RegisterR11,
        Reg::R12 => WHvX64RegisterR12,
        Reg::R13 => WHvX64RegisterR13,
        Reg::R14 => WHvX64RegisterR14,
        Reg::R15 => WHvX64RegisterR15,
        Reg::Rip => WHvX64RegisterRip,
        Reg::Rflags => WHvX64RegisterRflags,
        Reg::Cr0 => WHvX64RegisterCr0,
        Reg::Cr3 => WHvX64RegisterCr3,
        Reg::Cr4 => WHvX64RegisterCr4,
        Reg::Efer => WHvX64RegisterEfer,
        Reg::Star => WHvX64RegisterStar,
        Reg::Lstar => WHvX64RegisterLstar,
        Reg::Sfmask => WHvX64RegisterSfmask,
        Reg::Cs => WHvX64RegisterCs,
        Reg::Ss => WHvX64RegisterSs,
        // The hypervisor keeps a base inside its segment register.
        Reg::FsBase => WHvX64RegisterFs,
        Reg::GsBase => WHvX64RegisterGs,
        Reg::Xcr0 => WHvX64RegisterXCr0,
    }
}

fn is_base(register: Reg) -> bool {
    matches!(register, Reg::FsBase | Reg::GsBase)
}

/// What FS and GS hold beside their base: no selector, and a data segment's attributes, as
/// 64-bit user code has them. Only the base means anything to 64-bit code.
const BASE_ATTRIBUTES: u16 = 0xC0F3;

/// The most registers one call reads or writes.
const MOST: usize = 32;

/// The values of one call. The hypervisor's library reads and writes them as 16-byte aligned
/// data, which the type's own alignment (8) does not promise: without this an optimised build
/// faults inside the call whenever the array lands on an odd multiple of 8.
#[repr(C, align(16))]
struct Values([WHV_REGISTER_VALUE; MOST]);

impl Values {
    fn new() -> Self {
        Values([WHV_REGISTER_VALUE::default(); MOST])
    }
}

impl Thread<'_> {
    pub fn place(&self) -> usize {
        self.seat.place()
    }

    /// Puts the thread on a processor until the result goes.
    fn sit(&self) -> Result<Held<'_>, Error> {
        let compartment = self.compartment;
        let partition = compartment.standing()?;
        let one = partition.as_ref().expect("it stands");
        let index = one.processors.take(&compartment.seats, &self.seat)?;
        Ok(Held {
            partition,
            index,
            place: self.seat.place(),
        })
    }

    /// Runs the thread's code until it leaves the compartment for a reason of its own.
    pub fn run(&mut self) -> Result<Left, Error> {
        let compartment = self.compartment;
        let held = self.sit()?;
        let processor = held.processor();
        processor.inside.store(true, Ordering::SeqCst);
        let left = self.run_inside(&held);
        processor.inside.store(false, Ordering::SeqCst);
        if compartment.forgets.load(Ordering::SeqCst) != processor.forgot.load(Ordering::Relaxed) {
            compartment.moved();
        }
        left
    }

    /// Has the processor follow the last telling to forget where the page tables led, if it
    /// has not yet.
    fn follow(&self, held: &Held) -> Result<(), Error> {
        let processor = held.processor();
        let told = self.compartment.forgets.load(Ordering::SeqCst);
        if processor.outdated.load(Ordering::Relaxed)
            || processor.forgot.load(Ordering::Relaxed) != told
        {
            // Giving a processor its top table is what makes it forget, as on real hardware.
            self.set_on(held, &[(Reg::Cr3, Value::Word(TOP_TABLE))])?;
            processor.outdated.store(false, Ordering::Relaxed);
            processor.forgot.store(told, Ordering::SeqCst);
            self.compartment.moved();
        }
        Ok(())
    }

    fn run_inside(&self, held: &Held) -> Result<Left, Error> {
        let mut context = WHV_RUN_VP_EXIT_CONTEXT::default();
        let mut tried = None;
        loop {
            self.follow(held)?;
            // The cancel of a stop asked before the thread came to this processor is on
            // another one. That of a stop asked from here on is on this one.
            if self.seat.take_stop() {
                let at = self.get_on(held, &[Reg::Rip])?[0];
                return Ok(Left::Stopped { at });
            }
            // SAFETY: the buffer is the exit context the call fills, of the size given.
            check("WHvRunVirtualProcessor", unsafe {
                WHvRunVirtualProcessor(
                    held.partition().handle,
                    held.index,
                    (&mut context as *mut WHV_RUN_VP_EXIT_CONTEXT).cast(),
                    size_of::<WHV_RUN_VP_EXIT_CONTEXT>() as u32,
                )
            })?;
            if context.ExitReason == WHvRunVpExitReasonX64Cpuid {
                // SAFETY: a `cpuid` exit fills the CPUID member of the union.
                let asked = unsafe { &context.Anonymous.CpuidAccess };
                let (leaf, subleaf) = (asked.Rax as u32, asked.Rcx as u32);
                self.answer_cpuid(held, leaf, subleaf, &context.VpContext)?;
                continue;
            }
            if context.ExitReason == WHvRunVpExitReasonMemoryAccess {
                // SAFETY: a memory access's exit fills this member of the union.
                let at = unsafe { context.Anonymous.MemoryAccess.Gpa };
                match self.compartment.attach_late(held.partition(), at)? {
                    Some(true) => continue,
                    // Another thread may have attached it since this one left. If not, the
                    // code leaves again for the same address.
                    Some(false) if tried.replace(at) != Some(at) => continue,
                    _ => {}
                }
            }
            // A cancel without its mark was for a thread that was on this processor before, or
            // is the second of two that one stop already answered: the code runs on.
            if context.ExitReason != WHvRunVpExitReasonCanceled || self.seat.take_stop() {
                break;
            }
        }
        let at = context.VpContext.Rip;
        if context.ExitReason == WHvRunVpExitReasonException {
            // SAFETY: an exception's exit fills this member of the union.
            let exception = unsafe { &context.Anonymous.VpException };
            // A page fault on an entry that is there. The tables may allow more by now than the
            // processor remembers, and an exception that leaves the compartment does not have
            // it look again.
            let outdated = exception.ExceptionType == 14 && exception.ErrorCode & 1 != 0;
            let processor = held.processor();
            processor.outdated.store(outdated, Ordering::Relaxed);
        }
        // SAFETY: each arm reads the member of the union its exit reason fills.
        Ok(unsafe {
            match context.ExitReason {
                WHvRunVpExitReasonX64Halt => Left::Halted { at },
                WHvRunVpExitReasonException => {
                    let exception = &context.Anonymous.VpException;
                    Left::Exception {
                        vector: exception.ExceptionType,
                        at,
                        instruction: [exception.InstructionBytes[0], exception.InstructionBytes[1]],
                        code: exception.ErrorCode,
                        address: exception.ExceptionParameter,
                    }
                }
                WHvRunVpExitReasonMemoryAccess => {
                    // The page tables lead to a page the host has nothing for (any more). The
                    // code's own address is known on Intel's processors only.
                    Left::Memory {
                        at: context.Anonymous.MemoryAccess.Gpa,
                        reason: context.ExitReason,
                    }
                }
                WHvRunVpExitReasonCanceled => Left::Stopped { at },
                reason => Left::Broken { reason },
            }
        })
    }

    /// Answers the code's `cpuid` with what this host processor tells a host program, and
    /// moves the code past the instruction. The thread that runs the code is the one asking,
    /// so the values that differ from processor to processor are those of the processor the
    /// code runs on.
    fn answer_cpuid(
        &self,
        held: &Held,
        leaf: u32,
        subleaf: u32,
        at: &WHV_VP_EXIT_CONTEXT,
    ) -> Result<(), Error> {
        let host = core::arch::x86_64::__cpuid_count(leaf, subleaf);
        // The low four bits are the length of the instruction that left.
        let length = u64::from(at._bitfield & 0xF);
        self.set_on(
            held,
            &[
                (Reg::Rax, Value::Word(host.eax.into())),
                (Reg::Rbx, Value::Word(host.ebx.into())),
                (Reg::Rcx, Value::Word(host.ecx.into())),
                (Reg::Rdx, Value::Word(host.edx.into())),
                (Reg::Rip, Value::Word(at.Rip + length)),
            ],
        )
    }

    pub fn get(&self, registers: &[Reg]) -> Result<Vec<u64>, Error> {
        self.get_on(&self.sit()?, registers)
    }

    pub fn set(&self, registers: &[(Reg, Value)]) -> Result<(), Error> {
        self.set_on(&self.sit()?, registers)
    }

    fn get_on(&self, held: &Held, registers: &[Reg]) -> Result<Vec<u64>, Error> {
        assert!(registers.len() <= MOST);
        let mut names = [0 as WHV_REGISTER_NAME; MOST];
        for (slot, register) in names.iter_mut().zip(registers) {
            *slot = name(*register);
        }
        let mut values = Values::new();
        // SAFETY: both arrays hold at least `registers.len()` entries.
        check("WHvGetVirtualProcessorRegisters", unsafe {
            WHvGetVirtualProcessorRegisters(
                held.partition().handle,
                held.index,
                names.as_ptr(),
                registers.len() as u32,
                values.0.as_mut_ptr(),
            )
        })?;
        // SAFETY: a base is read from the segment register it is part of; the general, control
        // and model specific registers are 64-bit values.
        Ok(values.0[..registers.len()]
            .iter()
            .zip(registers)
            .map(|(value, register)| unsafe {
                if is_base(*register) {
                    value.Segment.Base
                } else {
                    value.Reg64
                }
            })
            .collect())
    }

    fn set_on(&self, held: &Held, registers: &[(Reg, Value)]) -> Result<(), Error> {
        assert!(registers.len() <= MOST);
        let mut names = [0 as WHV_REGISTER_NAME; MOST];
        let mut values = Values::new();
        for (at, (register, value)) in registers.iter().enumerate() {
            names[at] = name(*register);
            match value {
                Value::Word(base) if is_base(*register) => {
                    let mut held = WHV_X64_SEGMENT_REGISTER {
                        Base: *base,
                        Limit: 0xFFFF_FFFF,
                        Selector: 0,
                        ..Default::default()
                    };
                    held.Anonymous.Attributes = BASE_ATTRIBUTES;
                    values.0[at].Segment = held;
                }
                Value::Word(word) => values.0[at].Reg64 = *word,
                Value::Segment(segment) => {
                    let mut held = WHV_X64_SEGMENT_REGISTER {
                        Base: 0,
                        Limit: 0xFFFF_FFFF,
                        Selector: segment.selector,
                        ..Default::default()
                    };
                    held.Anonymous.Attributes = segment.attributes;
                    values.0[at].Segment = held;
                }
            }
        }
        // SAFETY: both arrays hold at least `registers.len()` entries.
        check("WHvSetVirtualProcessorRegisters", unsafe {
            WHvSetVirtualProcessorRegisters(
                held.partition().handle,
                held.index,
                names.as_ptr(),
                registers.len() as u32,
                values.0.as_ptr(),
            )
        })
    }
}

/// The hypervisor platform's call `name` (a C string), found when it is used.
///
/// The two calls for the XSAVE area are not imported like the rest: the hypervisor platform
/// of a computer with another kind of processor does not have them, and a program that
/// imports a call its library lacks does not start at all, even to say that it cannot run.
fn platform_call(name: &'static str) -> Result<unsafe extern "system" fn() -> isize, Error> {
    // SAFETY: both names end in a zero byte; the library is loaded, since this program
    // imports its other calls.
    let found = unsafe {
        GetProcAddress(
            GetModuleHandleA(c"WinHvPlatform.dll".as_ptr().cast()),
            name.as_ptr(),
        )
    };
    found.ok_or(Error {
        call: name.trim_end_matches('\0'),
        code: NO_SUCH_CALL,
    })
}

/// `ERROR_PROC_NOT_FOUND` as a result code.
const NO_SUCH_CALL: i32 = 0x8007_007Fu32 as i32;

type Advise = unsafe extern "system" fn(
    WHV_PARTITION_HANDLE,
    *const WHV_MEMORY_RANGE_ENTRY,
    u32,
    WHV_ADVISE_GPA_RANGE_CODE,
    *const c_void,
    u32,
) -> windows_sys::core::HRESULT;
type GetArea = unsafe extern "system" fn(
    WHV_PARTITION_HANDLE,
    u32,
    *mut c_void,
    u32,
    *mut u32,
) -> windows_sys::core::HRESULT;
type SetArea = unsafe extern "system" fn(
    WHV_PARTITION_HANDLE,
    u32,
    *const c_void,
    u32,
) -> windows_sys::core::HRESULT;

impl Thread<'_> {
    /// The thread's XSAVE area, in the compacted form.
    pub fn area(&self) -> Result<Vec<u8>, Error> {
        let held = self.sit()?;
        area(held.partition().handle, held.index)
    }

    /// Replaces the thread's XSAVE area with one in the compacted form.
    pub fn set_area(&self, area: &[u8]) -> Result<(), Error> {
        let held = self.sit()?;
        set_area(held.partition().handle, held.index, area)
    }
}

fn area(partition: WHV_PARTITION_HANDLE, index: u32) -> Result<Vec<u8>, Error> {
    // Longer than any processor's area: the largest, with AVX-512 and the tile registers,
    // is below 12 KiB.
    let mut area = vec![0u8; 16384];
    let mut written = 0u32;
    let call = platform_call("WHvGetVirtualProcessorXsaveState\0")?;
    // SAFETY: this is the signature the platform documents for the call.
    let call: GetArea = unsafe { std::mem::transmute(call) };
    // SAFETY: the buffer is as long as the call is told.
    check("WHvGetVirtualProcessorXsaveState", unsafe {
        call(
            partition,
            index,
            area.as_mut_ptr().cast(),
            area.len() as u32,
            &mut written,
        )
    })?;
    area.truncate(written as usize);
    Ok(area)
}

fn set_area(partition: WHV_PARTITION_HANDLE, index: u32, area: &[u8]) -> Result<(), Error> {
    let call = platform_call("WHvSetVirtualProcessorXsaveState\0")?;
    // SAFETY: this is the signature the platform documents for the call.
    let call: SetArea = unsafe { std::mem::transmute(call) };
    // SAFETY: the buffer is as long as the call is told.
    check("WHvSetVirtualProcessorXsaveState", unsafe {
        call(partition, index, area.as_ptr().cast(), area.len() as u32)
    })
}

impl Drop for Thread<'_> {
    fn drop(&mut self) {
        let partition = self.compartment.partition();
        let processors = partition.as_ref().map(|one| &one.processors);
        self.compartment.seats.leave(&self.seat, processors);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Access, Exit, Pages};

    impl Thread<'_> {
        /// How often the thread stopped because the hypervisor had no page for what its code
        /// touched, whether the hypervisor then found the page or the host was told.
        fn pages_missed(&self) -> u64 {
            let mut counters = WHV_PROCESSOR_INTERCEPT_COUNTERS::default();
            let mut written = 0u32;
            let held = self.sit().unwrap();
            // SAFETY: the buffer is the structure this set of counters fills.
            let code = unsafe {
                WHvGetVirtualProcessorCounters(
                    held.partition().handle,
                    held.index,
                    WHvProcessorCounterSetIntercepts,
                    (&mut counters as *mut WHV_PROCESSOR_INTERCEPT_COUNTERS).cast(),
                    size_of::<WHV_PROCESSOR_INTERCEPT_COUNTERS>() as u32,
                    &mut written,
                )
            };
            assert!(code >= 0, "counters: {code:#x}");
            counters.NestedPageFaultIntercepts.Count
        }
    }

    #[test]
    fn fr48_attached_pages_are_ready_before_the_code_touches_them() {
        const CODE_AT: u64 = 0x40_0000;
        const DATA_AT: u64 = 0x60_0000;
        const PAGES: u64 = 16;
        // again: or byte [rsi], 1; add rsi, 0x1000; dec ecx; jnz again; syscall
        const TOUCHES: &[u8] = &[
            0x80, 0x0E, 0x01, 0x48, 0x81, 0xC6, 0, 0x10, 0, 0, 0xFF, 0xC9, 0x75, 0xF2, 0x0F, 0x05,
        ];
        if !available() {
            eprintln!("skipped: this computer's hypervisor is off");
            return;
        }
        let compartment = crate::Compartment::new(SyscallTrap::Target).unwrap();
        let mut text = Pages::new(TOUCHES.len());
        text.bytes_mut()[..TOUCHES.len()].copy_from_slice(TOUCHES);
        let mut data = Pages::new((PAGES << 12) as usize);
        // The host has every page in its memory, as it does when a kernel maps one.
        data.bytes_mut().fill(2);
        let mut thread = compartment.thread(CODE_AT, DATA_AT).unwrap();
        // SAFETY: both allocations outlive the thread's last run.
        unsafe {
            for (at, pages, access) in [
                (CODE_AT, &mut text, Access::READ_EXECUTE),
                (DATA_AT, &mut data, Access::READ_WRITE),
            ] {
                let len = pages.len();
                compartment
                    .attach(at, pages.bytes_mut().as_mut_ptr(), len, access)
                    .unwrap();
            }
        }
        let mut missed = [0; 2];
        for missed in &mut missed {
            thread
                .set(&[
                    (Reg::Rip, Value::Word(CODE_AT)),
                    (Reg::Rsi, Value::Word(DATA_AT)),
                    (Reg::Rcx, Value::Word(PAGES)),
                ])
                .unwrap();
            let before = thread.host.pages_missed();
            assert_eq!(thread.run().unwrap(), Exit::Syscall);
            *missed = thread.host.pages_missed() - before;
        }
        assert!(missed[0] < PAGES, "missed {missed:?}");
    }
}
