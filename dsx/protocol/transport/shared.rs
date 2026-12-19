//! Frames in memory that both ends of a connection map ([`SharedMemory`]), instead of in the
//! connection's stream.
//!
//! A large frame copied through a stream is copied into it, through whatever carries it, and out
//! again. Where the two ends map the same memory, the sender writes the frame there once and
//! sends only where it is: on the stream, the frame's length with [`IN_MEMORY`] set, then the
//! frame's position, eight bytes, little endian. Frames that are small, or that find no room, go
//! on the stream as they are, so the order of all frames is the stream's.
//!
//! The memory begins with a header of [`HEADER`] bytes, which the end that made the memory writes
//! before it names a frame there (numbers eight bytes each, little endian):
//!
//! | Offset | What |
//! |---|---|
//! | 0 | [`MAGIC`] |
//! | 8, 16 | where the frames the maker sends are, and how many bytes they have |
//! | 24, 32 | where the frames the other end sends are, and how many bytes they have |
//! | 40 | how many bytes of the maker's frames the other end has taken, which only it writes |
//! | 48 | how many bytes of the other end's frames the maker has taken, which only it writes |
//! | 56 | where the rest begins, which is the device's own (a video's pictures), or 0 for none |
//!
//! Each side's frames go round and round in their part. A frame's position counts the bytes
//! from the first frame on, also those skipped, and the frame lies whole at the position modulo
//! the part's length: one that would go past the part's end goes to its beginning instead. The
//! taker takes frames in the order they came, and says how far it has taken them by writing the
//! end of the last one, so the sender knows what it may write again. A sender never waits for
//! room: a frame that finds none goes on the stream.
//!
//! The other end's numbers are never trusted. A header or a position that does not fit the memory
//! is no frame, and the connection fails as one whose stream broke.

use std::collections::VecDeque;
use std::ops::Range;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::{SharedMemory, MAX_FRAME_LEN};

/// The first eight bytes of the memory.
pub const MAGIC: [u8; 8] = *b"DSXFRAME";

/// The header's length. The parts begin after it.
pub const HEADER: usize = 64;

/// The bit of a frame's length on the stream that says the frame is in the memory.
pub const IN_MEMORY: u32 = 1 << 31;

/// The bytes of a frame that is in the memory, as they go on the stream.
pub const MARK_LEN: usize = 12;

/// Frames this long or longer go in the memory when there is room; shorter ones cost less on the
/// stream than their mark does.
pub const LARGE: usize = 1024;

const MAKER_AT: usize = 8;
const OTHER_AT: usize = 24;
const MAKER_TAKEN: usize = 40;
const OTHER_TAKEN: usize = 48;
const REST_AT: usize = 56;

/// Which end of the memory this is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum End {
    /// The end that made the memory and wrote its header: the guest's program.
    Maker,
    /// The other end: the host's program.
    Other,
}

/// What the header says, checked against the memory's length.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Layout {
    /// Where the maker's frames go.
    pub maker: Range<usize>,
    /// Where the other end's frames go.
    pub other: Range<usize>,
    /// The device's own part, empty when there is none.
    pub rest: Range<usize>,
}

fn word(memory: &dyn SharedMemory, at: usize) -> &AtomicU64 {
    debug_assert!(at % 8 == 0 && at + 8 <= HEADER && memory.len() >= HEADER);
    // SAFETY: the header's words are inside the memory, which is page aligned and lives as long
    // as `memory`; the other end changes them only as whole words.
    unsafe { &*memory.as_ptr().add(at).cast::<AtomicU64>() }
}

fn number(memory: &dyn SharedMemory, at: usize) -> u64 {
    word(memory, at).load(Ordering::Acquire)
}

fn part(memory: &dyn SharedMemory, at: usize) -> Option<Range<usize>> {
    let from = usize::try_from(number(memory, at)).ok()?;
    let len = usize::try_from(number(memory, at + 8)).ok()?;
    let end = from.checked_add(len)?;
    (from >= HEADER && end <= memory.len()).then_some(from..end)
}

impl Layout {
    /// What the maker's header says, or `None` when there is no header, or one that does not fit
    /// the memory.
    pub fn read(memory: &dyn SharedMemory) -> Option<Layout> {
        if memory.len() < HEADER {
            return None;
        }
        // SAFETY: the first bytes of the memory, which is at least a header long.
        let magic = unsafe { std::slice::from_raw_parts(memory.as_ptr(), MAGIC.len()) };
        if magic != MAGIC {
            return None;
        }
        let maker = part(memory, MAKER_AT)?;
        let other = part(memory, OTHER_AT)?;
        let rest = match usize::try_from(number(memory, REST_AT)).ok()? {
            0 => memory.len()..memory.len(),
            from if (HEADER..=memory.len()).contains(&from) => from..memory.len(),
            _ => return None,
        };
        let apart = |a: &Range<usize>, b: &Range<usize>| a.end <= b.start || b.end <= a.start;
        (apart(&maker, &other) && apart(&maker, &rest) && apart(&other, &rest)).then_some(Layout {
            maker,
            other,
            rest,
        })
    }

    /// Writes the header of memory that `maker` bytes of frames from the maker and `other` bytes
    /// from the other end are to go in, after the header, with the rest after them. What the maker
    /// of the memory does first; for the host's tests of the other end.
    pub fn write(memory: &dyn SharedMemory, maker: usize, other: usize) -> Option<Layout> {
        let rest = HEADER.checked_add(maker)?.checked_add(other)?;
        if rest > memory.len() {
            return None;
        }
        let words = [
            (MAKER_AT, HEADER),
            (MAKER_AT + 8, maker),
            (OTHER_AT, HEADER + maker),
            (OTHER_AT + 8, other),
            (MAKER_TAKEN, 0),
            (OTHER_TAKEN, 0),
            (REST_AT, if rest == memory.len() { 0 } else { rest }),
        ];
        for (at, value) in words {
            word(memory, at).store(value as u64, Ordering::Release);
        }
        // SAFETY: the first bytes of the memory, which is at least a header long.
        unsafe { std::ptr::copy_nonoverlapping(MAGIC.as_ptr(), memory.as_ptr(), MAGIC.len()) };
        Layout::read(memory)
    }

    /// Where `end`'s frames go.
    fn own(&self, end: End) -> &Range<usize> {
        match end {
            End::Maker => &self.maker,
            End::Other => &self.other,
        }
    }
}

/// How far the side that is not `end` has taken `end`'s frames.
fn taken_word(memory: &dyn SharedMemory, end: End) -> &AtomicU64 {
    word(
        memory,
        match end {
            End::Maker => MAKER_TAKEN,
            End::Other => OTHER_TAKEN,
        },
    )
}

/// The frames one end sends through the memory: where the next goes.
#[derive(Debug, Default)]
pub struct Sending {
    next: u64,
}

impl Sending {
    /// Writes `frame` into the memory as `end`, and returns the mark that goes on the stream in
    /// its place, or `None` when it is to go on the stream itself: it is small, or there is no
    /// room for it now.
    pub fn put(
        &mut self,
        memory: &dyn SharedMemory,
        layout: &Layout,
        end: End,
        frame: &[u8],
    ) -> Option<[u8; MARK_LEN]> {
        self.put_parts(memory, layout, end, &[frame])
    }

    /// [`Sending::put`] for the frame that `parts` make one after the other: each is written
    /// into the memory straight from where it is, so the frame is never gathered anywhere else.
    pub fn put_parts(
        &mut self,
        memory: &dyn SharedMemory,
        layout: &Layout,
        end: End,
        parts: &[&[u8]],
    ) -> Option<[u8; MARK_LEN]> {
        let part = layout.own(end);
        let ring = part.len() as u64;
        let length = parts.iter().map(|part| part.len()).sum::<usize>();
        let len = length as u64;
        if length < LARGE || len > ring || length > MAX_FRAME_LEN {
            return None;
        }
        let taken = taken_word(memory, end).load(Ordering::Acquire);
        if taken > self.next {
            // The other end says it took what was never sent: nothing it says can be trusted.
            return None;
        }
        let mut at = self.next;
        if at % ring + len > ring {
            at += ring - at % ring;
        }
        if at + len - taken > ring {
            return None;
        }
        let mut offset = part.start + (at % ring) as usize;
        for piece in parts {
            // SAFETY: `offset..offset + piece.len()` lies in the frame's place, inside this end's
            // part, which the other end does not read before it has the mark, and which it has
            // taken all of before `taken`.
            unsafe {
                std::ptr::copy_nonoverlapping(
                    piece.as_ptr(),
                    memory.as_ptr().add(offset),
                    piece.len(),
                )
            };
            offset += piece.len();
        }
        self.next = at + len;
        let mut mark = [0u8; MARK_LEN];
        mark[..4].copy_from_slice(&(length as u32 | IN_MEMORY).to_le_bytes());
        mark[4..].copy_from_slice(&at.to_le_bytes());
        Some(mark)
    }
}

/// The end that sends what `taker` takes.
fn sender_of(taker: End) -> End {
    match taker {
        End::Maker => End::Other,
        End::Other => End::Maker,
    }
}

/// Where the frame of `len` bytes that the end that is not `taker` put at `at` begins, counted
/// from the memory's first byte. `None` when that is not a place in the memory where a frame can
/// be.
pub fn locate(layout: &Layout, taker: End, len: usize, at: u64) -> Option<usize> {
    let part = layout.own(sender_of(taker));
    let ring = part.len() as u64;
    if len == 0 || len > MAX_FRAME_LEN || len as u64 > ring {
        return None;
    }
    let offset = at % ring;
    if offset + len as u64 > ring {
        return None;
    }
    Some(part.start + offset as usize)
}

/// Says that `taker` has taken the other end's frames up to `upto`, so it may write there again.
pub fn set_taken(memory: &dyn SharedMemory, taker: End, upto: u64) {
    taken_word(memory, sender_of(taker)).store(upto, Ordering::Release);
}

/// The other end's frames that one end holds where they lie, until each is let go of. They may
/// be let go of in any order; the other end hears how far they are taken only up to the first
/// one still held, so it never writes over a frame someone reads.
#[derive(Debug, Default)]
pub struct Taking {
    /// Each frame held, where it is and where it ends, and whether it was let go of.
    held: VecDeque<(u64, u64, bool)>,
    /// Where the last frame held ends.
    last: u64,
}

impl Taking {
    /// Holds the frame of `len` bytes at `at`. `false` when it lies before the end of one held
    /// earlier: frames come in order, so the other end named a place that is not one.
    pub fn hold(&mut self, at: u64, len: usize) -> bool {
        let Some(end) = at.checked_add(len as u64) else {
            return false;
        };
        if at < self.last {
            return false;
        }
        self.held.push_back((at, end, false));
        self.last = end;
        true
    }

    /// Lets go of the frame held at `at`. Returns how far the frames are taken now, when that
    /// moved: up to the end of the last frame let go of before the first one still held.
    pub fn release(&mut self, at: u64) -> Option<u64> {
        if let Some(frame) = self.held.iter_mut().find(|frame| frame.0 == at && !frame.2) {
            frame.2 = true;
        }
        let mut taken = None;
        while let Some(&(_, end, true)) = self.held.front() {
            taken = Some(end);
            self.held.pop_front();
        }
        taken
    }

    /// How many frames are held.
    pub fn held(&self) -> usize {
        self.held.len()
    }
}

/// Copies out the frame of `len` bytes that the end that is not `taker` put at `at`, and says it
/// was taken. `None` when that is not a place in the memory where a frame can be.
pub fn take(
    memory: &dyn SharedMemory,
    layout: &Layout,
    taker: End,
    len: usize,
    at: u64,
) -> Option<Vec<u8>> {
    let offset = locate(layout, taker, len, at)?;
    let mut frame = vec![0u8; len];
    // SAFETY: inside the sender's part, as checked; what the sender writes there meanwhile is its
    // own fault and only spoils this frame.
    unsafe { std::ptr::copy_nonoverlapping(memory.as_ptr().add(offset), frame.as_mut_ptr(), len) };
    set_taken(memory, taker, at.wrapping_add(len as u64));
    Some(frame)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Memory(Box<[AtomicU64]>);

    impl Memory {
        fn new(len: usize) -> Memory {
            Memory((0..len / 8).map(|_| AtomicU64::new(0)).collect())
        }
    }

    impl SharedMemory for Memory {
        fn as_ptr(&self) -> *mut u8 {
            self.0.as_ptr().cast_mut().cast()
        }
        fn len(&self) -> usize {
            self.0.len() * 8
        }
    }

    fn frame(len: usize, seed: u8) -> Vec<u8> {
        (0..len).map(|i| (i as u8).wrapping_add(seed)).collect()
    }

    fn mark(mark: [u8; MARK_LEN]) -> (usize, u64) {
        let len = u32::from_le_bytes(mark[..4].try_into().unwrap());
        assert_ne!(len & IN_MEMORY, 0);
        let at = u64::from_le_bytes(mark[4..].try_into().unwrap());
        ((len & !IN_MEMORY) as usize, at)
    }

    #[test]
    fn d5_a_large_frame_goes_through_the_memory_and_comes_out_whole() {
        let memory = Memory::new(HEADER + 2 * 16384);
        let layout = Layout::write(&memory, 16384, 16384).unwrap();
        let mut sending = Sending::default();
        let sent = frame(5000, 3);
        let (len, at) = mark(sending.put(&memory, &layout, End::Maker, &sent).unwrap());
        let came = take(&memory, &layout, End::Other, len, at).unwrap();
        assert_eq!(came, sent);
        let back = frame(9000, 7);
        let mut answering = Sending::default();
        let (len, at) = mark(answering.put(&memory, &layout, End::Other, &back).unwrap());
        assert_eq!(take(&memory, &layout, End::Maker, len, at).unwrap(), back);
    }

    #[test]
    fn d5_a_small_frame_or_one_without_room_stays_on_the_stream() {
        let memory = Memory::new(HEADER + 2 * 8192);
        let layout = Layout::write(&memory, 8192, 8192).unwrap();
        let mut sending = Sending::default();
        assert!(sending
            .put(&memory, &layout, End::Maker, &frame(LARGE - 1, 0))
            .is_none());
        assert!(sending
            .put(&memory, &layout, End::Maker, &frame(8193, 0))
            .is_none());
        let first = sending.put(&memory, &layout, End::Maker, &frame(6000, 1));
        // Not taken yet: what follows has no room and is not waited for.
        assert!(sending
            .put(&memory, &layout, End::Maker, &frame(6000, 2))
            .is_none());
        let (len, at) = mark(first.unwrap());
        take(&memory, &layout, End::Other, len, at).unwrap();
        // Taken: it goes, at the beginning again, since it would not fit behind the first.
        let (len, at) = mark(
            sending
                .put(&memory, &layout, End::Maker, &frame(6000, 2))
                .unwrap(),
        );
        assert_eq!(at % 8192, 0);
        assert_eq!(
            take(&memory, &layout, End::Other, len, at).unwrap(),
            frame(6000, 2)
        );
    }

    #[test]
    fn nfr5_a_header_or_place_that_does_not_fit_is_no_frame() {
        let memory = Memory::new(HEADER + 4096);
        assert!(Layout::read(&memory).is_none());
        assert!(Layout::write(&memory, 4096, 4096).is_none());
        let layout = Layout::write(&memory, 2048, 2048).unwrap();
        assert!(take(&memory, &layout, End::Other, 2049, 0).is_none());
        assert!(take(&memory, &layout, End::Other, 1024, 1536).is_none());
        assert!(take(&memory, &layout, End::Other, 0, 0).is_none());
        word(&memory, OTHER_AT).store(u64::MAX - 4, Ordering::Release);
        assert!(Layout::read(&memory).is_none());
    }

    #[test]
    fn d5_the_rest_of_the_memory_is_the_devices_own() {
        let memory = Memory::new(HEADER + 3 * 4096);
        let layout = Layout::write(&memory, 4096, 4096).unwrap();
        assert_eq!(layout.rest, HEADER + 8192..HEADER + 3 * 4096);
        let whole = Memory::new(HEADER + 2 * 4096);
        assert!(Layout::write(&whole, 4096, 4096).unwrap().rest.is_empty());
    }

    #[test]
    fn d5_a_frame_of_parts_is_written_once_where_it_goes() {
        let memory = Memory::new(HEADER + 2 * 8192);
        let layout = Layout::write(&memory, 8192, 8192).unwrap();
        let (head, body) = (frame(7, 1), frame(3000, 2));
        let mut sending = Sending::default();
        let (len, at) = mark(
            sending
                .put_parts(&memory, &layout, End::Other, &[&head, &body])
                .unwrap(),
        );
        assert_eq!(len, head.len() + body.len());
        assert_eq!(
            take(&memory, &layout, End::Maker, len, at).unwrap(),
            [head, body].concat()
        );
    }

    #[test]
    fn d5_frames_held_where_they_lie_are_taken_only_up_to_the_first_still_held() {
        let mut taking = Taking::default();
        assert!(taking.hold(0, 100));
        assert!(taking.hold(100, 50));
        // A skip to the next lap is a place after the last.
        assert!(taking.hold(4096, 10));
        // Before the end of one held: not a place a frame can be.
        assert!(!taking.hold(120, 10));
        assert_eq!(taking.release(100), None);
        assert_eq!(taking.release(0), Some(150));
        assert_eq!(taking.release(4096), Some(4106));
        assert_eq!(taking.held(), 0);
    }
}
