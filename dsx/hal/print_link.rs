//! Print documents through links of their own, where the guest's kernel is a program of the host:
//! the memory of each document is the agent's link memory, which the window manager takes.
//!
//! The agent does not know how large an app's document is until the app has written it, so it
//! makes the document's memory in parts, as the document grows ([`part_bytes`]): for each part it
//! opens the host's `print` link ([`LINK_NAME`]) again and maps the connection's memory before it
//! sends anything, so the kernel gives the pages to the window manager, which takes them
//! (`dsx_kernel::links::lent`). Memory is made only as the document needs it, one part ahead at
//! most, and nothing is reserved beforehand.
//!
//! The first part starts with the print documents' header ([`crate::print_region::write_header`],
//! with the id the layout named and the first part's length), and the document starts at
//! [`SLOTS_START`]; every part after it holds only the document, which goes on where the part
//! before ended. On each connection the agent sends the document's id and the part's number, each
//! in eight bytes, lowest first. The window manager files the part under them and answers
//! [`FILED`]; the agent says the document lies in its slot only once every part is filed, so the
//! window manager has it by the time the service names it. When the dialog takes the document, the
//! window manager maps the parts side by side ([`Part::join`]): nothing copies the document.
//!
//! The window manager keeps a document's memory until its dialog lets go of it, then ends the
//! part's connections, so the agent lets go too and the pages go back to the host. A connection the
//! agent ends first (a newer layout replaced the document before it was named, or the job ended)
//! takes its part out of the registry unless the dialog has the document already.

use std::collections::{BTreeMap, HashMap};
use std::io::{Read, Write};
use std::sync::{Arc, Mutex};

use crate::print::MAX_PRINT_BYTES;
use crate::print_region::{read_header, SLOTS_START};
use crate::video_slots::SharedRegion;

/// The link the agent opens for each part of a print document: the guest's `/dev/host-print`.
pub const LINK_NAME: &str = "print";

/// What the window manager answers once it filed a part.
pub const FILED: u8 = 1;

const MIB: usize = 1024 * 1024;

/// The largest part: a document past a few MiB grows by this much at a time, so what is made
/// ahead of what the app wrote stays below it.
pub const PART_BYTES_MOST: usize = 8 * MIB;

/// The bytes part `index` of a document's memory has: 1 MiB for each of the first two (the first
/// holds the header too), then twice the one before, up to [`PART_BYTES_MOST`]. Each is a whole
/// number of the pieces the kernel lends, so a part starts where the one before ends. `None` past
/// the last part a document of [`MAX_PRINT_BYTES`] needs.
pub fn part_bytes(index: u64) -> Option<usize> {
    let mut made = 0usize;
    for at in 0..=index {
        if made >= SLOTS_START + MAX_PRINT_BYTES as usize {
            return None;
        }
        let bytes = match at {
            0 | 1 => MIB,
            _ => (MIB << (at - 1)).min(PART_BYTES_MOST),
        };
        if at == index {
            return Some(bytes);
        }
        made += bytes;
    }
    None
}

/// Ends a connection from the window manager's side.
pub type Close = Box<dyn FnOnce() + Send>;

/// The memory of one part as the window manager took it, not mapped yet.
pub trait Part: Send + 'static {
    /// How many bytes the agent mapped.
    fn len(&self) -> usize;

    /// Whether there is nothing. There always is something.
    fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The parts, in their order, mapped side by side as one memory.
    fn join(parts: Vec<Self>) -> Result<Arc<dyn SharedRegion>, String>
    where
        Self: Sized;
}

/// The documents whose memory came through links of their own, as the print follower takes them.
pub trait DocumentLinks: Send + Sync {
    /// The memory of document `id`, which the dialog reads from now on, or why it cannot be read;
    /// `None` when no such document came. Its connections end once the last reference to what
    /// this gives goes.
    fn take(&self, id: u64) -> Option<Result<Arc<dyn SharedRegion>, String>>;
}

/// The parts of the documents the guest's agent made, by the id each one's header carries, until
/// the window manager's dialog takes them.
pub struct PrintLinks<P: Part> {
    filed: Mutex<HashMap<u64, BTreeMap<u64, Filed<P>>>>,
}

struct Filed<P> {
    memory: P,
    close: Close,
    /// Which connection it came on, so the end of another one with the same id leaves it.
    connection: u64,
}

/// A document's memory as the dialog holds it: once the last reference goes, its connections end
/// and the agent lets go of the memory too.
struct Held {
    memory: Arc<dyn SharedRegion>,
    close: Mutex<Vec<Close>>,
}

impl SharedRegion for Held {
    fn as_ptr(&self) -> *mut u8 {
        self.memory.as_ptr()
    }

    fn len(&self) -> usize {
        self.memory.len()
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        let close = std::mem::take(&mut *self.close.lock().unwrap_or_else(|e| e.into_inner()));
        for close in close {
            close();
        }
    }
}

impl<P: Part> PrintLinks<P> {
    pub fn new() -> Arc<PrintLinks<P>> {
        Arc::new(PrintLinks {
            filed: Mutex::new(HashMap::new()),
        })
    }

    fn filed(&self) -> std::sync::MutexGuard<'_, HashMap<u64, BTreeMap<u64, Filed<P>>>> {
        self.filed.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Serves one connection the agent made, whose memory this process took as `memory`: reads
    /// the document's id and the part's number, checks the part's length, files it and answers
    /// [`FILED`], then waits for the connection to end and takes the part out of the registry
    /// unless the dialog has its document. `close` ends the connection from this side. It blocks
    /// until the connection ends: the platform calls it on a thread of the connection's.
    pub fn serve_part(
        &self,
        memory: P,
        connection: &mut (impl Read + Write + ?Sized),
        close: Close,
    ) -> Result<(), String> {
        let mut said = [0u8; 16];
        connection
            .read_exact(&mut said)
            .map_err(|e| format!("the agent named no document: {e}"))?;
        let id = u64::from_le_bytes(said[..8].try_into().expect("eight bytes"));
        let part = u64::from_le_bytes(said[8..].try_into().expect("eight bytes"));
        if id == 0 {
            return Err("the agent named no document".into());
        }
        match part_bytes(part) {
            Some(bytes) if bytes == memory.len() => {}
            Some(bytes) => {
                return Err(format!(
                    "part {part} of document {id:x} has {} bytes, not {bytes}",
                    memory.len()
                ))
            }
            None => return Err(format!("document {id:x} has too many parts")),
        }
        static CONNECTIONS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let number = CONNECTIONS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        // A part of the same id and number is the same layout's again: the newer one replaces it.
        let replaced = self.filed().entry(id).or_default().insert(
            part,
            Filed {
                memory,
                close,
                connection: number,
            },
        );
        if let Some(replaced) = replaced {
            (replaced.close)();
        }
        connection
            .write_all(&[FILED])
            .and_then(|()| connection.flush())
            .map_err(|e| format!("the agent went before its document was filed: {e}"))?;
        // Nothing more comes from the agent: a read returns at the connection's end.
        let mut rest = [0u8; 64];
        while matches!(connection.read(&mut rest), Ok(count) if count > 0) {}
        let mut filed = self.filed();
        if let Some(parts) = filed.get_mut(&id) {
            if parts
                .get(&part)
                .is_some_and(|filed| filed.connection == number)
            {
                parts.remove(&part);
            }
            if parts.is_empty() {
                filed.remove(&id);
            }
        }
        Ok(())
    }

    /// Whether document `id` has a part filed and is not taken yet.
    pub fn has(&self, id: u64) -> bool {
        self.filed().contains_key(&id)
    }
}

impl<P: Part> DocumentLinks for PrintLinks<P> {
    fn take(&self, id: u64) -> Option<Result<Arc<dyn SharedRegion>, String>> {
        let parts = self.filed().remove(&id)?;
        let mut memories = Vec::with_capacity(parts.len());
        let mut close = Vec::with_capacity(parts.len());
        let mut whole = true;
        for (expected, (number, part)) in parts.into_iter().enumerate() {
            whole &= number == expected as u64;
            memories.push(part.memory);
            close.push(part.close);
        }
        // Whatever becomes of it, the connections end with what the dialog holds.
        let held = |memory: Arc<dyn SharedRegion>, close: Vec<Close>| -> Arc<dyn SharedRegion> {
            Arc::new(Held {
                memory,
                close: Mutex::new(close),
            })
        };
        if !whole {
            close.into_iter().for_each(|close| close());
            return Some(Err(format!("a part of document {id:x} is missing")));
        }
        let memory = match P::join(memories) {
            Ok(memory) => held(memory, close),
            Err(why) => {
                close.into_iter().for_each(|close| close());
                return Some(Err(why));
            }
        };
        if memory.len() <= SLOTS_START {
            return Some(Err(format!("document {id:x} has no room past its header")));
        }
        // SAFETY: the memory is longer than its header and lives as long as `memory`.
        let header = unsafe { std::slice::from_raw_parts(memory.as_ptr(), 24) };
        match read_header(header) {
            Some((carried, _)) if carried == id => Some(Ok(memory)),
            _ => Some(Err(format!(
                "the agent's memory does not carry document {id:x}"
            ))),
        }
    }
}

#[cfg(any(windows, target_os = "linux"))]
impl PrintLinks<dsx_kernel::links::lent::Pieces> {
    /// Serves one connection of the agent's to the `print` link, from its first byte: takes the
    /// memory the kernel gives on it, then as [`PrintLinks::serve_part`].
    pub fn serve<S: dsx_kernel::links::lent::Stream + ?Sized>(
        &self,
        connection: &mut S,
        close: Close,
    ) -> Result<(), String> {
        let pieces = dsx_kernel::links::lent::receive_pieces(connection)
            .map_err(|e| format!("the agent's memory could not be taken: {e}"))?
            .ok_or("the agent's connection has no memory")?;
        self.serve_part(pieces, connection, close)
    }
}

/// Memory this process took from the kernel, as the print documents read it.
#[cfg(any(windows, target_os = "linux"))]
struct Lent(dsx_kernel::links::lent::Taken);

#[cfg(any(windows, target_os = "linux"))]
impl SharedRegion for Lent {
    fn as_ptr(&self) -> *mut u8 {
        self.0.as_ptr()
    }

    fn len(&self) -> usize {
        self.0.len()
    }
}

#[cfg(any(windows, target_os = "linux"))]
impl Part for dsx_kernel::links::lent::Pieces {
    fn len(&self) -> usize {
        dsx_kernel::links::lent::Pieces::len(self)
    }

    fn join(parts: Vec<Self>) -> Result<Arc<dyn SharedRegion>, String> {
        dsx_kernel::links::lent::join(parts)
            .map(|taken| Arc::new(Lent(taken)) as Arc<dyn SharedRegion>)
            .map_err(|e| format!("the document's parts could not be mapped: {e}"))
    }
}

/// Parts in this process's memory, for the tests of the window manager's side: a document of one
/// part is that part's memory itself, and one of more is copied into one memory, which only a test
/// does.
#[doc(hidden)]
pub struct InMemory(pub Arc<dyn SharedRegion>);

impl Part for InMemory {
    fn len(&self) -> usize {
        self.0.len()
    }

    fn join(mut parts: Vec<Self>) -> Result<Arc<dyn SharedRegion>, String> {
        if parts.len() == 1 {
            return Ok(parts.remove(0).0);
        }
        let len = parts.iter().map(|part| part.0.len()).sum();
        let joined = Arc::new(crate::video_slots::MemoryRegion::new(len, 0));
        let mut at = 0;
        for part in parts {
            // SAFETY: each part is its own memory of its length; the joined one is new and as
            // long as all of them.
            unsafe {
                std::ptr::copy_nonoverlapping(
                    part.0.as_ptr(),
                    joined.as_ptr().add(at),
                    part.0.len(),
                )
            };
            at += part.0.len();
        }
        Ok(joined)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::print_region::memory_region;
    use std::sync::atomic::{AtomicBool, Ordering};

    /// One side of a connection in memory: what the agent sends, read in order, and what the
    /// window manager answers.
    struct Fake {
        from_agent: std::io::Cursor<Vec<u8>>,
        answered: Vec<u8>,
    }

    impl Read for Fake {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            self.from_agent.read(buf)
        }
    }

    impl Write for Fake {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.answered.extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    fn closer() -> (Close, Arc<AtomicBool>) {
        let closed = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&closed);
        (
            Box::new(move || flag.store(true, Ordering::Release)),
            closed,
        )
    }

    fn said(id: u64, part: u64) -> Vec<u8> {
        [id.to_le_bytes(), part.to_le_bytes()].concat()
    }

    /// One connection that stays open until the window manager ends it, served on a thread of its
    /// own: says `id` and `part`, and hears the answer on what this returns.
    fn open(
        links: &Arc<PrintLinks<InMemory>>,
        memory: Arc<dyn SharedRegion>,
        id: u64,
        part: u64,
        close: Close,
    ) -> (
        std::sync::mpsc::Receiver<u8>,
        std::sync::mpsc::Sender<()>,
        std::thread::JoinHandle<()>,
    ) {
        struct Open(
            Option<std::sync::mpsc::Receiver<()>>,
            Vec<u8>,
            std::sync::mpsc::Sender<u8>,
        );
        impl Read for Open {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                if !self.1.is_empty() {
                    let count = self.1.len().min(buf.len());
                    buf[..count].copy_from_slice(&self.1[..count]);
                    self.1.drain(..count);
                    return Ok(count);
                }
                // The agent ends the connection once it is told to.
                if let Some(ended) = self.0.take() {
                    let _ = ended.recv();
                }
                Ok(0)
            }
        }
        impl Write for Open {
            fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
                for &byte in buf {
                    let _ = self.2.send(byte);
                }
                Ok(buf.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let (tell, heard) = std::sync::mpsc::channel();
        let (answer, answered) = std::sync::mpsc::channel();
        let links = Arc::clone(links);
        let serving = std::thread::spawn(move || {
            let mut open = Open(Some(heard), said(id, part), answer);
            links
                .serve_part(InMemory(memory), &mut open, close)
                .unwrap();
        });
        (answered, tell, serving)
    }

    #[test]
    fn fr26_a_document_grows_by_parts_made_as_it_needs_them() {
        assert_eq!(part_bytes(0), Some(MIB));
        assert_eq!(part_bytes(1), Some(MIB));
        assert_eq!(part_bytes(2), Some(2 * MIB));
        assert_eq!(part_bytes(3), Some(4 * MIB));
        assert_eq!(part_bytes(4), Some(PART_BYTES_MOST));
        assert_eq!(part_bytes(9), Some(PART_BYTES_MOST));
        // Every part is a whole number of the kernel's pieces, and the parts cover the largest
        // document and its header, with less than a part to spare.
        let mut made = 0;
        let mut index = 0;
        while let Some(bytes) = part_bytes(index) {
            assert_eq!(bytes % SLOTS_START, 0);
            made += bytes;
            index += 1;
        }
        let need = SLOTS_START + MAX_PRINT_BYTES as usize;
        assert!(made >= need && made - need < PART_BYTES_MOST, "{made}");
    }

    #[test]
    fn fr26_a_document_the_agent_ends_before_it_is_named_is_not_kept() {
        let links = PrintLinks::<InMemory>::new();
        let memory = memory_region(MIB, 7);
        let mut fake = Fake {
            from_agent: std::io::Cursor::new(said(7, 0)),
            answered: Vec::new(),
        };
        let (close, _) = closer();
        links
            .serve_part(InMemory(memory), &mut fake, close)
            .unwrap();
        assert_eq!(fake.answered, [FILED], "filed before the agent names it");
        assert!(!links.has(7), "the connection ended, and nothing took it");
    }

    #[test]
    fn fr26_the_dialog_reads_the_document_where_the_agent_wrote_it_and_lets_it_go() {
        let links = PrintLinks::<InMemory>::new();
        let memory = memory_region(MIB, 9);
        // SAFETY: inside the region, which nothing else writes.
        unsafe {
            std::ptr::copy_nonoverlapping(b"%PDF-".as_ptr(), memory.as_ptr().add(SLOTS_START), 5)
        };
        let first = memory.as_ptr() as usize;
        let (close, closed) = closer();
        let (answered, tell, serving) = open(&links, memory, 9, 0, close);
        assert_eq!(answered.recv().unwrap(), FILED);
        let held = links.take(9).expect("filed").unwrap();
        assert_eq!(held.as_ptr() as usize, first, "the same memory, not a copy");
        // SAFETY: inside the memory, which `held` keeps.
        let start = unsafe { std::slice::from_raw_parts(held.as_ptr().add(SLOTS_START), 5) };
        assert_eq!(start, b"%PDF-");
        assert!(!closed.load(Ordering::Acquire));
        drop(held);
        assert!(
            closed.load(Ordering::Acquire),
            "the connection ends with the last reference"
        );
        tell.send(()).unwrap();
        serving.join().unwrap();
        assert!(!links.has(9));
    }

    #[test]
    fn fr26_the_parts_of_a_document_are_read_as_one_in_their_order() {
        let links = PrintLinks::<InMemory>::new();
        let first = memory_region(MIB, 5);
        let second: Arc<dyn SharedRegion> = memory_region(MIB, 0);
        // SAFETY: inside each region, which nothing else writes.
        unsafe {
            std::ptr::write_bytes(first.as_ptr().add(MIB - 1), b'a', 1);
            std::ptr::write_bytes(second.as_ptr(), b'b', 1);
        }
        let mut ends = Vec::new();
        let mut closes = Vec::new();
        // The second part comes first: the parts go by their numbers, not by when they came.
        for (memory, part) in [(second, 1), (first as Arc<dyn SharedRegion>, 0)] {
            let (close, closed) = closer();
            let (answered, tell, serving) = open(&links, memory, 5, part, close);
            assert_eq!(answered.recv().unwrap(), FILED);
            ends.push((tell, serving));
            closes.push(closed);
        }
        let held = links.take(5).expect("filed").unwrap();
        assert_eq!(held.len(), 2 * MIB);
        // SAFETY: inside the memory, which `held` keeps.
        let seam = unsafe { std::slice::from_raw_parts(held.as_ptr().add(MIB - 1), 2) };
        assert_eq!(seam, b"ab");
        drop(held);
        assert!(closes.iter().all(|closed| closed.load(Ordering::Acquire)));
        for (tell, serving) in ends {
            tell.send(()).unwrap();
            serving.join().unwrap();
        }
    }

    #[test]
    fn fr26_a_document_missing_a_part_is_refused_and_let_go() {
        let links = PrintLinks::<InMemory>::new();
        let (close, closed) = closer();
        let (answered, tell, serving) = open(&links, memory_region(MIB, 6), 6, 1, close);
        assert_eq!(answered.recv().unwrap(), FILED);
        assert!(links.take(6).expect("filed").is_err());
        assert!(closed.load(Ordering::Acquire));
        tell.send(()).unwrap();
        serving.join().unwrap();
    }

    #[test]
    fn fr26_memory_whose_header_names_another_document_is_refused() {
        let links = PrintLinks::<InMemory>::new();
        let (close, closed) = closer();
        let (answered, tell, serving) = open(&links, memory_region(MIB, 3), 4, 0, close);
        assert_eq!(answered.recv().unwrap(), FILED);
        assert!(links.take(4).expect("filed").is_err());
        assert!(closed.load(Ordering::Acquire));
        tell.send(()).unwrap();
        serving.join().unwrap();
    }

    #[test]
    fn fr26_a_part_of_another_length_is_refused() {
        let links = PrintLinks::<InMemory>::new();
        let mut fake = Fake {
            from_agent: std::io::Cursor::new(said(8, 0)),
            answered: Vec::new(),
        };
        let (close, _) = closer();
        let memory = memory_region(SLOTS_START + 4096, 8);
        assert!(links
            .serve_part(InMemory(memory), &mut fake, close)
            .is_err());
        assert!(fake.answered.is_empty());
        assert!(!links.has(8));
    }
}
