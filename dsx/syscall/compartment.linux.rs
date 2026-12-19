//! A compartment on Linux: a virtual machine of KVM with nothing in it but the memory attached
//! to it, the pages a processor needs to deliver an exception, and virtual processors for the
//! threads that run. What a partition and its processors are for, and when they come and go,
//! is the same on every host ([`crate::partition`]); this file holds KVM's calls.
//!
//! The attached memory is this process's own: KVM is told where it is
//! (`KVM_SET_USER_MEMORY_REGION`) and takes each page from the process's page tables when the
//! code first touches it, so a page the code never touches costs nothing.
//!
//! KVM does not take a processor's exceptions out of the compartment before the processor sees
//! them, as the Windows Hypervisor Platform does. So the processor delivers each one itself,
//! through a table of gates that leads every vector to a `hlt` of its own
//! ([`x86_64::exception_pages`]), and the `hlt` leaves the compartment. The frame the processor
//! pushed says what happened, and the thread is put back where its user code stood.

use crate::compartment::host_cpuid;
use crate::extended::Layout;
use crate::partition::{self, Left, Ran};
use crate::x86_64::{self, Reg, Segment, Value};
use crate::{Error, SyscallTrap};
use std::collections::HashMap;

use std::os::fd::RawFd;
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::{Mutex, OnceLock};

// The calls, as `linux/kvm.h` numbers them.
const KVM_GET_API_VERSION: u64 = 0xAE00;
const KVM_CREATE_VM: u64 = 0xAE01;
const KVM_CHECK_EXTENSION: u64 = 0xAE03;
const KVM_GET_VCPU_MMAP_SIZE: u64 = 0xAE04;
const KVM_GET_SUPPORTED_CPUID: u64 = 0xC008_AE05;
const KVM_CREATE_VCPU: u64 = 0xAE41;
const KVM_SET_USER_MEMORY_REGION: u64 = 0x4020_AE46;
const KVM_RUN: u64 = 0xAE80;
const KVM_GET_REGS: u64 = 0x8090_AE81;
const KVM_SET_REGS: u64 = 0x4090_AE82;
const KVM_GET_SREGS: u64 = 0x8138_AE83;
const KVM_SET_SREGS: u64 = 0x4138_AE84;
const KVM_TRANSLATE: u64 = 0xC018_AE85;
const KVM_GET_MSRS: u64 = 0xC008_AE88;
const KVM_SET_MSRS: u64 = 0x4008_AE89;
const KVM_SET_CPUID2: u64 = 0x4008_AE90;
const KVM_GET_DEBUGREGS: u64 = 0x8080_AEA1;
const KVM_SET_DEBUGREGS: u64 = 0x4080_AEA2;
const KVM_ENABLE_CAP: u64 = 0x4068_AEA3;
const KVM_GET_XSAVE: u64 = 0x9000_AEA4;
const KVM_SET_XSAVE: u64 = 0x5000_AEA5;
const KVM_GET_XCRS: u64 = 0x8188_AEA6;
const KVM_SET_XCRS: u64 = 0x4188_AEA7;
const KVM_GET_XSAVE2: u64 = 0x9000_AECF;
const KVM_SET_DEVICE_ATTR: u64 = 0x4018_AEE1;

const KVM_API_VERSION: i32 = 12;
const KVM_CAP_IMMEDIATE_EXIT: u64 = 136;
const KVM_CAP_XSAVE2: u64 = 208;
const KVM_CAP_MEMORY_FAULT_INFO: u64 = 232;
const KVM_MEM_READONLY: u32 = 1 << 1;
/// The group of a processor's attributes that has its time stamp's offset from the host's.
const KVM_VCPU_TSC_CTRL: u32 = 0;
const KVM_VCPU_TSC_OFFSET: u64 = 0;

const KVM_EXIT_HLT: u32 = 5;
const KVM_EXIT_MMIO: u32 = 6;
const KVM_EXIT_MEMORY_FAULT: u32 = 39;

const MSR_STAR: u32 = 0xC000_0081;
const MSR_LSTAR: u32 = 0xC000_0082;
const MSR_SFMASK: u32 = 0xC000_0084;
const MSR_TSC: u32 = 0x10;

/// The most processors a partition has here, as on Windows: what the turns of threads on them
/// were measured for.
const MOST: u32 = 240;

/// `/dev/kvm`, opened once for the process.
fn kvm() -> Option<RawFd> {
    static KVM: OnceLock<Option<RawFd>> = OnceLock::new();
    *KVM.get_or_init(|| {
        // SAFETY: a C string and plain flags.
        let fd = unsafe { libc::open(c"/dev/kvm".as_ptr(), libc::O_RDWR | libc::O_CLOEXEC) };
        if fd < 0 {
            return None;
        }
        // SAFETY: the call takes no argument.
        let version = unsafe { libc::ioctl(fd, KVM_GET_API_VERSION as _, 0) };
        (version == KVM_API_VERSION).then_some(fd)
    })
}

fn errno() -> i32 {
    std::io::Error::last_os_error().raw_os_error().unwrap_or(0)
}

/// An ioctl that returns a descriptor or a count, or the error it failed with.
///
/// # Safety
/// `argument` is what the call takes.
unsafe fn ioctl(
    fd: RawFd,
    call: &'static str,
    request: u64,
    argument: usize,
) -> Result<i32, Error> {
    loop {
        // SAFETY: the caller's contract.
        let result = unsafe { libc::ioctl(fd, request as _, argument) };
        if result >= 0 {
            return Ok(result);
        }
        let code = errno();
        if code != libc::EINTR {
            return Err(Error { call, code });
        }
    }
}

/// An ioctl that reads or writes the structure at `value`.
///
/// # Safety
/// `T` is the structure the call takes.
unsafe fn ioctl_with<T>(
    fd: RawFd,
    call: &'static str,
    request: u64,
    value: &mut T,
) -> Result<i32, Error> {
    // SAFETY: the caller's contract.
    unsafe { ioctl(fd, call, request, value as *mut T as usize) }
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
struct Regs {
    rax: u64,
    rbx: u64,
    rcx: u64,
    rdx: u64,
    rsi: u64,
    rdi: u64,
    rsp: u64,
    rbp: u64,
    r8: u64,
    r9: u64,
    r10: u64,
    r11: u64,
    r12: u64,
    r13: u64,
    r14: u64,
    r15: u64,
    rip: u64,
    rflags: u64,
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
struct KvmSegment {
    base: u64,
    limit: u32,
    selector: u16,
    kind: u8,
    present: u8,
    dpl: u8,
    db: u8,
    s: u8,
    l: u8,
    g: u8,
    avl: u8,
    unusable: u8,
    padding: u8,
}

impl KvmSegment {
    /// A segment as the processor holds it, from its selector and attributes.
    fn of(selector: u16, attributes: u16, base: u64) -> Self {
        KvmSegment {
            base,
            limit: 0xFFFF_FFFF,
            selector,
            kind: (attributes & 0xF) as u8,
            s: (attributes >> 4 & 1) as u8,
            dpl: (attributes >> 5 & 3) as u8,
            present: (attributes >> 7 & 1) as u8,
            avl: (attributes >> 12 & 1) as u8,
            l: (attributes >> 13 & 1) as u8,
            db: (attributes >> 14 & 1) as u8,
            g: (attributes >> 15 & 1) as u8,
            unusable: 0,
            padding: 0,
        }
    }
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
struct Dtable {
    base: u64,
    limit: u16,
    padding: [u16; 3],
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
struct Sregs {
    cs: KvmSegment,
    ds: KvmSegment,
    es: KvmSegment,
    fs: KvmSegment,
    gs: KvmSegment,
    ss: KvmSegment,
    tr: KvmSegment,
    ldt: KvmSegment,
    gdt: Dtable,
    idt: Dtable,
    cr0: u64,
    cr2: u64,
    cr3: u64,
    cr4: u64,
    cr8: u64,
    efer: u64,
    apic_base: u64,
    interrupt_bitmap: [u64; 4],
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
struct MsrEntry {
    index: u32,
    reserved: u32,
    data: u64,
}

/// `struct kvm_msrs` with room for the three a thread has.
#[repr(C)]
#[derive(Default, Clone, Copy)]
struct Msrs {
    count: u32,
    pad: u32,
    entries: [MsrEntry; 3],
}

impl Msrs {
    fn of_a_thread() -> Self {
        let mut msrs = Msrs {
            count: 3,
            ..Default::default()
        };
        for (entry, index) in msrs
            .entries
            .iter_mut()
            .zip([MSR_STAR, MSR_LSTAR, MSR_SFMASK])
        {
            entry.index = index;
        }
        msrs
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Xcr {
    xcr: u32,
    reserved: u32,
    value: u64,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Xcrs {
    count: u32,
    flags: u32,
    xcrs: [Xcr; 16],
    padding: [u64; 16],
}

impl Default for Xcrs {
    fn default() -> Self {
        Xcrs {
            count: 0,
            flags: 0,
            xcrs: [Xcr {
                xcr: 0,
                reserved: 0,
                value: 0,
            }; 16],
            padding: [0; 16],
        }
    }
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
struct DebugRegs {
    db: [u64; 4],
    dr6: u64,
    dr7: u64,
    flags: u64,
    reserved: [u64; 9],
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
struct CpuidEntry {
    function: u32,
    index: u32,
    flags: u32,
    eax: u32,
    ebx: u32,
    ecx: u32,
    edx: u32,
    padding: [u32; 3],
}

/// `struct kvm_cpuid2` with room for every leaf KVM knows.
#[repr(C)]
struct Cpuid {
    count: u32,
    padding: u32,
    entries: [CpuidEntry; 256],
}

#[repr(C)]
#[derive(Default)]
struct Translation {
    linear: u64,
    physical: u64,
    valid: u8,
    writeable: u8,
    usermode: u8,
    pad: [u8; 5],
}

#[repr(C)]
struct MemoryRegion {
    slot: u32,
    flags: u32,
    guest: u64,
    size: u64,
    user: u64,
}

#[repr(C)]
struct EnableCap {
    cap: u32,
    flags: u32,
    args: [u64; 4],
    pad: [u8; 64],
}

#[repr(C)]
struct DeviceAttr {
    flags: u32,
    group: u32,
    attr: u64,
    addr: u64,
}

/// The first bytes of a processor's `struct kvm_run`, which the process maps.
#[repr(C)]
struct RunHead {
    request_interrupt_window: u8,
    immediate_exit: u8,
    padding: [u8; 6],
    exit_reason: u32,
    ready_for_interrupt_injection: u8,
    if_flag: u8,
    flags: u16,
    cr8: u64,
    apic_base: u64,
    /// The union of what each exit says.
    exit: [u64; 32],
}

/// One virtual processor: its descriptor, the run structure the process maps, and the thread
/// that runs it now.
struct Vcpu {
    fd: RawFd,
    run: *mut RunHead,
    /// The host thread inside `KVM_RUN` on it, or 0.
    runner: AtomicI32,
}

// SAFETY: the run structure is reached through volatile reads and writes of plain values.
unsafe impl Send for Vcpu {}
// SAFETY: as above.
unsafe impl Sync for Vcpu {}

/// Memory the process maps for KVM, unmapped when it goes.
struct Mapping {
    at: *mut u8,
    len: usize,
}

impl Mapping {
    fn anonymous(len: usize) -> Result<Self, Error> {
        // SAFETY: a new private mapping; the arguments are plain values.
        let at = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                len,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_PRIVATE | libc::MAP_ANONYMOUS,
                -1,
                0,
            )
        };
        if at == libc::MAP_FAILED {
            return Err(Error {
                call: "mmap",
                code: errno(),
            });
        }
        Ok(Mapping { at: at.cast(), len })
    }

    fn bytes(&self) -> &[u8] {
        // SAFETY: the mapping is `len` bytes, readable, for as long as `self` lives.
        unsafe { std::slice::from_raw_parts(self.at, self.len) }
    }
}

impl Drop for Mapping {
    fn drop(&mut self) {
        // SAFETY: the mapping is this value's own.
        unsafe { libc::munmap(self.at.cast(), self.len) };
    }
}

// SAFETY: plain memory, read and written by the processors and this process alike.
unsafe impl Send for Mapping {}
// SAFETY: as above.
unsafe impl Sync for Mapping {}

/// A virtual machine of KVM that holds one compartment.
pub struct Partition {
    vm: RawFd,
    /// Each processor that was made, by index.
    vcpus: [OnceLock<Vcpu>; MOST as usize],
    run_len: usize,
    /// The pages a processor delivers exceptions with.
    exceptions: Mapping,
    /// The memory slots, by where their memory is in the compartment, and those free again.
    slots: Mutex<(HashMap<u64, u32>, Vec<u32>, u32)>,
    /// The leaves `cpuid` answers, with the host's own values.
    cpuid: Box<Cpuid>,
    /// How long KVM's XSAVE area is.
    area_len: usize,
    /// The parts of the extended state the processors keep, as the bits of XCR0.
    held: u64,
    layout: Layout,
}

/// The signal that takes a thread out of `KVM_RUN`. Its handler does nothing: the signal
/// itself is what ends the run.
fn kick_signal() -> libc::c_int {
    static SIGNAL: OnceLock<libc::c_int> = OnceLock::new();
    *SIGNAL.get_or_init(|| {
        extern "C" fn nothing(_: libc::c_int) {}
        let signal = libc::SIGRTMIN();
        // SAFETY: a handler that does nothing, installed with every field set. Calls that the
        // signal meets outside a run start again.
        unsafe {
            let mut action: libc::sigaction = std::mem::zeroed();
            action.sa_sigaction = nothing as extern "C" fn(libc::c_int) as usize;
            action.sa_flags = libc::SA_RESTART;
            libc::sigemptyset(&mut action.sa_mask);
            libc::sigaction(signal, &action, std::ptr::null_mut());
        }
        signal
    })
}

/// A thread's registers, kept beside the processors.
pub struct Registers {
    regs: Regs,
    sregs: Sregs,
    msrs: Msrs,
    xcrs: Xcrs,
    debug: DebugRegs,
    area: Vec<u8>,
}

impl Partition {
    fn vcpu(&self, index: u32) -> &Vcpu {
        self.vcpus[index as usize]
            .get()
            .expect("the index is one of a processor that was made")
    }

    fn regs(&self, index: u32) -> Result<Regs, Error> {
        let mut regs = Regs::default();
        // SAFETY: the structure the call fills.
        unsafe { ioctl_with(self.vcpu(index).fd, "KVM_GET_REGS", KVM_GET_REGS, &mut regs)? };
        Ok(regs)
    }

    fn set_regs(&self, index: u32, mut regs: Regs) -> Result<(), Error> {
        // SAFETY: the structure the call reads.
        unsafe { ioctl_with(self.vcpu(index).fd, "KVM_SET_REGS", KVM_SET_REGS, &mut regs)? };
        Ok(())
    }

    fn sregs(&self, index: u32) -> Result<Sregs, Error> {
        let mut sregs = Sregs::default();
        // SAFETY: the structure the call fills.
        unsafe {
            ioctl_with(
                self.vcpu(index).fd,
                "KVM_GET_SREGS",
                KVM_GET_SREGS,
                &mut sregs,
            )?
        };
        Ok(sregs)
    }

    /// Sets the special registers, with the processor's own tables of exceptions: those are
    /// the processor's, not the thread's.
    fn set_sregs(&self, index: u32, mut sregs: Sregs) -> Result<(), Error> {
        sregs.idt = Dtable {
            base: x86_64::IDT_BASE,
            limit: x86_64::IDT_LIMIT,
            padding: [0; 3],
        };
        sregs.gdt = Dtable {
            base: x86_64::GDT_BASE,
            limit: x86_64::GDT_LIMIT,
            padding: [0; 3],
        };
        // A 64-bit task state that is in use (11), present, of ring 0.
        sregs.tr = KvmSegment {
            base: x86_64::task_state(index),
            limit: x86_64::TASK_STATE_LEN as u32 - 1,
            selector: 0,
            kind: 11,
            present: 1,
            ..Default::default()
        };
        // SAFETY: the structure the call reads.
        unsafe {
            ioctl_with(
                self.vcpu(index).fd,
                "KVM_SET_SREGS",
                KVM_SET_SREGS,
                &mut sregs,
            )?
        };
        Ok(())
    }

    fn msrs(&self, index: u32) -> Result<Msrs, Error> {
        let mut msrs = Msrs::of_a_thread();
        // SAFETY: the structure the call fills, with room for the entries it names.
        unsafe { ioctl_with(self.vcpu(index).fd, "KVM_GET_MSRS", KVM_GET_MSRS, &mut msrs)? };
        Ok(msrs)
    }

    fn set_msrs(&self, index: u32, mut msrs: Msrs) -> Result<(), Error> {
        // SAFETY: the structure the call reads.
        unsafe { ioctl_with(self.vcpu(index).fd, "KVM_SET_MSRS", KVM_SET_MSRS, &mut msrs)? };
        Ok(())
    }

    fn xcrs(&self, index: u32) -> Result<Xcrs, Error> {
        let mut xcrs = Xcrs::default();
        // SAFETY: the structure the call fills.
        unsafe { ioctl_with(self.vcpu(index).fd, "KVM_GET_XCRS", KVM_GET_XCRS, &mut xcrs)? };
        Ok(xcrs)
    }

    fn set_xcrs(&self, index: u32, mut xcrs: Xcrs) -> Result<(), Error> {
        // SAFETY: the structure the call reads.
        unsafe { ioctl_with(self.vcpu(index).fd, "KVM_SET_XCRS", KVM_SET_XCRS, &mut xcrs)? };
        Ok(())
    }

    fn debug(&self, index: u32) -> Result<DebugRegs, Error> {
        let mut debug = DebugRegs::default();
        let fd = self.vcpu(index).fd;
        // SAFETY: the structure the call fills.
        unsafe { ioctl_with(fd, "KVM_GET_DEBUGREGS", KVM_GET_DEBUGREGS, &mut debug)? };
        Ok(debug)
    }

    fn set_debug(&self, index: u32, mut debug: DebugRegs) -> Result<(), Error> {
        debug.flags = 0;
        let fd = self.vcpu(index).fd;
        // SAFETY: the structure the call reads.
        unsafe { ioctl_with(fd, "KVM_SET_DEBUGREGS", KVM_SET_DEBUGREGS, &mut debug)? };
        Ok(())
    }

    /// KVM's XSAVE area of a processor, in the standard form.
    fn standard_area(&self, index: u32) -> Result<Vec<u8>, Error> {
        let mut area = vec![0u8; self.area_len];
        let (call, request) = if self.area_len > 4096 {
            ("KVM_GET_XSAVE2", KVM_GET_XSAVE2)
        } else {
            ("KVM_GET_XSAVE", KVM_GET_XSAVE)
        };
        // SAFETY: the buffer is as long as KVM's area.
        unsafe {
            ioctl(
                self.vcpu(index).fd,
                call,
                request,
                area.as_mut_ptr() as usize,
            )?
        };
        Ok(area)
    }

    fn set_standard_area(&self, index: u32, area: &[u8]) -> Result<(), Error> {
        let mut whole = vec![0u8; self.area_len];
        let len = area.len().min(whole.len());
        whole[..len].copy_from_slice(&area[..len]);
        // SAFETY: the buffer is as long as KVM's area.
        unsafe {
            ioctl(
                self.vcpu(index).fd,
                "KVM_SET_XSAVE",
                KVM_SET_XSAVE,
                whole.as_ptr() as usize,
            )?
        };
        Ok(())
    }

    /// Reads `out.len()` bytes of the code's memory at the user address `at`, through the page
    /// tables processor `index` uses. `false` where no page is there.
    fn read_user(
        &self,
        index: u32,
        at: u64,
        out: &mut [u8],
        memory: &dyn Fn(u64) -> Option<(*mut u8, u64)>,
    ) -> bool {
        for (offset, byte) in (0..).zip(out.iter_mut()) {
            let mut translation = Translation {
                linear: at + offset,
                ..Default::default()
            };
            let fd = self.vcpu(index).fd;
            // SAFETY: the structure the call reads and fills.
            let translated =
                unsafe { ioctl_with(fd, "KVM_TRANSLATE", KVM_TRANSLATE, &mut translation) };
            if translated.is_err() || translation.valid == 0 {
                return false;
            }
            let Some((host, _)) = memory(translation.physical) else {
                return false;
            };
            // SAFETY: the byte is in attached memory, which stays valid while it is attached.
            *byte = unsafe { host.read_volatile() };
        }
        true
    }

    /// What the exception processor `index` delivered came to, with the thread put back where
    /// its user code stood.
    fn exception(
        &self,
        index: u32,
        regs: &Regs,
        memory: &dyn Fn(u64) -> Option<(*mut u8, u64)>,
    ) -> Result<Ran, Error> {
        let Some(delivered) = x86_64::delivered(self.exceptions.bytes(), index, regs.rip) else {
            return Ok(Ran::Left(Left::Halted { at: regs.rip }));
        };
        let x86_64::Delivered {
            vector,
            code,
            rip,
            rsp,
            rflags,
        } = delivered;
        let mut at = rip;
        let mut instruction = [0u8; 2];
        let mut address = 0;
        match vector {
            // A breakpoint is a trap: the frame has the address behind it. The thread is left
            // at its instruction, as a hypervisor that takes exceptions out leaves it.
            3 => {
                let mut before = [0u8; 2];
                let read = self.read_user(index, rip.wrapping_sub(2), &mut before, memory);
                let length = if read && before[1] != x86_64::BREAKPOINT && before == [0xCD, 3] {
                    2
                } else {
                    1
                };
                at = rip - length;
                instruction = if length == 1 {
                    [x86_64::BREAKPOINT, 0]
                } else {
                    [0xCD, 3]
                };
            }
            6 => {
                self.read_user(index, rip, &mut instruction, memory);
            }
            14 => address = self.sregs(index)?.cr2,
            _ => {}
        }
        let back = x86_64::back_to_user(at, rsp, rflags);
        partition::Hypervisor::set(self, index, &back)?;
        Ok(Ran::Left(Left::Exception {
            vector,
            at,
            instruction,
            code,
            address,
        }))
    }
}

impl Drop for Partition {
    fn drop(&mut self) {
        for vcpu in self.vcpus.iter().filter_map(OnceLock::get) {
            // SAFETY: the run structure and the descriptor are this partition's own.
            unsafe {
                libc::munmap(vcpu.run.cast(), self.run_len);
                libc::close(vcpu.fd);
            }
        }
        // SAFETY: the descriptor is this partition's own.
        unsafe { libc::close(self.vm) };
    }
}

/// Where a register is among KVM's structures.
enum Place {
    Regs,
    Sregs,
    Msr(usize),
    Xcr0,
    Debug,
}

fn place(register: Reg) -> Place {
    match register {
        Reg::Cr0 | Reg::Cr3 | Reg::Cr4 | Reg::Efer | Reg::Cs | Reg::Ss => Place::Sregs,
        Reg::FsBase | Reg::GsBase => Place::Sregs,
        Reg::Star => Place::Msr(0),
        Reg::Lstar => Place::Msr(1),
        Reg::Sfmask => Place::Msr(2),
        Reg::Xcr0 => Place::Xcr0,
        Reg::Dr0 | Reg::Dr1 | Reg::Dr2 | Reg::Dr3 | Reg::Dr6 | Reg::Dr7 => Place::Debug,
        _ => Place::Regs,
    }
}

fn general(regs: &mut Regs, register: Reg) -> &mut u64 {
    match register {
        Reg::Rax => &mut regs.rax,
        Reg::Rcx => &mut regs.rcx,
        Reg::Rdx => &mut regs.rdx,
        Reg::Rbx => &mut regs.rbx,
        Reg::Rsp => &mut regs.rsp,
        Reg::Rbp => &mut regs.rbp,
        Reg::Rsi => &mut regs.rsi,
        Reg::Rdi => &mut regs.rdi,
        Reg::R8 => &mut regs.r8,
        Reg::R9 => &mut regs.r9,
        Reg::R10 => &mut regs.r10,
        Reg::R11 => &mut regs.r11,
        Reg::R12 => &mut regs.r12,
        Reg::R13 => &mut regs.r13,
        Reg::R14 => &mut regs.r14,
        Reg::R15 => &mut regs.r15,
        Reg::Rip => &mut regs.rip,
        _ => &mut regs.rflags,
    }
}

fn debug_word(debug: &mut DebugRegs, register: Reg) -> &mut u64 {
    match register {
        Reg::Dr0 => &mut debug.db[0],
        Reg::Dr1 => &mut debug.db[1],
        Reg::Dr2 => &mut debug.db[2],
        Reg::Dr3 => &mut debug.db[3],
        Reg::Dr6 => &mut debug.dr6,
        _ => &mut debug.dr7,
    }
}

/// What FS and GS hold beside their base, as on Windows: no selector, and a data segment's
/// attributes, as 64-bit user code has them.
const BASE_ATTRIBUTES: u16 = 0xC0F3;

/// Fills `cpuid` with the leaves KVM knows, each with the host processor's own values. The
/// parts of the extended state the processors cannot keep for a thread are left out of leaf
/// 0xD, as the parts a hypervisor does not keep are on every host: code that turned them on
/// would find nothing kept.
fn host_leaves(cpuid: &mut Cpuid) {
    for entry in &mut cpuid.entries[..cpuid.count as usize] {
        let [eax, ebx, ecx, edx] = host_cpuid(entry.function, entry.index);
        let supported = *entry;
        *entry = CpuidEntry {
            eax,
            ebx,
            ecx,
            edx,
            ..supported
        };
        match (entry.function, entry.index) {
            (0xD, 0) => {
                entry.eax &= supported.eax;
                entry.edx &= supported.edx;
            }
            (0xD, 1) => {
                entry.ecx &= supported.ecx;
                entry.edx &= supported.edx;
            }
            _ => {}
        }
    }
}

// SAFETY: the virtual machine runs code only in the memory it is given.
unsafe impl partition::Hypervisor for Partition {
    type Saved = Registers;

    fn available() -> bool {
        kvm().is_some()
    }

    fn most() -> u32 {
        MOST
    }

    /// A run that ends with an MMIO exit cannot be tried again: KVM finishes the instruction
    /// with whatever the host says the memory held. So everything is attached when the virtual
    /// machine is made.
    fn attaches_late() -> bool {
        false
    }

    fn new(_trap: SyscallTrap) -> Result<Self, Error> {
        let kvm = kvm().ok_or(Error {
            call: "open /dev/kvm",
            code: libc::ENODEV,
        })?;
        // SAFETY: the calls take plain values.
        let vm = unsafe { ioctl(kvm, "KVM_CREATE_VM", KVM_CREATE_VM, 0)? };
        // The structure each processor's run fills, which the process maps.
        // SAFETY: as above.
        let made = (|| {
            let run_len =
                unsafe { ioctl(kvm, "KVM_GET_VCPU_MMAP_SIZE", KVM_GET_VCPU_MMAP_SIZE, 0)? };
            // SAFETY: the extension's number is a plain value.
            let immediate = unsafe {
                ioctl(
                    vm,
                    "KVM_CHECK_EXTENSION",
                    KVM_CHECK_EXTENSION,
                    KVM_CAP_IMMEDIATE_EXIT as usize,
                )?
            };
            if immediate == 0 {
                return Err(Error {
                    call: "KVM_CAP_IMMEDIATE_EXIT",
                    code: libc::ENOSYS,
                });
            }
            // SAFETY: as above.
            let area = unsafe {
                ioctl(
                    vm,
                    "KVM_CHECK_EXTENSION",
                    KVM_CHECK_EXTENSION,
                    KVM_CAP_XSAVE2 as usize,
                )
            }
            .unwrap_or(0) as usize;
            // Where the code reached for memory the host has no page for, the run says where.
            let mut fault_info = EnableCap {
                cap: KVM_CAP_MEMORY_FAULT_INFO as u32,
                flags: 0,
                args: [0; 4],
                pad: [0; 64],
            };
            // SAFETY: the structure the call reads. A kernel without it says no address.
            let _ = unsafe { ioctl_with(vm, "KVM_ENABLE_CAP", KVM_ENABLE_CAP, &mut fault_info) };
            let mut cpuid = Box::new(Cpuid {
                count: 256,
                padding: 0,
                entries: [CpuidEntry::default(); 256],
            });
            // SAFETY: the structure the call fills, with room for the entries it says.
            unsafe {
                ioctl_with(
                    kvm,
                    "KVM_GET_SUPPORTED_CPUID",
                    KVM_GET_SUPPORTED_CPUID,
                    &mut *cpuid,
                )?
            };
            let leaf_d = cpuid.entries[..cpuid.count as usize]
                .iter()
                .find(|entry| entry.function == 0xD && entry.index == 0)
                .map_or(3, |entry| u64::from(entry.eax) | u64::from(entry.edx) << 32);
            host_leaves(&mut cpuid);
            let len = x86_64::exception_pages_len(u64::from(MOST));
            let exceptions = Mapping::anonymous(len as usize)?;
            let pages = x86_64::exception_pages(u64::from(MOST));
            // SAFETY: the mapping is as long as the pages, and nothing else uses it yet.
            unsafe { std::ptr::copy_nonoverlapping(pages.as_ptr(), exceptions.at, pages.len()) };
            let partition = Partition {
                vm,
                vcpus: [const { OnceLock::new() }; MOST as usize],
                run_len: run_len as usize,
                exceptions,
                slots: Mutex::new((HashMap::new(), Vec::new(), 0)),
                cpuid,
                area_len: area.max(4096),
                held: leaf_d,
                layout: Layout::of_this_processor(),
            };
            // SAFETY: the pages live as long as the partition, which unmaps them first.
            unsafe {
                partition::Hypervisor::map(
                    &partition,
                    x86_64::EXCEPTIONS_AT,
                    partition.exceptions.at,
                    len,
                    true,
                )?;
            }
            Ok(partition)
        })();
        if made.is_err() {
            // SAFETY: the descriptor was made above and nothing else holds it.
            unsafe { libc::close(vm) };
        }
        made
    }

    unsafe fn map(&self, at: u64, memory: *mut u8, len: u64, write: bool) -> Result<(), Error> {
        let mut slots = self.slots.lock().unwrap_or_else(|held| held.into_inner());
        let (by_place, free, next) = &mut *slots;
        let slot = match by_place.get(&at) {
            Some(&slot) => slot,
            None => free.pop().unwrap_or_else(|| {
                *next += 1;
                *next - 1
            }),
        };
        let mut region = MemoryRegion {
            slot,
            flags: if write { 0 } else { KVM_MEM_READONLY },
            guest: at,
            size: len,
            user: memory as u64,
        };
        // SAFETY: the structure the call reads; the memory stays valid until it is unmapped.
        let set = unsafe {
            ioctl_with(
                self.vm,
                "KVM_SET_USER_MEMORY_REGION",
                KVM_SET_USER_MEMORY_REGION,
                &mut region,
            )
        };
        match set {
            Ok(_) => {
                by_place.insert(at, slot);
                Ok(())
            }
            Err(error) => {
                if !by_place.contains_key(&at) {
                    free.push(slot);
                }
                Err(error)
            }
        }
    }

    fn unmap(&self, at: u64, _len: u64) -> Result<(), Error> {
        let mut slots = self.slots.lock().unwrap_or_else(|held| held.into_inner());
        let (by_place, free, _) = &mut *slots;
        let Some(slot) = by_place.remove(&at) else {
            return Ok(());
        };
        // A slot of no length is no slot.
        let mut region = MemoryRegion {
            slot,
            flags: 0,
            guest: at,
            size: 0,
            user: 0,
        };
        // SAFETY: the structure the call reads.
        unsafe {
            ioctl_with(
                self.vm,
                "KVM_SET_USER_MEMORY_REGION",
                KVM_SET_USER_MEMORY_REGION,
                &mut region,
            )?
        };
        free.push(slot);
        Ok(())
    }

    fn make(&self, index: u32) -> Result<(), Error> {
        // SAFETY: the call takes the processor's index.
        let fd = unsafe { ioctl(self.vm, "KVM_CREATE_VCPU", KVM_CREATE_VCPU, index as usize)? };
        // SAFETY: the run structure of the processor, as long as KVM says.
        let run = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                self.run_len,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_SHARED,
                fd,
                0,
            )
        };
        if run == libc::MAP_FAILED {
            let code = errno();
            // SAFETY: the descriptor was made above and nothing else holds it.
            unsafe { libc::close(fd) };
            return Err(Error { call: "mmap", code });
        }
        self.vcpus[index as usize].get_or_init(|| Vcpu {
            fd,
            run: run.cast(),
            runner: AtomicI32::new(0),
        });
        // `cpuid` gives what the host's own programs get.
        let cpuid: *const Cpuid = &*self.cpuid;
        // SAFETY: the structure the call reads; KVM does not write to it.
        unsafe { ioctl(fd, "KVM_SET_CPUID2", KVM_SET_CPUID2, cpuid as usize)? };
        // The time stamp counts with the host's, with no offset, so a process whose virtual
        // machine was made again does not see it go back, and every processor has the same.
        let offset = 0u64;
        let mut attr = DeviceAttr {
            flags: 0,
            group: KVM_VCPU_TSC_CTRL,
            attr: KVM_VCPU_TSC_OFFSET,
            addr: &offset as *const u64 as u64,
        };
        // SAFETY: the structure the call reads, which names the offset above.
        let set = unsafe { ioctl_with(fd, "KVM_SET_DEVICE_ATTR", KVM_SET_DEVICE_ATTR, &mut attr) };
        if set.is_err() {
            // A kernel before 5.16: the counter is set to the host's, which KVM keeps in step
            // between the processors it is set on.
            // SAFETY: the instruction reads a counter and nothing else.
            let now = unsafe { core::arch::x86_64::_rdtsc() };
            let mut msrs = Msrs {
                count: 1,
                ..Default::default()
            };
            msrs.entries[0] = MsrEntry {
                index: MSR_TSC,
                reserved: 0,
                data: now,
            };
            // SAFETY: the structure the call reads.
            unsafe { ioctl_with(fd, "KVM_SET_MSRS", KVM_SET_MSRS, &mut msrs)? };
        }
        let sregs = self.sregs(index)?;
        self.set_sregs(index, sregs)
    }

    fn cancel(&self, index: u32) -> Result<(), Error> {
        let vcpu = self.vcpu(index);
        // A run that has not begun returns at once; one that has is ended by the signal.
        // SAFETY: the run structure is mapped while the processor exists.
        unsafe { std::ptr::addr_of_mut!((*vcpu.run).immediate_exit).write_volatile(1) };
        let runner = vcpu.runner.load(Ordering::SeqCst);
        if runner != 0 {
            // SAFETY: plain values; a thread of this process, which ignores the signal.
            unsafe { libc::syscall(libc::SYS_tgkill, libc::getpid(), runner, kick_signal()) };
        }
        Ok(())
    }

    fn save(&self, index: u32) -> Result<Registers, Error> {
        Ok(Registers {
            regs: self.regs(index)?,
            sregs: self.sregs(index)?,
            msrs: self.msrs(index)?,
            xcrs: self.xcrs(index)?,
            debug: self.debug(index)?,
            area: self.standard_area(index)?,
        })
    }

    fn put(&self, index: u32, saved: &Registers) -> Result<(), Error> {
        self.set_sregs(index, saved.sregs)?;
        self.set_msrs(index, saved.msrs)?;
        // Before the area: XCR0 says which parts of it there are.
        self.set_xcrs(index, saved.xcrs)?;
        self.set_standard_area(index, &saved.area)?;
        self.set_debug(index, saved.debug)?;
        self.set_regs(index, saved.regs)
    }

    fn run(
        &self,
        index: u32,
        memory: &dyn Fn(u64) -> Option<(*mut u8, u64)>,
    ) -> Result<Ran, Error> {
        let vcpu = self.vcpu(index);
        kick_signal();
        // SAFETY: the call takes no argument.
        let me = unsafe { libc::gettid() };
        vcpu.runner.store(me, Ordering::SeqCst);
        // SAFETY: the processor exists; its run structure is mapped.
        let ran = unsafe { libc::ioctl(vcpu.fd, KVM_RUN as _, 0) };
        let code = errno();
        vcpu.runner.store(0, Ordering::SeqCst);
        let run = vcpu.run;
        // SAFETY: the run structure is mapped while the processor exists.
        let reason = unsafe { std::ptr::addr_of!((*run).exit_reason).read_volatile() };
        // SAFETY: as above.
        let said = |word: usize| unsafe { std::ptr::addr_of!((*run).exit[word]).read_volatile() };
        if ran < 0 {
            return match code {
                libc::EINTR | libc::EAGAIN => {
                    // SAFETY: as above.
                    unsafe { std::ptr::addr_of_mut!((*run).immediate_exit).write_volatile(0) };
                    let mut regs = self.regs(index)?;
                    // Taken out between an exception the processor delivered and its `hlt`: the
                    // exception is told as if the `hlt` had run, and the stop on the next run.
                    let halts = x86_64::HALTS_BASE..x86_64::HALTS_BASE + x86_64::VECTORS;
                    if halts.contains(&regs.rip) {
                        regs.rip += 1;
                        return self.exception(index, &regs, memory);
                    }
                    Ok(Ran::Canceled { at: regs.rip })
                }
                // The host had no page for memory the code reached: a file that lost it.
                libc::EFAULT if reason == KVM_EXIT_MEMORY_FAULT => Ok(Ran::Memory {
                    at: said(1),
                    reason: reason as i32,
                }),
                code => Ok(Ran::Left(Left::Broken { reason: -code })),
            };
        }
        match reason {
            KVM_EXIT_HLT => {
                let regs = self.regs(index)?;
                self.exception(index, &regs, memory)
            }
            // The page tables led to an address where nothing is attached. KVM would finish the
            // instruction with whatever the host said was there, so the code does not go on.
            KVM_EXIT_MMIO => Ok(Ran::Left(Left::Broken {
                reason: reason as i32,
            })),
            reason => Ok(Ran::Left(Left::Broken {
                reason: reason as i32,
            })),
        }
    }

    fn get(&self, index: u32, registers: &[Reg]) -> Result<Vec<u64>, Error> {
        let mut regs = None;
        let mut sregs = None;
        let mut msrs = None;
        let mut xcrs = None;
        let mut debug = None;
        let mut values = Vec::with_capacity(registers.len());
        for &register in registers {
            let value = match place(register) {
                Place::Regs => {
                    let regs = match &mut regs {
                        Some(regs) => regs,
                        None => regs.insert(self.regs(index)?),
                    };
                    *general(regs, register)
                }
                Place::Sregs => {
                    let sregs = match &sregs {
                        Some(sregs) => sregs,
                        None => sregs.insert(self.sregs(index)?),
                    };
                    match register {
                        Reg::Cr0 => sregs.cr0,
                        Reg::Cr3 => sregs.cr3,
                        Reg::Cr4 => sregs.cr4,
                        Reg::Efer => sregs.efer,
                        Reg::Cs => u64::from(sregs.cs.selector),
                        Reg::Ss => u64::from(sregs.ss.selector),
                        Reg::FsBase => sregs.fs.base,
                        _ => sregs.gs.base,
                    }
                }
                Place::Msr(at) => {
                    let msrs = match &msrs {
                        Some(msrs) => msrs,
                        None => msrs.insert(self.msrs(index)?),
                    };
                    msrs.entries[at].data
                }
                Place::Xcr0 => {
                    let xcrs: &Xcrs = match &xcrs {
                        Some(xcrs) => xcrs,
                        None => xcrs.insert(self.xcrs(index)?),
                    };
                    xcrs.xcrs[..xcrs.count as usize]
                        .iter()
                        .find(|one| one.xcr == 0)
                        .map_or(0, |one| one.value)
                }
                Place::Debug => {
                    let debug = match &mut debug {
                        Some(debug) => debug,
                        None => debug.insert(self.debug(index)?),
                    };
                    *debug_word(debug, register)
                }
            };
            values.push(value);
        }
        Ok(values)
    }

    fn set(&self, index: u32, registers: &[(Reg, Value)]) -> Result<(), Error> {
        let mut regs = None;
        let mut sregs = None;
        let mut msrs = None;
        let mut xcr0 = None;
        let mut debug = None;
        for &(register, value) in registers {
            match (place(register), value) {
                (Place::Regs, Value::Word(word)) => {
                    let regs = match &mut regs {
                        Some(regs) => regs,
                        None => regs.insert(self.regs(index)?),
                    };
                    *general(regs, register) = word;
                }
                (Place::Sregs, value) => {
                    let sregs = match &mut sregs {
                        Some(sregs) => sregs,
                        None => sregs.insert(self.sregs(index)?),
                    };
                    match (register, value) {
                        (Reg::Cr0, Value::Word(word)) => sregs.cr0 = word,
                        (Reg::Cr3, Value::Word(word)) => sregs.cr3 = word,
                        (Reg::Cr4, Value::Word(word)) => sregs.cr4 = word,
                        (Reg::Efer, Value::Word(word)) => sregs.efer = word,
                        (Reg::FsBase, Value::Word(base)) => {
                            sregs.fs = KvmSegment::of(0, BASE_ATTRIBUTES, base)
                        }
                        (Reg::GsBase, Value::Word(base)) => {
                            sregs.gs = KvmSegment::of(0, BASE_ATTRIBUTES, base)
                        }
                        (
                            Reg::Cs,
                            Value::Segment(Segment {
                                selector,
                                attributes,
                            }),
                        ) => sregs.cs = KvmSegment::of(selector, attributes, 0),
                        (
                            Reg::Ss,
                            Value::Segment(Segment {
                                selector,
                                attributes,
                            }),
                        ) => sregs.ss = KvmSegment::of(selector, attributes, 0),
                        _ => {}
                    }
                }
                (Place::Msr(at), Value::Word(word)) => {
                    let msrs = match &mut msrs {
                        Some(msrs) => msrs,
                        None => msrs.insert(self.msrs(index)?),
                    };
                    msrs.entries[at].data = word;
                }
                (Place::Xcr0, Value::Word(word)) => xcr0 = Some(word),
                (Place::Debug, Value::Word(word)) => {
                    let debug = match &mut debug {
                        Some(debug) => debug,
                        None => debug.insert(self.debug(index)?),
                    };
                    *debug_word(debug, register) = word;
                }
                _ => {}
            }
        }
        // The special registers before XCR0: CR4 turns XSAVE on, which XCR0 needs.
        if let Some(sregs) = sregs {
            self.set_sregs(index, sregs)?;
        }
        if let Some(value) = xcr0 {
            let mut xcrs = Xcrs {
                count: 1,
                ..Default::default()
            };
            xcrs.xcrs[0].value = value;
            self.set_xcrs(index, xcrs)?;
        }
        if let Some(msrs) = msrs {
            self.set_msrs(index, msrs)?;
        }
        if let Some(debug) = debug {
            self.set_debug(index, debug)?;
        }
        if let Some(regs) = regs {
            self.set_regs(index, regs)?;
        }
        Ok(())
    }

    fn area(&self, index: u32) -> Result<Vec<u8>, Error> {
        let standard = self.standard_area(index)?;
        Ok(self
            .layout
            .to_compacted(&standard, self.held)
            .expect("KVM's area is a whole standard one"))
    }

    fn set_area(&self, index: u32, area: &[u8]) -> Result<(), Error> {
        let standard = self.layout.to_standard(area, self.held).ok_or(Error {
            call: "KVM_SET_XSAVE",
            code: libc::EINVAL,
        })?;
        self.set_standard_area(index, &standard)
    }
}
