//! A tie on Windows: a job that holds the one process and ends it when the job's last handle
//! closes. This process holds the only handle, and Windows closes it when the process ends.

use crate::child::Child;
use std::io::{Error, Result};
use std::os::windows::io::AsRawHandle;
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, IsProcessInJob, JobObjectExtendedLimitInformation,
    SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
};

pub(crate) struct Tie(HANDLE);

// SAFETY: the handle is of a kernel object any thread may use.
unsafe impl Send for Tie {}
// SAFETY: as above.
unsafe impl Sync for Tie {}

impl Tie {
    pub(crate) fn of(child: &Child) -> Result<Self> {
        // SAFETY: the handle is open for as long as `child` lives.
        unsafe { Self::of_process(child.as_raw_handle() as HANDLE) }
    }

    /// # Safety
    ///
    /// `process` is an open handle of a process, with every right over it.
    pub(crate) unsafe fn of_process(process: HANDLE) -> Result<Self> {
        // No name another program could open, and not inherited.
        // SAFETY: the call takes no attributes and no name.
        let job = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
        if job.is_null() {
            return Err(Error::last_os_error());
        }
        let tie = Tie(job);
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        // SAFETY: the buffer is the structure the information class takes, of the size given,
        // and the caller keeps the process handle open.
        let done = unsafe {
            SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                (&limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            ) != 0
                && AssignProcessToJobObject(job, process) != 0
        };
        if done {
            Ok(tie)
        } else {
            Err(Error::last_os_error())
        }
    }

    /// Whether the open `process` is the tied one or one that it started.
    pub(crate) fn holds(&self, process: HANDLE) -> Result<bool> {
        let mut held = 0;
        // SAFETY: both handles are open.
        match unsafe { IsProcessInJob(process, self.0, &mut held) } {
            0 => Err(Error::last_os_error()),
            _ => Ok(held != 0),
        }
    }
}

impl Drop for Tie {
    fn drop(&mut self) {
        // SAFETY: the handle is this value's own.
        unsafe { CloseHandle(self.0) };
    }
}
