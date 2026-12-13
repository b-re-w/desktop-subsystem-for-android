//! How the kernel's process starts a guest process and reaches it.

use crate::Start;
use dsx_memory::{Changes, Pool};
use dsx_syscall::Channel;
use std::io::Result;
use std::path::Path;
use std::process::{Command, ExitStatus};
use std::sync::mpsc::{self, Receiver};
use std::sync::Arc;

/// A guest process, from the kernel's side.
pub struct Guest {
    /// The channel of the process's first thread.
    pub channel: Arc<Channel>,
    /// The process's queue of address space changes. The kernel pushes a change here and
    /// then answers the thread; the thread applies what is queued before its code runs.
    pub changes: Changes,
    ended: Receiver<Result<ExitStatus>>,
}

impl Guest {
    /// Starts `program`, the host process of a guest process, over `pool`. The process's
    /// queue of changes is in `changes_pages` committed, zeroed pages of the pool from
    /// `changes_at`.
    ///
    /// Its first thread then sends [`dsx_syscall::Request::Start`] and waits for its
    /// registers.
    pub fn start(
        program: &Path,
        pool: &Arc<Pool>,
        changes_at: u64,
        changes_pages: u64,
    ) -> Result<Self> {
        let channel = Arc::new(Channel::create(Channel::SPIN)?);
        let start = Start {
            pool: pool.handle(),
            pool_len: pool.len(),
            channel: channel.handles(),
            changes_at,
            changes_pages,
        };
        let mut child = Command::new(program).args(start.to_arguments()).spawn()?;
        // When the process ends, for whatever reason, the kernel's thread that waits for its
        // next request must not wait for ever.
        let (send, ended) = mpsc::channel();
        let watched = channel.clone();
        std::thread::Builder::new()
            .name("guest process watch".into())
            .spawn(move || {
                let status = child.wait();
                watched.close();
                let _ = send.send(status);
            })?;
        Ok(Self {
            channel,
            changes: Changes::new(pool.clone(), changes_at, changes_pages),
            ended,
        })
    }

    /// Waits for the process to end and returns how it ended.
    pub fn wait(self) -> Result<ExitStatus> {
        self.ended
            .recv()
            .unwrap_or_else(|_| Err(std::io::Error::other("the watch of the process is gone")))
    }
}
