//! Programs of the host that run in the kernel's own process, and the guest's connections to them.
//!
//! A device of the guest (its sound, its camera, its codecs, its sensors) has a program of the
//! host behind it, which uses the device through the host's own interfaces. That program is code
//! of this process: a connection to it is no pipe and no other process, only bytes that go from
//! the connection's room straight to the program's thread, and back. The program has the
//! connection as any other ([`Connection`]), from a [`Listener`] it waits on, so its code is the
//! same whether it runs here or behind a socket.
//!
//! What is too large to go through the connection's room goes through memory both sides map: the
//! guest's program maps the socket, the kernel hands the host the pages it took for that, and the
//! host shows them side by side ([`Region`]). How frames go there is `dsx_transport::shared`'s.
//! The pages stay the kernel's own: it frees them once the host says it has let go of them,
//! which is once the program and the connection both have.
//!
//! A frame the program sends is not copied here: one in the shared memory is written there
//! straight from the program's parts, and one on the stream waits where the program has it until
//! the kernel has taken it into the connection's room, as it would for a full pipe. A frame the
//! guest put in the shared memory reaches the program where it lies, not copied, and the guest
//! may write there again once the program drops it. What the guest sends on the stream is
//! copied once out of the room, and given to the program frame by frame.

use super::{Link, Shared, Weak};
use dsx_transport::shared::{self as frames, End, Layout, Sending, Taking, IN_MEMORY, MARK_LEN};
use dsx_transport::{
    check_frame_len, Bytes, Closer, Connection, FrameSender, Listener, SharedMemory, TransportError,
};
use std::collections::VecDeque;
use std::fmt;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// The kernel's error number for a connection whose other side is gone (`EPIPE`).
const GONE: i32 = 32;

/// A program of the host in this process that the guest can reach, by what the guest calls it.
/// The program takes each connection from the [`ServedListener`] made with it ([`served`]).
#[derive(Clone)]
pub struct Served {
    pub(super) name: String,
    mailbox: Arc<Mailbox>,
}

impl fmt::Debug for Served {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Served").field("name", &self.name).finish()
    }
}

/// Where the connections to a [`Served`] program wait for it.
pub struct ServedListener {
    mailbox: Arc<Mailbox>,
}

/// A program of the host in this process that the guest calls `name`, and where it takes the
/// guest's connections. Give the first to the kernel ([`crate::start::Options`]), and serve the
/// second.
pub fn served(name: &str) -> (Served, ServedListener) {
    let mailbox = Arc::new(Mailbox::default());
    (
        Served {
            name: name.to_owned(),
            mailbox: Arc::clone(&mailbox),
        },
        ServedListener { mailbox },
    )
}

#[derive(Default)]
struct Mailbox {
    waiting: Mutex<(VecDeque<Box<dyn Connection>>, bool)>,
    came: Condvar,
}

impl Mailbox {
    fn lock(&self) -> MutexGuard<'_, (VecDeque<Box<dyn Connection>>, bool)> {
        self.waiting.lock().unwrap_or_else(|held| held.into_inner())
    }
}

impl Listener for ServedListener {
    fn accept(&mut self, timeout: Option<Duration>) -> Result<Box<dyn Connection>, TransportError> {
        let until = timeout.map(|timeout| Instant::now() + timeout);
        let mut waiting = self.mailbox.lock();
        loop {
            if waiting.1 {
                return Err(TransportError::Closed);
            }
            if let Some(connection) = waiting.0.pop_front() {
                return Ok(connection);
            }
            waiting = match until {
                None => (self.mailbox.came.wait(waiting)).unwrap_or_else(|held| held.into_inner()),
                Some(until) => {
                    let left = until.saturating_duration_since(Instant::now());
                    if left.is_zero() {
                        return Err(TransportError::Timeout);
                    }
                    (self.mailbox.came.wait_timeout(waiting, left))
                        .unwrap_or_else(|held| held.into_inner())
                        .0
                }
            };
        }
    }

    fn closer(&self) -> Closer {
        let mailbox = Arc::clone(&self.mailbox);
        Closer::new(move || {
            let waiting = {
                let mut waiting = mailbox.lock();
                waiting.1 = true;
                std::mem::take(&mut waiting.0)
            };
            mailbox.came.notify_all();
            // Those nobody took end now, which their guest's side sees.
            drop(waiting);
        })
    }
}

/// Memory a connection's two sides map: pieces of the kernel's that the host shows side by side.
/// Once it is dropped, the host has let go of them, and the kernel hears so.
pub(super) struct Region {
    memory: Option<Box<dyn SharedMemory>>,
    /// What the kernel gave to know the pieces by, and who tells it; none once it is not to hear.
    cookie: Option<(u64, Weak<Shared>)>,
}

impl Region {
    pub(super) fn new(memory: Box<dyn SharedMemory>, cookie: u64, links: Weak<Shared>) -> Self {
        Region {
            memory: Some(memory),
            cookie: Some((cookie, links)),
        }
    }

    /// Lets go of the memory without telling the kernel: it was refused, so the kernel frees the
    /// pieces itself.
    fn refused(mut self) {
        self.cookie = None;
    }
}

impl SharedMemory for Region {
    fn as_ptr(&self) -> *mut u8 {
        (self.memory.as_ref()).map_or(std::ptr::null_mut(), |memory| memory.as_ptr())
    }

    fn len(&self) -> usize {
        (self.memory.as_ref()).map_or(0, |memory| memory.len())
    }
}

impl Drop for Region {
    fn drop(&mut self) {
        // The view goes first: the kernel may hand the pages out again once it hears.
        drop(self.memory.take());
        if let Some((cookie, links)) = self.cookie.take() {
            if let Some(links) = links.upgrade() {
                links.let_go(cookie);
            }
        }
    }
}

/// Bytes of the kernel's that the program reads, there until it says it has, and the link whose
/// room they are in, which is kept until then too: the guest may have closed the connection
/// meanwhile, and what it sent still goes.
struct Came(*const u8, usize, Arc<Link>);

// SAFETY: the bytes are the connection's room, which the link keeps for them until `went`.
unsafe impl Send for Came {}

/// A frame the program sends, where the program has it, until the kernel has taken all of it; or
/// only the mark of one in the shared memory, which is all head.
struct Piece {
    number: u64,
    head: [u8; MARK_LEN],
    head_length: usize,
    body: *const u8,
    body_length: usize,
    taken: usize,
}

// SAFETY: `body` is the sender's frame, which it keeps and does not change until the piece is
// gone from the queue: it waits for that. A piece that is only a mark has no body (null, and no
// length), so its sender does not wait.
unsafe impl Send for Piece {}

impl Piece {
    fn length(&self) -> usize {
        self.head_length + self.body_length
    }
}

struct Flow {
    /// What the guest sent and the program has not read yet.
    incoming: Option<Came>,
    queue: VecDeque<Piece>,
    numbers: u64,
    /// The kernel has room for what the program sends, and waits to hear of it.
    wanted: bool,
    guest_gone: bool,
    host_gone: bool,
    region: Option<Arc<Region>>,
    layout: Option<Layout>,
    sending: Sending,
}

/// What a connection's two sides share: the link the guest has, and the program's side.
pub(super) struct Pipe {
    flow: Mutex<Flow>,
    changed: Condvar,
    link: Weak<Link>,
}

impl Pipe {
    pub(super) fn new(link: &Arc<Link>) -> Arc<Pipe> {
        Arc::new(Pipe {
            flow: Mutex::new(Flow {
                incoming: None,
                queue: VecDeque::new(),
                numbers: 0,
                wanted: false,
                guest_gone: false,
                host_gone: false,
                region: None,
                layout: None,
                sending: Sending::default(),
            }),
            changed: Condvar::new(),
            link: Arc::downgrade(link),
        })
    }

    fn flow(&self) -> MutexGuard<'_, Flow> {
        self.flow.lock().unwrap_or_else(|held| held.into_inner())
    }

    fn wait<'a>(
        &self,
        flow: MutexGuard<'a, Flow>,
        until: Option<Instant>,
    ) -> Result<MutexGuard<'a, Flow>, TransportError> {
        match until {
            None => Ok((self.changed.wait(flow)).unwrap_or_else(|held| held.into_inner())),
            Some(until) => {
                let left = until.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    return Err(TransportError::Timeout);
                }
                Ok((self.changed.wait_timeout(flow, left))
                    .unwrap_or_else(|held| held.into_inner())
                    .0)
            }
        }
    }

    /// The memory the guest made for this connection, and how it is laid out, once it has.
    fn shared(flow: &mut Flow) -> Option<(Arc<Region>, Layout)> {
        let region = flow.region.clone()?;
        if flow.layout.is_none() {
            flow.layout = Layout::read(&*region);
        }
        Some((region, flow.layout.clone()?))
    }

    /// Sends the frame `parts` make. One that goes in the memory the guest shares is written
    /// there straight from the parts, and only its mark is queued, which is the queue's own, so
    /// nothing waits for the kernel to take it. One that goes on the stream waits where it is
    /// until the kernel has all of it, as the program would wait for a full pipe, or, when `wait`
    /// is false, is not sent: `Ok(false)`.
    fn send_parts(&self, parts: &[&[u8]], wait: bool) -> Result<bool, TransportError> {
        let length = parts.iter().map(|part| part.len()).sum::<usize>();
        check_frame_len(length)?;
        let mut flow = self.flow();
        if flow.host_gone || flow.guest_gone {
            return Err(TransportError::Closed);
        }
        let mark = Self::shared(&mut flow).and_then(|(region, layout)| {
            (flow.sending).put_parts(&*region, &layout, End::Other, parts)
        });
        if let Some(mark) = mark {
            let number = flow.numbers;
            flow.numbers += 1;
            flow.queue.push_back(Piece {
                number,
                head: mark,
                head_length: MARK_LEN,
                body: std::ptr::null(),
                body_length: 0,
                taken: 0,
            });
            let wanted = std::mem::take(&mut flow.wanted);
            drop(flow);
            if let Some(link) = self.link.upgrade().filter(|_| wanted) {
                link.stirred();
            }
            return Ok(true);
        }
        if !wait {
            return Ok(false);
        }
        let joined;
        let frame: &[u8] = match parts {
            [one] => one,
            _ => {
                joined = parts.concat();
                &joined
            }
        };
        let mut head = [0u8; MARK_LEN];
        head[..4].copy_from_slice(&(frame.len() as u32).to_le_bytes());
        let number = flow.numbers;
        flow.numbers += 1;
        flow.queue.push_back(Piece {
            number,
            head,
            head_length: 4,
            body: frame.as_ptr(),
            body_length: frame.len(),
            taken: 0,
        });
        loop {
            if (flow.queue.front()).is_none_or(|first| first.number > number) {
                return Ok(true);
            }
            if flow.host_gone || flow.guest_gone {
                flow.queue.retain(|piece| piece.number != number);
                return Err(TransportError::Closed);
            }
            if flow.wanted {
                flow.wanted = false;
                drop(flow);
                if let Some(link) = self.link.upgrade() {
                    link.stirred();
                }
                flow = self.flow();
                continue;
            }
            flow = self.wait(flow, None)?;
        }
    }

    /// The program's side ends: the guest reads the end, and what it sends goes nowhere.
    fn close(&self) {
        let mut flow = self.flow();
        if flow.host_gone {
            return;
        }
        flow.host_gone = true;
        let unread = flow.incoming.take();
        let wanted = std::mem::take(&mut flow.wanted);
        drop(flow);
        self.changed.notify_all();
        if let Some(Came(_, _, link)) = unread {
            link.went(0);
        }
        if let Some(link) = self.link.upgrade().filter(|_| wanted) {
            link.stirred();
        }
    }
}

/// The guest's side of a [`Pipe`], as the link carries it.
pub(super) struct ServedCarrier(pub(super) Arc<Pipe>);

impl super::Carrier for ServedCarrier {
    fn read(&self, _: &Arc<Link>, _: *mut u8, _: usize) -> Result<(), i32> {
        let mut flow = self.0.flow();
        if flow.host_gone {
            // Nobody is there to say so later: the end is now.
            return Err(0);
        }
        flow.wanted = true;
        drop(flow);
        self.0.changed.notify_all();
        Ok(())
    }

    fn write(&self, link: &Arc<Link>, from: *const u8, length: usize) -> Result<(), i32> {
        let mut flow = self.0.flow();
        if flow.host_gone {
            return Err(GONE);
        }
        flow.incoming = Some(Came(from, length, Arc::clone(link)));
        drop(flow);
        self.0.changed.notify_all();
        Ok(())
    }

    fn watches(&self) -> bool {
        true
    }

    fn take(&self, to: *mut u8, room: usize) -> Result<Option<usize>, i32> {
        let mut flow = self.0.flow();
        if flow.host_gone {
            return Ok(Some(0));
        }
        let mut count = 0;
        while count < room {
            let Some(piece) = flow.queue.front_mut() else {
                break;
            };
            let length = (piece.length() - piece.taken).min(room - count);
            // Head, then body: copy what is left of each, as far as there is room.
            let mut left = length;
            let mut put = 0;
            if piece.taken < piece.head_length {
                let part = (piece.head_length - piece.taken).min(left);
                // SAFETY: `to` has `room` bytes for the kernel, of which `count + put` are used.
                unsafe {
                    std::ptr::copy_nonoverlapping(
                        piece.head.as_ptr().add(piece.taken),
                        to.add(count),
                        part,
                    )
                };
                piece.taken += part;
                put += part;
                left -= part;
            }
            if left > 0 {
                let at = piece.taken - piece.head_length;
                // SAFETY: the sender's frame, which it keeps until the piece is gone, and room
                // as above.
                unsafe {
                    std::ptr::copy_nonoverlapping(piece.body.add(at), to.add(count + put), left)
                };
                piece.taken += left;
                put += left;
            }
            count += put;
            if piece.taken == piece.length() {
                flow.queue.pop_front();
            }
        }
        drop(flow);
        self.0.changed.notify_all();
        Ok((count > 0).then_some(count))
    }

    fn cancel(&self) {
        self.0.flow().guest_gone = true;
        self.0.changed.notify_all();
    }

    fn served(&self) -> Option<&Arc<Pipe>> {
        Some(&self.0)
    }

    fn close(&self) {
        let region = {
            let mut flow = self.0.flow();
            flow.guest_gone = true;
            flow.region.take()
        };
        self.0.changed.notify_all();
        // The program may hold it still; the kernel hears once it lets go too.
        drop(region);
    }
}

impl Pipe {
    /// Whether the guest may make memory for the connection: `Err` when it has some already, or
    /// has ended.
    pub(super) fn may_share(&self) -> Result<(), i32> {
        let flow = self.flow();
        match flow.region.is_some() || flow.guest_gone {
            true => Err(16),
            false => Ok(()),
        }
    }

    /// The guest made memory for the connection. `Err` gives it back when the connection has
    /// some already, or has ended.
    pub(super) fn share(&self, region: Region) -> Result<(), i32> {
        let mut flow = self.flow();
        if flow.region.is_some() || flow.guest_gone {
            drop(flow);
            region.refused();
            return Err(16);
        }
        flow.region = Some(Arc::new(region));
        Ok(())
    }
}

/// A frame of the guest's where it lies in the memory both sides map, for as long as someone
/// holds it. Once nobody does, the guest hears it may write there again.
struct Lying {
    region: Arc<Region>,
    taking: Arc<Mutex<Taking>>,
    at: u64,
    offset: usize,
    length: usize,
}

impl AsRef<[u8]> for Lying {
    fn as_ref(&self) -> &[u8] {
        // SAFETY: inside the guest's part of the memory, as `frames::locate` checked, which stays
        // mapped while `region` lives, and which the guest does not write before this is dropped
        // and it hears so. A guest that writes there anyway spoils only its own frame.
        unsafe { std::slice::from_raw_parts(self.region.as_ptr().add(self.offset), self.length) }
    }
}

impl Drop for Lying {
    fn drop(&mut self) {
        let upto = (self.taking.lock())
            .unwrap_or_else(|held| held.into_inner())
            .release(self.at);
        if let Some(upto) = upto {
            frames::set_taken(&*self.region, End::Other, upto);
        }
    }
}

/// The program's side of a connection.
pub(super) struct ServedConnection {
    pipe: Arc<Pipe>,
    /// What came and is not a whole frame yet.
    pending: Vec<u8>,
    /// The guest's frames in the shared memory that are held where they lie.
    taking: Arc<Mutex<Taking>>,
}

impl ServedConnection {
    pub(super) fn new(pipe: Arc<Pipe>) -> Self {
        ServedConnection {
            pipe,
            pending: Vec::new(),
            taking: Arc::default(),
        }
    }

    /// The next whole frame among what came, if there is one. One in the shared memory stays
    /// where it is: the bytes are that memory, held until they are dropped.
    fn frame(&mut self) -> Result<Option<Bytes>, TransportError> {
        let Some(word) = self.pending.get(..4) else {
            return Ok(None);
        };
        let word = u32::from_le_bytes([word[0], word[1], word[2], word[3]]);
        if word & IN_MEMORY != 0 {
            let Some(at) = self.pending.get(4..MARK_LEN) else {
                return Ok(None);
            };
            let at = u64::from_le_bytes(at.try_into().unwrap_or_default());
            let length = (word & !IN_MEMORY) as usize;
            let shared = Pipe::shared(&mut self.pipe.flow());
            let taking = &self.taking;
            let frame = shared
                .and_then(|(region, layout)| {
                    let offset = frames::locate(&layout, End::Other, length, at)?;
                    let held = (taking.lock())
                        .unwrap_or_else(|held| held.into_inner())
                        .hold(at, length);
                    held.then(|| {
                        Bytes::from_owner(Lying {
                            region,
                            taking: Arc::clone(taking),
                            at,
                            offset,
                            length,
                        })
                    })
                })
                .ok_or_else(|| TransportError::Io {
                    kind: std::io::ErrorKind::InvalidData,
                    message: "the guest named a frame where its shared memory has none".into(),
                })?;
            self.pending.drain(..MARK_LEN);
            return Ok(Some(frame));
        }
        let length = word as usize;
        check_frame_len(length)?;
        if self.pending.len() < 4 + length {
            return Ok(None);
        }
        let frame = Bytes::from(self.pending[4..4 + length].to_vec());
        self.pending.drain(..4 + length);
        Ok(Some(frame))
    }
}

impl Connection for ServedConnection {
    fn send(&mut self, frame: &[u8]) -> Result<(), TransportError> {
        self.pipe.send_parts(&[frame], true).map(drop)
    }

    fn send_parts(&mut self, parts: &[&[u8]]) -> Result<(), TransportError> {
        self.pipe.send_parts(parts, true).map(drop)
    }

    fn recv(&mut self, timeout: Option<Duration>) -> Result<Vec<u8>, TransportError> {
        self.recv_bytes(timeout).map(Vec::from)
    }

    fn recv_bytes(&mut self, timeout: Option<Duration>) -> Result<Bytes, TransportError> {
        let until = timeout.map(|timeout| Instant::now() + timeout);
        loop {
            if let Some(frame) = self.frame()? {
                return Ok(frame);
            }
            let mut flow = self.pipe.flow();
            loop {
                if flow.host_gone {
                    return Err(TransportError::Closed);
                }
                if flow.incoming.is_some() || flow.guest_gone {
                    break;
                }
                flow = self.pipe.wait(flow, until)?;
            }
            let Some(Came(from, length, link)) = flow.incoming.take() else {
                return Err(TransportError::Closed);
            };
            drop(flow);
            // SAFETY: the bytes the link asked to have written, which it keeps until `went`.
            self.pending
                .extend_from_slice(unsafe { std::slice::from_raw_parts(from, length) });
            link.went(length);
        }
    }

    fn close(&mut self) {
        self.pipe.close();
    }

    fn try_clone_sender(&self) -> Option<Box<dyn FrameSender>> {
        Some(Box::new(ServedSender(Arc::clone(&self.pipe))))
    }

    fn closer(&self) -> Result<Closer, TransportError> {
        let pipe = Arc::clone(&self.pipe);
        Ok(Closer::new(move || pipe.close()))
    }

    fn shared_memory(&self) -> Option<Arc<dyn SharedMemory>> {
        let region = self.pipe.flow().region.clone()?;
        Some(region)
    }
}

impl Drop for ServedConnection {
    fn drop(&mut self) {
        self.pipe.close();
    }
}

struct ServedSender(Arc<Pipe>);

impl FrameSender for ServedSender {
    fn send(&mut self, frame: &[u8]) -> Result<(), TransportError> {
        self.0.send_parts(&[frame], true).map(drop)
    }

    fn send_parts(&mut self, parts: &[&[u8]]) -> Result<(), TransportError> {
        self.0.send_parts(parts, true).map(drop)
    }

    fn try_send_parts(&mut self, parts: &[&[u8]]) -> Result<bool, TransportError> {
        self.0.send_parts(parts, false)
    }
}

impl Served {
    /// Hands the program a new connection, whose guest's side is `link`. `false` when the program
    /// takes none any more.
    pub(super) fn hand(&self, pipe: Arc<Pipe>) -> bool {
        let connection = Box::new(ServedConnection::new(pipe));
        let mut waiting = self.mailbox.lock();
        if waiting.1 {
            drop(waiting);
            // Its end is the program's side closing, which the guest reads.
            drop(connection);
            return false;
        }
        waiting.0.push_back(connection);
        drop(waiting);
        self.mailbox.came.notify_all();
        true
    }

    /// Whether the program takes connections still.
    pub(super) fn open(&self) -> bool {
        !self.mailbox.lock().1
    }
}
