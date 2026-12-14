//! How the kernel's process starts a guest process and reaches it.

use crate::tie::Tie;
use crate::Start;
use dsx_memory::{Changes, Peer, Pool};
use dsx_syscall::{Channel, Reply, Stops};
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
    /// The process lives while this does: it ends when the kernel's side drops it, and when
    /// the kernel's process ends, however that happens.
    _tie: Tie,
    /// The process's line of stops.
    stops: Stops,
    /// The channels of the process's threads, for as long as the kernel's side holds them.
    channels: Arc<Mutex<Vec<Weak<Channel>>>>,
    ended: Mutex<Receiver<Result<ExitStatus>>>,
}

impl Guest {
    /// Starts `program`, the host process of a guest process, over `pool`. The process's
    /// queue of changes is in `changes_pages` committed, zeroed pages of the pool from
    /// `changes_at`.
    ///
    /// The process is given handles of its own to the pool, to its first thread's channel and
    /// to its line of stops, and inherits none. Its first thread then sends [`dsx_syscall::Request::Start`] and
    /// waits for its registers.
    pub fn start(
        program: &Path,
        pool: &Arc<Pool>,
        changes_at: u64,
        changes_pages: u64,
    ) -> Result<Self> {
        let channel = Arc::new(Channel::create(Channel::SPIN)?);
        let stops = Stops::create()?;
        let mut child = Command::new(program).stdin(Stdio::piped()).spawn()?;
        let line = (&*channel, &stops);
        // The tie comes before the process is told what it is: it runs nothing of a guest
        // that it could go on with alone.
        let handed = Tie::of(&child).and_then(|tie| {
            hand_over(&mut child, pool, line, changes_at, changes_pages).map(|peer| (peer, tie))
        });
        let (peer, tie) = match handed {
            Ok(handed) => handed,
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
            _tie: tie,
            stops,
            channels,
            ended: Mutex::new(ended),
        })
    }

    /// Asks the thread that said `place` in its [`dsx_syscall::Request::Start`] to stop. If
    /// its code runs, it leaves it and says [`dsx_syscall::Request::Stopped`] on its channel;
    /// if it is on its way to the kernel or waits there, that follows the request it makes or
    /// has made. This returns at once, and the thread's request is the news that it stopped.
    ///
    /// It is how the kernel reaches a thread that asks for nothing: to hand it a signal, or
    /// to have it take a change of its address space that another thread made.
    pub fn stop(&self, place: u32) {
        self.stops.stop(place as usize);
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
            .into_inner()
            .unwrap_or_else(|held| held.into_inner())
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
    (channel, stops): (&Channel, &Stops),
    changes_at: u64,
    changes_pages: u64,
) -> Result<Peer> {
    let peer = Peer::of(child)?;
    let start = Start {
        pool: peer.give(pool.handle())?,
        pool_len: pool.len(),
        channel: give(&peer, channel)?,
        stops: {
            let [marks, asked] = stops.handles();
            [peer.give(marks)?, peer.give(asked)?]
        },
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
