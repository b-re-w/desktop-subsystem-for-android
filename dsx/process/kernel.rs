//! How the kernel's process starts a guest process and reaches it.

use crate::Start;
use dsx_memory::{Changes, Peer, Pool};
use dsx_syscall::{Channel, Reply};
use std::io::{Result, Write};
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex, Weak};

/// A guest process, from the kernel's side.
pub struct Guest {
    /// The channel of the process's first thread.
    pub channel: Arc<Channel>,
    /// The process's queue of address space changes. The kernel pushes a change here and
    /// then answers the thread; the thread applies what is queued before its code runs.
    pub changes: Changes,
    peer: Peer,
    /// The channels of the process's threads, for as long as the kernel's side holds them.
    channels: Arc<Mutex<Vec<Weak<Channel>>>>,
    ended: Receiver<Result<ExitStatus>>,
}

impl Guest {
    /// Starts `program`, the host process of a guest process, over `pool`. The process's
    /// queue of changes is in `changes_pages` committed, zeroed pages of the pool from
    /// `changes_at`.
    ///
    /// The process is given handles of its own to the pool and to its first thread's channel
    /// and inherits none. Its first thread then sends [`dsx_syscall::Request::Start`] and
    /// waits for its registers.
    pub fn start(
        program: &Path,
        pool: &Arc<Pool>,
        changes_at: u64,
        changes_pages: u64,
    ) -> Result<Self> {
        let channel = Arc::new(Channel::create(Channel::SPIN)?);
        let mut child = Command::new(program).stdin(Stdio::piped()).spawn()?;
        let peer = match hand_over(&mut child, pool, &channel, changes_at, changes_pages) {
            Ok(peer) => peer,
            Err(error) => {
                // A process that was not told what it is has nothing to run.
                let _ = child.kill();
                let _ = child.wait();
                return Err(error);
            }
        };
        // When the process ends, for whatever reason, no thread of the kernel that waits for
        // a request of one of its threads must wait for ever.
        let channels = Arc::new(Mutex::new(vec![Arc::downgrade(&channel)]));
        let (send, ended) = mpsc::channel();
        let watched = channels.clone();
        std::thread::Builder::new()
            .name("guest process watch".into())
            .spawn(move || {
                let status = child.wait();
                for channel in watched
                    .lock()
                    .unwrap_or_else(|held| held.into_inner())
                    .iter()
                {
                    if let Some(channel) = channel.upgrade() {
                        channel.close();
                    }
                }
                let _ = send.send(status);
            })?;
        Ok(Self {
            channel,
            changes: Changes::new(pool.clone(), changes_at, changes_pages),
            peer,
            channels,
            ended,
        })
    }

    /// Makes the channel of another thread of the process. The reply tells the process to
    /// start the thread; it goes to a thread of the process that waits for an answer, and
    /// that thread says [`dsx_syscall::Request::Spawned`] once the new one runs. The new
    /// thread sends [`dsx_syscall::Request::Start`] on its channel and waits for its
    /// registers.
    pub fn thread(&self) -> Result<(Arc<Channel>, Reply)> {
        let channel = Arc::new(Channel::create(Channel::SPIN)?);
        let handles = give(&self.peer, &channel)?;
        let mut channels = self
            .channels
            .lock()
            .unwrap_or_else(|held| held.into_inner());
        channels.retain(|known| known.strong_count() > 0);
        channels.push(Arc::downgrade(&channel));
        Ok((channel, Reply::Spawn(handles)))
    }

    /// Waits for the process to end and returns how it ended.
    pub fn wait(self) -> Result<ExitStatus> {
        self.ended
            .recv()
            .unwrap_or_else(|_| Err(std::io::Error::other("the watch of the process is gone")))
    }
}

/// The process's own handles of `channel`.
fn give(peer: &Peer, channel: &Channel) -> Result<[usize; 3]> {
    let [call, kernel, caller] = channel.handles();
    Ok([peer.give(call)?, peer.give(kernel)?, peer.give(caller)?])
}

/// Gives the new process its handles and tells it what they are.
fn hand_over(
    child: &mut Child,
    pool: &Pool,
    channel: &Channel,
    changes_at: u64,
    changes_pages: u64,
) -> Result<Peer> {
    let peer = Peer::of(child)?;
    let start = Start {
        pool: peer.give(pool.handle())?,
        pool_len: pool.len(),
        channel: give(&peer, channel)?,
        changes_at,
        changes_pages,
    };
    let mut input = child
        .stdin
        .take()
        .ok_or_else(|| std::io::Error::other("the new process has no input"))?;
    input.write_all(start.to_line().as_bytes())?;
    Ok(peer)
}
