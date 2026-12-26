//! A host that has no more memory to promise: it is seen, no page is there in its place, and the
//! page comes once the host has memory again. One test in a process of its own, as the limit it
//! sets is the whole process's.
#![cfg(windows)]

use dsx_memory::refusal::has_room;
use dsx_memory::{Access, AddressSpace, Attach, Change, Memory, Pool, PAGE};
use std::cell::RefCell;
use std::sync::Arc;
use windows_sys::Win32::Foundation::CloseHandle;
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
    SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_PROCESS_MEMORY,
};
use windows_sys::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
use windows_sys::Win32::System::Threading::GetCurrentProcess;

const MIB: u64 = 1 << 20;
const AT: u64 = 0x40_0000;

/// A compartment that keeps what is attached to it now, by where it begins.
#[derive(Default)]
struct Attached(RefCell<Vec<(u64, u64, u64)>>);

impl Attach for Attached {
    type Error = std::io::Error;

    unsafe fn attach(
        &self,
        guest: u64,
        memory: Memory,
        at: u64,
        len: u64,
        _access: Access,
    ) -> std::io::Result<()> {
        let from = memory.base as u64 + at;
        self.0.borrow_mut().push((guest, len, from));
        Ok(())
    }

    fn detach(&self, guest: u64, _len: u64) -> std::io::Result<()> {
        self.0.borrow_mut().retain(|(at, ..)| *at != guest);
        Ok(())
    }

    fn settle(&self) -> std::io::Result<()> {
        Ok(())
    }

    fn release(&self, _memory: Memory) -> std::io::Result<()> {
        Ok(())
    }
}

/// A job this process is in, which limits the memory the host promises it.
struct Limit(windows_sys::Win32::Foundation::HANDLE);

impl Limit {
    fn new() -> Self {
        // SAFETY: a new job with no name and the usual access, then plain handles.
        unsafe {
            let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            assert!(!job.is_null(), "{}", std::io::Error::last_os_error());
            let joined = AssignProcessToJobObject(job, GetCurrentProcess());
            assert_ne!(joined, 0, "{}", std::io::Error::last_os_error());
            Self(job)
        }
    }

    /// Lets the process have `more` bytes than it has now, or as many as it asks for.
    fn set(&self, more: Option<u64>) {
        // SAFETY: plain numbers, which the calls read or fill, each with its size.
        unsafe {
            let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            if let Some(more) = more {
                let mut now: PROCESS_MEMORY_COUNTERS = std::mem::zeroed();
                let size = size_of_val(&now) as u32;
                assert_ne!(GetProcessMemoryInfo(GetCurrentProcess(), &mut now, size), 0);
                limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_PROCESS_MEMORY;
                limits.ProcessMemoryLimit = now.PagefileUsage + more as usize;
            }
            let set = SetInformationJobObject(
                self.0,
                JobObjectExtendedLimitInformation,
                std::ptr::from_ref(&limits).cast(),
                size_of_val(&limits) as u32,
            );
            assert_ne!(set, 0, "{}", std::io::Error::last_os_error());
        }
    }
}

impl Drop for Limit {
    fn drop(&mut self) {
        // SAFETY: the job is this value's own.
        unsafe { CloseHandle(self.0) };
    }
}

#[test]
fn nfr2_a_page_the_host_has_no_memory_for_is_left_out_and_comes_once_it_has() {
    const PAGES: u64 = 64 * MIB / PAGE;
    let own = Change::MapOwn {
        guest: AT,
        pages: PAGES,
        at: 0,
        own: 0,
        access: Access::READ_WRITE,
    };
    let mut space = AddressSpace::new(Arc::new(Pool::create(PAGES * PAGE).unwrap()));
    let there = Attached::default();
    let limit = Limit::new();
    assert!(has_room(64 * MIB));

    limit.set(Some(16 * MIB));
    assert!(has_room(MIB), "the limit is further away than this");
    assert!(!has_room(64 * MIB), "the host promised more than it may");
    // What was asked for is let go of: asking takes nothing.
    assert!((0..64).all(|_| has_room(MIB)));

    space.apply(&there, [own]).unwrap();
    assert!(
        space.take_refused(),
        "nobody was told that a page is missing"
    );
    assert!(!space.take_refused(), "it was told twice");
    assert_eq!(space.lookup(AT), None);
    assert!(
        there.0.borrow().is_empty(),
        "something else is in its place"
    );

    limit.set(None);
    space.apply(&there, [own]).unwrap();
    assert!(!space.take_refused());
    assert_eq!(space.lookup(AT), Some((0, Access::READ_WRITE)));
    let attached = there.0.borrow();
    let [(AT, len, from)] = attached[..] else {
        panic!("not one run at its address: {attached:x?}");
    };
    assert_eq!(len, PAGES * PAGE);
    // SAFETY: the process's own memory, which stays while the address space does.
    let last = unsafe { ((from + len - 1) as *const u8).read_volatile() };
    assert_eq!(last, 0);
}
