//! A program of the host in the kernel's own process, which the guest reaches by name: a device
//! of the guest that this process uses itself, with no pipe and no other program between them.

use dsx_kernel::links::served::{served, ServedListener};
use dsx_kernel::links::{Links, BROKEN, BYTES, ENDED, MADE, SPACE};
use dsx_transport::shared::{self as frames, End, Layout, Sending, IN_MEMORY, MARK_LEN};
use dsx_transport::{Listener, SharedMemory, TransportError};
use std::sync::atomic::AtomicU64;
use std::sync::mpsc::{channel, Receiver};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const SOON: Duration = Duration::from_secs(10);

/// Memory of this process that stands for the pages a guest's program maps.
struct Pages(Arc<Box<[AtomicU64]>>);

impl SharedMemory for Pages {
    fn as_ptr(&self) -> *mut u8 {
        self.0.as_ptr().cast_mut().cast()
    }
    fn len(&self) -> usize {
        self.0.len() * 8
    }
}

/// The kernel's side, with the host's word that there is something to look at.
struct Guest {
    links: Links,
    raised: Receiver<()>,
    /// The memory the kernel's pieces are, as both sides see it.
    pages: Arc<Box<[AtomicU64]>>,
}

impl Guest {
    fn new(name: &str, bytes: usize) -> (Self, ServedListener) {
        let (raise, raised) = channel();
        let raise = Mutex::new(raise);
        let (program, listener) = served(name);
        let pages: Arc<Box<[AtomicU64]>> =
            Arc::new((0..bytes / 8).map(|_| AtomicU64::new(0)).collect());
        let shown = Arc::clone(&pages);
        let links = Links::new(&[], move || {
            let _ = raise.lock().unwrap().send(());
        })
        .with_served(
            &[program],
            Some(Box::new(move |pieces: &[u64]| {
                assert_eq!(pieces.len() * 64 * 1024, shown.len() * 8);
                Ok(Box::new(Pages(Arc::clone(&shown))) as Box<dyn SharedMemory>)
            })),
        );
        (
            Self {
                links,
                raised,
                pages,
            },
            listener,
        )
    }

    fn memory(&self) -> Pages {
        Pages(Arc::clone(&self.pages))
    }

    /// Sleeps, as a thread of the guest does, until the connection is in one of `states`.
    fn wait(&self, link: u64, states: u64) -> u64 {
        loop {
            let state = self.links.state(link);
            if state & states != 0 {
                return state;
            }
            self.raised.recv_timeout(SOON).expect("nobody was told");
            let mut news = [0; 4];
            while self.links.news(&mut news) > 0 {}
        }
    }

    fn send(&self, link: u64, mut bytes: &[u8]) {
        while !bytes.is_empty() {
            assert_eq!(self.wait(link, SPACE | BROKEN) & BROKEN, 0);
            let (to, room) = self.links.space(link);
            let count = room.min(bytes.len());
            // SAFETY: the room is this side's until it says `sent`.
            unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), to, count) };
            self.links.sent(link, count);
            bytes = &bytes[count..];
        }
    }

    fn receive(&self, link: u64, length: usize) -> Vec<u8> {
        let mut bytes = Vec::new();
        while bytes.len() < length && self.wait(link, BYTES | ENDED) & BYTES != 0 {
            let (from, count) = self.links.waiting(link);
            let count = count.min(length - bytes.len());
            // SAFETY: the bytes stay until this side says `taken`.
            bytes.extend_from_slice(unsafe { std::slice::from_raw_parts(from, count) });
            self.links.taken(link, count);
        }
        bytes
    }

    /// The frames the guest's program reads, as its device's code would.
    fn frame(&self, link: u64, layout: Option<&Layout>) -> Vec<u8> {
        let word = self.receive(link, 4);
        let word = u32::from_le_bytes(word.try_into().unwrap());
        if word & IN_MEMORY == 0 {
            return self.receive(link, word as usize);
        }
        let at = self.receive(link, MARK_LEN - 4);
        let at = u64::from_le_bytes(at.try_into().unwrap());
        let length = (word & !IN_MEMORY) as usize;
        frames::take(&self.memory(), layout.unwrap(), End::Maker, length, at).unwrap()
    }
}

fn framed(frame: &[u8]) -> Vec<u8> {
    [&(frame.len() as u32).to_le_bytes()[..], frame].concat()
}

fn pattern(length: usize, seed: u8) -> Vec<u8> {
    (0..length).map(|at| (at % 251) as u8 ^ seed).collect()
}

#[test]
fn fr26_a_device_in_the_kernels_process_answers_at_once_and_hears_the_guest() {
    let (guest, mut listener) = Guest::new("sensors", 64 * 1024);
    assert_eq!(guest.links.name(0), Some("sensors"));
    let link = guest.links.open(b"sensors").unwrap();
    // No program of another process had to answer.
    assert_ne!(guest.links.state(link) & MADE, 0);
    let mut connection = listener.accept(Some(SOON)).unwrap();
    // More than the connection's room each way, so each side waits for the other.
    let asked = pattern(100_000, 1);
    let device = std::thread::spawn(move || {
        let came = connection.recv(Some(SOON)).unwrap();
        connection.send(&pattern(70_000, 2)).unwrap();
        (came, connection)
    });
    guest.send(link, &framed(&asked));
    assert_eq!(guest.frame(link, None), pattern(70_000, 2));
    let (came, mut connection) = device.join().unwrap();
    assert_eq!(came, asked);
    // The device's end is the guest's end of the stream.
    connection.close();
    assert_eq!(guest.wait(link, ENDED) & BYTES, 0);
    guest.links.close(link);
}

#[test]
fn fr26_the_guest_closing_ends_the_devices_connection() {
    let (guest, mut listener) = Guest::new("camera", 64 * 1024);
    let link = guest.links.open(b"camera").unwrap();
    let mut connection = listener.accept(Some(SOON)).unwrap();
    guest.send(link, &framed(b"last"));
    guest.links.close(link);
    assert_eq!(connection.recv(Some(SOON)).unwrap(), b"last");
    assert!(matches!(
        connection.recv(Some(SOON)),
        Err(TransportError::Closed)
    ));
    assert!(matches!(
        connection.send(b"nobody"),
        Err(TransportError::Closed)
    ));
}

#[test]
fn d5_large_frames_go_through_memory_both_sides_map_and_it_is_let_go_after_both() {
    let bytes = 4 * 64 * 1024;
    let (guest, mut listener) = Guest::new("audio", bytes);
    let link = guest.links.open(b"audio").unwrap();
    let mut connection = listener.accept(Some(SOON)).unwrap();
    assert!(connection.shared_memory().is_none());
    // The guest's program maps the socket and lays the memory out, before it sends anything.
    guest
        .links
        .share(link, &[0, 65536, 131072, 196608], 0xfeed)
        .unwrap();
    let layout = Layout::write(&guest.memory(), 120 * 1024, 120 * 1024).unwrap();
    // Once is all.
    assert!(guest.links.share(link, &[0], 0xbad).is_err());
    let shared = connection
        .shared_memory()
        .expect("the device sees the memory");
    assert_eq!(shared.len(), bytes);

    // The guest's sound goes as a mark of 12 bytes on the stream, and its bytes in the memory.
    let sound = pattern(48_000, 3);
    let mark = Sending::default()
        .put(&guest.memory(), &layout, End::Maker, &sound)
        .unwrap();
    guest.send(link, &mark);
    assert_eq!(connection.recv(Some(SOON)).unwrap(), sound);
    // A picture from the device comes the same way, and a small frame on the stream.
    let picture = pattern(100_000, 4);
    let mut sender = connection.try_clone_sender().unwrap();
    let device = std::thread::spawn({
        let picture = picture.clone();
        move || {
            sender.send(&picture).unwrap();
            sender.send(b"small").unwrap();
        }
    });
    assert_eq!(guest.frame(link, Some(&layout)), picture);
    assert_eq!(guest.frame(link, Some(&layout)), b"small");
    device.join().unwrap();

    // The kernel keeps its pieces until the device and the connection have both let go.
    let mut gone = [0; 4];
    guest.links.close(link);
    assert_eq!(guest.links.shares_gone(&mut gone), 0);
    drop(connection);
    assert_eq!(guest.links.shares_gone(&mut gone), 0);
    drop(shared);
    assert_eq!(guest.links.shares_gone(&mut gone), 1);
    assert_eq!(gone[0], 0xfeed);
}

#[test]
fn fr26_a_program_of_another_process_shares_no_memory() {
    let (guest, _listener) = Guest::new("video", 64 * 1024);
    // A connection that is not to a device in this process has no memory to share.
    assert_eq!(guest.links.share(12345, &[0], 1), Err(95));
}

#[test]
fn fr26_a_device_that_takes_no_connections_ends_the_guests_at_once() {
    let (guest, listener) = Guest::new("video", 64 * 1024);
    listener.closer().close();
    let link = guest.links.open(b"video").unwrap();
    assert_ne!(guest.wait(link, ENDED) & BROKEN, 0);
}

#[test]
fn d5_a_frame_in_the_memory_reaches_the_device_where_it_lies_and_is_taken_once_dropped() {
    use std::sync::atomic::Ordering;
    let bytes = 2 * 64 * 1024;
    let (guest, mut listener) = Guest::new("audio", bytes);
    let link = guest.links.open(b"audio").unwrap();
    let mut connection = listener.accept(Some(SOON)).unwrap();
    guest.links.share(link, &[0, 65536], 0xcafe).unwrap();
    let layout = Layout::write(&guest.memory(), 60 * 1024, 60 * 1024).unwrap();
    let shared = connection.shared_memory().unwrap();
    let span = shared.as_ptr() as usize..shared.as_ptr() as usize + shared.len();

    let sound = pattern(3840, 5);
    let mut sending = Sending::default();
    let mark = sending
        .put(&guest.memory(), &layout, End::Maker, &sound)
        .unwrap();
    guest.send(link, &mark);
    let came = connection.recv_bytes(Some(SOON)).unwrap();
    assert_eq!(&came[..], &sound[..]);
    // Not a copy: the bytes are the memory the guest wrote them in.
    assert!(span.contains(&(came.as_ptr() as usize)));
    // The guest hears it may write there again only once the device has dropped them.
    let maker_taken = || guest.pages[5].load(Ordering::Acquire);
    assert_eq!(maker_taken(), 0);
    let kept = came.slice(100..200);
    drop(came);
    assert_eq!(maker_taken(), 0);
    drop(kept);
    assert_eq!(maker_taken(), sound.len() as u64);

    // A frame of parts from the device is written into the memory straight from them, and one
    // that could only go on the stream, where it would wait for the guest, is not sent by a sender
    // that must not wait.
    let (head, picture) = (b"head".to_vec(), pattern(20_000, 6));
    let mut sender = connection.try_clone_sender().unwrap();
    assert!(sender.try_send_parts(&[&head, &picture]).unwrap());
    assert_eq!(
        guest.frame(link, Some(&layout)),
        [head.clone(), picture.clone()].concat()
    );
    assert!(!sender.try_send_parts(&[b"small"]).unwrap());
    drop(sender);
    drop(connection);
    drop(shared);
    guest.links.close(link);
}
