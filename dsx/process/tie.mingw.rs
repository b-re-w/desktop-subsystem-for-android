//! A tie on Windows: a job that holds the one process and ends it when the job's last handle
//! closes. This process holds the only handle, and Windows closes it when the process ends.

use std::io::{Error, Result};
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
use windows_sys::Win32::System::JobObjects::{
    CreateJobObjectW, JobObjectExtendedLimitInformation, SetInformationJobObject,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
};

pub(crate) struct Tie(HANDLE);

// SAFETY: the handle is of a kernel object any thread may use.
unsafe impl Send for Tie {}
// SAFETY: as above.
unsafe impl Sync for Tie {}

impl Tie {
    /// One that holds no process yet. A start can name it ([`Tie::handle`]), so that its process is
    /// tied before it is there for anybody.
    pub(crate) fn new() -> Result<Self> {
        // No name another program could open, and not inherited.
        // SAFETY: the call takes no attributes and no name.
        let job = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
        if job.is_null() {
            return Err(Error::last_os_error());
        }
        let tie = Tie(job);
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        // SAFETY: the buffer is the structure the information class takes, of the size given.
        let done = unsafe {
            SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                (&limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
        };
        match done {
            0 => Err(Error::last_os_error()),
            _ => Ok(tie),
        }
    }

    pub(crate) fn handle(&self) -> HANDLE {
        self.0
    }
}

impl Drop for Tie {
    fn drop(&mut self) {
        // SAFETY: the handle is this value's own.
        unsafe { CloseHandle(self.0) };
    }
}
