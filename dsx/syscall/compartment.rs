//! A compartment: the place one guest process's code runs, the memory attached to it, and the
//! threads that run in it.
//!
//! The compartment holds no kernel and no part of the guest's system. It is an address space
//! that starts empty; the host attaches the process's memory to it at the addresses the guest's
//! kernel chose, and a thread runs the process's own code there until something needs the
//! kernel: a system call, a touch of memory that is not attached, a fault. Then the thread
//! leaves the compartment and [`Thread::run`] returns what happened.

use crate::extended::{self, Layout};
use crate::regions::{Owners, Regions, Table};
use crate::x86_64::{self, Reg, Value};
pub use dsx_memory::Access;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock};

#[cfg(windows)]
#[path = "compartment.mingw.rs"]
mod host;

/// How a `syscall` instruction leaves the compartment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyscallTrap {
    /// The processor takes the instruction and enters the two-instruction target in ring 0,
    /// whose `hlt` leaves the compartment. The thread returns through `sysretq`.
    Target,
    /// The instruction is left undefined, and the invalid opcode exception it raises leaves the
    /// compartment. The host steps over the instruction itself.
    Undefined,
}

/// Why a thread left its compartment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Exit {
    /// The code made a system call. Its number and arguments are in the thread's registers.
    Syscall,
    /// The code touched an address in a way the memory attached there does not allow, or where
    /// nothing is attached.
    Memory {
        address: u64,
        write: bool,
        execute: bool,
    },
    /// The processor raised an exception: a division by zero, an instruction it does not have,
    /// a breakpoint (the thread then stands behind it, as a handler finds it). The compartment
    /// has no handlers of its own, so every exception leaves it and the guest's kernel decides
    /// what the process gets for it.
    Fault { vector: u8 },
    /// The host asked the thread to stop running, with [`Compartment::stop`].
    Stopped,
    /// The compartment cannot run any further, for a reason the host's hypervisor gives as its
    /// own code: the processor's state is not one it can run, or the code did something a
    /// compartment has no answer to.
    Broken { reason: i32 },
}

/// A call to the host's hypervisor that failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Error {
    /// The name of the call.
    pub call: &'static str,
    /// The host's own error code.
    pub code: i32,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} failed with {:#010x}", self.call, self.code as u32)
    }
}

impl std::error::Error for Error {}

/// What the host says when it does not give a part of a file to attach.
impl From<std::io::Error> for Error {
    fn from(error: std::io::Error) -> Self {
        Self {
            call: "showing a part of a file",
            code: error.raw_os_error().unwrap_or(0),
        }
    }
}

/// What an attach fails with when the compartment has no room for one more region of the
/// process's addresses, until [`Compartment::vacate`] makes some.
const FULL: Error = Error {
    call: "making room for more of a process's addresses",
    code: 0,
};

/// The most regions a compartment has room for. A processor may have addresses for far more,
/// and the record of them is memory of every process.
const ROOM_MOST: usize = 4095;

/// How many regions this computer's compartments have room for: what the processor's own
/// addresses can tell apart, without the one the fixed pages are in.
fn room() -> usize {
    // Leaf 0x8000_0008 says in its low byte how many bits a physical address has.
    let bits = core::arch::x86_64::__cpuid(0x8000_0008).eax & 0xFF;
    let regions = 1usize << bits.clamp(36, 48).saturating_sub(30);
    (regions - 1).min(ROOM_MOST)
}

/// One guest process's isolation compartment.
pub struct Compartment {
    host: host::Compartment,
    // Which region of the process's addresses is where.
    regions: Mutex<Regions>,
    owners: Owners,
    trap: SyscallTrap,
    layout: Layout,
    // The parts the hypervisor keeps in a thread's extended state: the second word of the
    // area's header, which is the same for every thread.
    blank: OnceLock<Vec<u8>>,
    // The fixed pages, kept for as long as they are attached.
    fixed: Pages,
}

impl Compartment {
    /// Whether this computer can make compartments at all: its hypervisor is on and gives
    /// programs the interface.
    pub fn available() -> bool {
        host::available()
    }

    /// An empty compartment whose threads leave it at a `syscall` the way `trap` says.
    ///
    /// A host process holds one compartment at a time: each guest process is a host process
    /// of its own. Windows refuses memory for a second one in the same process (measured on
    /// Windows 11 build 26300: the first attach fails with 0xC0370008).
    pub fn new(trap: SyscallTrap) -> Result<Self, Error> {
        Self::with_room(trap, room())
    }

    /// A compartment with room for `regions` regions of 1 GiB at a time, which is no more than
    /// the computer's processors have addresses for.
    pub fn with_room(trap: SyscallTrap, regions: usize) -> Result<Self, Error> {
        let (regions, owners) = Regions::new(regions);
        let host = host::Compartment::new(trap)?;
        let mut fixed = Pages::new(x86_64::FIXED_LEN as usize);
        fixed.bytes_mut().copy_from_slice(&x86_64::fixed_pages());
        // SAFETY: `fixed` lives as long as the compartment, which detaches nothing before it
        // is dropped, and the drop order below releases the compartment first.
        unsafe {
            let start = fixed.bytes_mut().as_mut_ptr();
            let (tables, tables_len) = x86_64::TABLES;
            host.attach(
                tables,
                start.add(tables as usize),
                tables_len as usize,
                Access::READ_WRITE,
            )?;
            host.attach(
                x86_64::ENTRY_PAGE,
                start.add(x86_64::ENTRY_PAGE as usize),
                x86_64::PAGE as usize,
                Access::READ_EXECUTE,
            )?;
        }
        Ok(Compartment {
            host,
            regions: Mutex::new(regions),
            owners,
            trap,
            layout: Layout::of_this_processor(),
            blank: OnceLock::new(),
            fixed,
        })
    }

    /// Attaches `len` bytes of host memory at `guest`, for the code to use as `access` says.
    ///
    /// # Safety
    /// `memory` must be page aligned and stay valid until it is detached or the compartment is
    /// dropped. Code in the compartment reads and writes it at any time.
    pub unsafe fn attach(
        &self,
        guest: u64,
        memory: *mut u8,
        len: usize,
        access: Access,
    ) -> Result<(), Error> {
        debug_assert!(guest + len as u64 <= x86_64::USER_END);
        for (guest, offset, len) in pieces(guest, len) {
            let at = self.place(guest)?;
            self.host.attach(at, memory.add(offset), len, access)?;
        }
        Ok(())
    }

    /// Where `guest` is in the compartment, with a place given to its region if it has none.
    fn place(&self, guest: u64) -> Result<u64, Error> {
        let lead = |table: Table| -> Result<(), Error> {
            let (at, entry) = table.entry;
            // SAFETY: the table is a page that lives as long as the compartment. The entry is
            // inside the fixed pages, which only processors read besides.
            unsafe {
                let len = x86_64::PAGE as usize;
                self.host
                    .attach(table.at, table.memory, len, Access::READ_WRITE)?;
                let entry_at = self.fixed.bytes().as_ptr().add(at as usize) as *mut u64;
                AtomicU64::from_ptr(entry_at).store(entry, Ordering::SeqCst);
            }
            Ok(())
        };
        self.regions().place(&self.owners, guest, lead)?.ok_or(FULL)
    }

    fn regions(&self) -> MutexGuard<'_, Regions> {
        self.regions.lock().unwrap_or_else(|held| held.into_inner())
    }

    /// Detaches what is attached in `len` bytes from `guest`.
    pub fn detach(&self, guest: u64, len: usize) -> Result<(), Error> {
        for (guest, _, len) in pieces(guest, len) {
            let at = self.regions().find(guest);
            if let Some(at) = at {
                self.host.detach(at, len)?;
            }
        }
        Ok(())
    }

    /// Takes the room of the regions that begin at `regions` back, for others to have. Nothing
    /// is attached in them. Threads that run their code are taken out and go on, so that none
    /// still knows the way to a place that becomes another's.
    pub fn vacate(&self, regions: &[u64]) -> Result<(), Error> {
        let places = self.regions().close(regions);
        self.host.forget_ways()?;
        self.regions().release(places);
        Ok(())
    }

    /// Asks the thread in `place` (its [`Thread::place`]) to leave the compartment, from any
    /// host thread. If its code runs, [`Thread::run`] returns [`Exit::Stopped`] with the
    /// thread between two instructions, as it would stand before the next one. If the thread
    /// is outside the compartment, its next run returns that at once, so a stop is never
    /// lost; several asked before the thread is told count as one.
    ///
    /// A stop is for the thread that holds the place when it is asked. One asked of a thread
    /// that has ended is forgotten, and so is one for a place no thread ever held.
    pub fn stop(&self, place: usize) -> Result<(), Error> {
        self.host.stop(place)
    }

    /// The most threads a compartment runs at a time: the host's limit. A guest process with
    /// more threads than this cannot give each of them a place of its own.
    pub const MAX_THREADS: usize = host::MAX_THREADS as usize;

    /// A thread that starts at `entry` with its stack at `stack` and every other register its
    /// code sees at zero, the floating point and vector registers among them, whatever ran in
    /// its place before. It fails when the compartment already runs
    /// [`Compartment::MAX_THREADS`].
    pub fn thread(&self, entry: u64, stack: u64) -> Result<Thread<'_>, Error> {
        let host = self.host.thread()?;
        // A thread's area with nothing in it, as long as the hypervisor's own: the first
        // thread's, cleared. Every thread of the compartment has the same layout.
        let blank = match self.blank.get() {
            Some(blank) => blank,
            None => {
                let mut area = host.area()?;
                assert!(extended::clear(&mut area), "an area has its header");
                self.blank.get_or_init(|| area)
            }
        };
        let (_, held) = extended::header(blank).expect("an area has its header");
        let thread = Thread {
            host,
            layout: &self.layout,
            owners: &self.owners,
            features: held & extended::USER,
            trap: self.trap,
            in_target: false,
            stop_owed: false,
        };
        thread.host.set_area(blank).inspect_err(|_| {
            eprintln!(
                "the hypervisor refused a new thread's extended state: {}",
                extended::described(blank)
            );
        })?;
        let start = x86_64::user_start(
            entry,
            stack,
            self.trap == SyscallTrap::Target,
            thread.features,
        );
        let cleared: Vec<(Reg, Value)> = x86_64::FRAME
            .iter()
            .filter(|register| !start.iter().any(|(set, _)| set == *register))
            .map(|&register| (register, Value::Word(0)))
            .collect();
        thread.set(&start)?;
        thread.set(&cleared)?;
        Ok(thread)
    }
}

/// A thread of a guest process, which runs in the process's compartment.
pub struct Thread<'a> {
    host: host::Thread<'a>,
    layout: &'a Layout,
    owners: &'a Owners,
    // The parts of the extended state the thread's code may use: its XCR0.
    features: u64,
    trap: SyscallTrap,
    // The thread stands inside the system call target, in ring 0, with the caller's
    // instruction pointer in rcx and its flags in r11, as `syscall` left them.
    in_target: bool,
    // A stop took the thread out before the target's `hlt` did. The call was told first, and
    // the stop is told when the thread is run next.
    stop_owed: bool,
}

impl Thread<'_> {
    /// Where in its compartment the thread runs: a number below
    /// [`Compartment::MAX_THREADS`] that no other thread of the compartment has while this
    /// one exists. It is what [`Compartment::stop`] takes.
    pub fn place(&self) -> usize {
        self.host.place()
    }

    /// Runs the thread until it leaves the compartment, and says why it left.
    ///
    /// After [`Exit::Syscall`] the thread stands just behind the call: running it again
    /// continues the code, with whatever [`Thread::set`] put in its registers as the result.
    ///
    /// A stop can take the thread out inside the system call target, where it stands in
    /// ring 0 for two instructions. The thread is then where the call put it: behind the
    /// call, for [`Thread::frame`] and for the next run alike. If the target's first
    /// instruction had not run yet, the call itself is not told yet, so it is told first
    /// ([`Exit::Syscall`]) and the stop on the next run, before any more code runs.
    pub fn run(&mut self) -> Result<Exit, Error> {
        if self.stop_owed {
            self.stop_owed = false;
            return Ok(Exit::Stopped);
        }
        self.in_target = false;
        match self.host.run(self.owners)? {
            host::Left::Halted { at }
                if self.trap == SyscallTrap::Target && at == x86_64::SYSCALL_RETURN =>
            {
                self.in_target = true;
                Ok(Exit::Syscall)
            }
            host::Left::Halted { .. } => Ok(Exit::Fault { vector: 13 }),
            host::Left::Exception {
                vector: 6,
                at,
                instruction,
                ..
            } if self.trap == SyscallTrap::Undefined
                && instruction == x86_64::SYSCALL_INSTRUCTION =>
            {
                // The processor did not take the instruction, so the host does what it would
                // have done to the registers the kernel reads and steps over it. The resume
                // flag is the exception's, which the code never sees.
                let flags = self.get(&[Reg::Rflags])?[0] & !x86_64::RESUME_FLAG;
                let next = at + x86_64::SYSCALL_INSTRUCTION.len() as u64;
                self.set(&[
                    (Reg::Rcx, Value::Word(next)),
                    (Reg::R11, Value::Word(flags)),
                    (Reg::Rflags, Value::Word(flags)),
                    (Reg::Rip, Value::Word(next)),
                ])?;
                Ok(Exit::Syscall)
            }
            // A page fault: the process has no memory in the address's whole region, or ring 3
            // reached for ring 0's. The error code says what the code was doing.
            host::Left::Exception {
                vector: 14,
                code,
                address,
                ..
            } => Ok(Exit::Memory {
                address,
                write: code & 0x2 != 0,
                execute: code & 0x10 != 0,
            }),
            // The hypervisor leaves the thread at a breakpoint's instruction, where running it
            // again would only meet it again. The processor puts a handler behind it.
            host::Left::Exception {
                vector: 3,
                at,
                instruction,
                ..
            } => {
                let length = if instruction[0] == x86_64::BREAKPOINT {
                    1
                } else {
                    2
                };
                self.set(&[(Reg::Rip, Value::Word(at + length))])?;
                Ok(Exit::Fault { vector: 3 })
            }
            host::Left::Exception { vector, .. } => Ok(Exit::Fault { vector }),
            host::Left::Memory {
                address,
                write,
                execute,
            } => Ok(Exit::Memory {
                address,
                write,
                execute,
            }),
            host::Left::Stopped { at }
                if self.trap == SyscallTrap::Target && at == x86_64::SYSCALL_RETURN =>
            {
                self.in_target = true;
                Ok(Exit::Stopped)
            }
            host::Left::Stopped { at }
                if self.trap == SyscallTrap::Target && at == x86_64::SYSCALL_ENTRY =>
            {
                // What the `hlt` would have done: the thread stands behind it.
                self.set(&[(Reg::Rip, Value::Word(x86_64::SYSCALL_RETURN))])?;
                self.in_target = true;
                self.stop_owed = true;
                Ok(Exit::Syscall)
            }
            host::Left::Stopped { .. } => Ok(Exit::Stopped),
            host::Left::Broken { reason } => Ok(Exit::Broken { reason }),
        }
    }

    /// The values of `registers`, in their order.
    pub fn get(&self, registers: &[Reg]) -> Result<Vec<u64>, Error> {
        self.host.get(registers)
    }

    /// Sets each register to its value.
    pub fn set(&self, registers: &[(Reg, Value)]) -> Result<(), Error> {
        self.host.set(registers)
    }

    /// The parts of the extended state the thread's code may use, as the bits of XCR0: the
    /// ones among [`extended::USER`] that the host's hypervisor keeps for a thread.
    pub fn features(&self) -> u64 {
        self.features
    }

    /// The thread's extended state: its floating point and vector registers, as an XSAVE area
    /// in the standard form with the parts [`Thread::features`] names. It is what the kernel
    /// puts in a signal's frame and shows a debugger.
    pub fn extended(&self) -> Result<Vec<u8>, Error> {
        let area = self.host.area()?;
        Ok(self
            .layout
            .to_standard(&area, self.features)
            .expect("the hypervisor's area is a whole compacted one"))
    }

    /// Replaces the thread's extended state with a standard XSAVE area, as when a signal's
    /// handler returns. A part the area says holds no values becomes what a processor starts
    /// with.
    ///
    /// `false`, with the thread as it was, when the area is not one the thread can take. The
    /// area comes from the guest process's own memory, so that is the process's error and not
    /// the host's: the area is too short, it names a part outside [`Thread::features`], or it
    /// sets a bit of MXCSR the processor does not know.
    pub fn set_extended(&self, standard: &[u8]) -> Result<bool, Error> {
        let mut area = self.host.area()?;
        // The processor's own word for the bits of MXCSR it knows, beside MXCSR.
        let mxcsr_mask = u32::from_le_bytes(area[28..32].try_into().expect("four bytes"));
        if !self
            .layout
            .into_compacted(standard, self.features, mxcsr_mask, &mut area)
        {
            return Ok(false);
        }
        self.host.set_area(&area).inspect_err(|_| {
            // What a hypervisor takes differs between processors, and the error alone does
            // not say which part of the area it refused.
            eprintln!(
                "the hypervisor refused a thread's extended state: {}",
                extended::described(&area)
            );
        })?;
        Ok(true)
    }

    /// The thread's frame: the registers its code sees, in the order of [`x86_64::FRAME`], as
    /// they are for the code at the point it left the compartment.
    pub fn frame(&self) -> Result<[u64; x86_64::FRAME.len()], Error> {
        let mut frame = [0; x86_64::FRAME.len()];
        frame.copy_from_slice(&self.get(&x86_64::FRAME)?);
        if self.in_target {
            // `syscall` moved the caller's instruction pointer to rcx and its flags to r11.
            frame[x86_64::FRAME_RIP] = frame[1];
            frame[x86_64::FRAME_RFLAGS] = frame[11];
        }
        Ok(frame)
    }

    /// Makes the thread continue in user code with exactly this frame, wherever it stands.
    /// This is how the kernel starts a thread, returns from a signal handler, or resumes a
    /// thread with registers that a plain return from a system call cannot give (`sysretq`
    /// always overwrites rcx and r11).
    pub fn set_frame(&mut self, frame: &[u64; x86_64::FRAME.len()]) -> Result<(), Error> {
        let mut registers: Vec<(Reg, Value)> = x86_64::FRAME
            .iter()
            .zip(frame)
            .map(|(&register, &value)| (register, Value::Word(value)))
            .collect();
        // The thread may stand in the target, in ring 0: the user selectors take it out.
        registers.extend(
            x86_64::user_start(0, 0, self.trap == SyscallTrap::Target, self.features)
                .into_iter()
                .filter(|(register, _)| matches!(register, Reg::Cs | Reg::Ss)),
        );
        self.set(&registers)?;
        self.in_target = false;
        Ok(())
    }
}

/// The parts of `len` bytes at `guest` that are each in one region: where each begins, how far
/// into the bytes that is, and its length.
fn pieces(guest: u64, len: usize) -> impl Iterator<Item = (u64, usize, usize)> {
    let mut offset = 0;
    std::iter::from_fn(move || {
        let at = guest + offset as u64;
        let here = (len - offset).min((x86_64::REGION - at % x86_64::REGION) as usize);
        let piece = (offset < len).then_some((at, offset, here));
        offset += here;
        piece
    })
}

/// Page aligned host memory, zeroed, for attaching to a compartment.
pub struct Pages {
    start: *mut u8,
    layout: std::alloc::Layout,
}

impl Pages {
    /// `len` bytes, rounded up to whole pages.
    pub fn new(len: usize) -> Self {
        let page = x86_64::PAGE as usize;
        let len = len.div_ceil(page).max(1) * page;
        let layout = std::alloc::Layout::from_size_align(len, page).expect("a page aligned layout");
        // SAFETY: the layout has a size above zero.
        let start = unsafe { std::alloc::alloc_zeroed(layout) };
        if start.is_null() {
            std::alloc::handle_alloc_error(layout);
        }
        Pages { start, layout }
    }

    pub fn len(&self) -> usize {
        self.layout.size()
    }

    pub fn is_empty(&self) -> bool {
        false
    }

    pub fn bytes(&self) -> &[u8] {
        // SAFETY: the allocation is `len` bytes and initialised (zeroed).
        unsafe { std::slice::from_raw_parts(self.start, self.layout.size()) }
    }

    pub fn bytes_mut(&mut self) -> &mut [u8] {
        // SAFETY: as above, and `self` is borrowed for writing.
        unsafe { std::slice::from_raw_parts_mut(self.start, self.layout.size()) }
    }
}

impl Drop for Pages {
    fn drop(&mut self) {
        // SAFETY: `start` came from `alloc_zeroed` with this layout.
        unsafe { std::alloc::dealloc(self.start, self.layout) }
    }
}

// SAFETY: the memory is owned and has no thread affinity.
unsafe impl Send for Pages {}
// SAFETY: a shared reference only reads the memory, as a shared slice does.
unsafe impl Sync for Pages {}

#[cfg(windows)]
impl dsx_memory::Attach for Compartment {
    type Error = Error;

    unsafe fn attach(
        &self,
        guest: u64,
        memory: *mut u8,
        len: usize,
        access: Access,
    ) -> Result<(), Error> {
        // SAFETY: the caller's contract is this method's own.
        unsafe { Compartment::attach(self, guest, memory, len, access) }
    }

    fn detach(&self, guest: u64, len: usize) -> Result<(), Error> {
        Compartment::detach(self, guest, len)
    }

    fn is_full(error: &Error) -> bool {
        *error == FULL
    }

    fn vacate(&self, regions: &[u64]) -> Result<(), Error> {
        Compartment::vacate(self, regions)
    }
}
