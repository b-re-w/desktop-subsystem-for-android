//! The holes of an open file on Windows, and the room that is kept in it.
//!
//! NTFS remembers of a file only up to where it was written: what comes after that reads as zeros,
//! whatever the disk has there. In a file that may have holes, a write past that place, or a part of it
//! cleared there, takes away every whole [`PIECE`] between the two, also when a program had the room
//! kept. So the room before such a place is written with zeros first ([`Room::reach`]): there is no
//! other call that says that it is in use, but for one that takes a right only administrators have.
//! It is only the room before that place, and only once, as the file is written up to there then.

use std::fs::{File, Metadata};
use std::io::{Error, Result};
use std::ops::Range;
use std::os::windows::fs::{FileExt, MetadataExt};
use std::os::windows::io::AsRawHandle;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{PoisonError, RwLock, RwLockReadGuard, RwLockWriteGuard};

use windows_sys::Wdk::Storage::FileSystem::NtFlushBuffersFileEx;
use windows_sys::Win32::Foundation::{
    ERROR_DISK_FULL, ERROR_INVALID_FUNCTION, ERROR_INVALID_PARAMETER, ERROR_MORE_DATA,
    ERROR_NOT_SUPPORTED,
};
use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_SPARSE_FILE;
use windows_sys::Win32::System::Ioctl::{
    FILE_ALLOCATED_RANGE_BUFFER, FILE_REGION_INPUT, FILE_REGION_OUTPUT,
    FILE_REGION_USAGE_VALID_CACHED_DATA, FILE_SET_SPARSE_BUFFER, FILE_ZERO_DATA_INFORMATION,
    FSCTL_QUERY_ALLOCATED_RANGES, FSCTL_QUERY_FILE_REGIONS, FSCTL_SET_SPARSE, FSCTL_SET_ZERO_DATA,
};
use windows_sys::Win32::System::IO::{DeviceIoControl, IO_STATUS_BLOCK};

use super::super::{fill_holes, write_zeros, END};
use super::{control, is, not_known, said};

/// The host leaves out whole pieces of this size, at multiples of it, of a file that may have holes.
const PIECE: u64 = 64 << 10;

/// What is written to a file opened direct begins and ends at multiples of this.
const PAGE: u64 = 4096;

/// `FLUSH_FLAGS_FILE_DATA_ONLY`: the file's bytes, not what the volume says of it, and without its disk
/// having to put them down at once.
const DATA_ONLY: u32 = 1;

/// What is known of the room an open file has. Whoever may take kept room away has it alone meanwhile;
/// all others write the file at the same time.
#[derive(Default)]
pub(in super::super) struct Holes(RwLock<Room>);

#[derive(Default)]
struct Room {
    /// The file is the guest's alone. In others the host's programs write too, at any time, so no zeros
    /// are written there before what the guest writes.
    own: bool,
    /// Whether the file may have holes, once the host was asked or told.
    sparse: Option<bool>,
    /// No room was kept after this.
    kept: u64,
    /// The file was written up to here at least, as the host counts it.
    written: AtomicU64,
}

impl Holes {
    /// Room may be kept from before in a file of the guest's own. A disk that is opened direct is made
    /// longer and not kept room for: what is not written of it need not stay.
    pub(in super::super) fn of(own: bool, direct: bool) -> Self {
        Self(RwLock::new(Room {
            own: own || direct,
            kept: if own && !direct { u64::MAX } else { 0 },
            ..Room::default()
        }))
    }

    /// Room is about to be kept up to `end`.
    pub(in super::super) fn keeps(&self, end: u64) {
        let mut room = self.alone();
        room.kept = room.kept.max(end);
    }

    /// The file was `before` bytes long, and is `size` now. Nothing is kept in what it grew by.
    pub(in super::super) fn resized(&self, before: u64, size: u64) {
        let mut room = self.alone();
        room.kept = room.kept.min(before).min(size);
        room.written.fetch_min(size, Ordering::Relaxed);
    }

    fn shared(&self) -> RwLockReadGuard<'_, Room> {
        self.0.read().unwrap_or_else(PoisonError::into_inner)
    }

    fn alone(&self) -> RwLockWriteGuard<'_, Room> {
        self.0.write().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Room {
    fn written(&self) -> u64 {
        self.written.load(Ordering::Relaxed)
    }

    /// Whether there may be kept room between what was written and `at`.
    fn is_kept_before(&self, at: u64) -> bool {
        self.written() < at.min(self.kept)
    }

    fn wrote(&self, at: u64, length: usize) {
        if length > 0 {
            self.written
                .fetch_max(at + length as u64, Ordering::Relaxed);
        }
    }

    fn is_sparse(&mut self, file: &File) -> Result<bool> {
        if let Some(known) = self.sparse {
            return Ok(known);
        }
        let is = file.metadata()?.file_attributes() & FILE_ATTRIBUTE_SPARSE_FILE != 0;
        self.sparse = Some(is);
        Ok(is)
    }

    /// Asks the host up to where the file was written, and whether it has room after that.
    fn ask(&mut self, file: &File) -> Result<()> {
        let Some(written) = written_up_to(file)? else {
            // The volume's files have no holes, so nothing is taken from them.
            self.kept = 0;
            return Ok(());
        };
        *self.written.get_mut() = written;
        let size = file.metadata()?.len();
        // The rest of a piece that was written to stays with it.
        let after = written.next_multiple_of(PIECE);
        if after >= size || hole(file, after..size)?.is_some_and(|hole| hole == (after..size)) {
            self.kept = 0;
        }
        Ok(())
    }

    /// Has the kept room before `at` stay when the file, which may have holes, is written or cleared
    /// there. `at` is past what was written, so all from there on reads as zeros.
    fn reach(&mut self, file: &File, at: u64) -> Result<()> {
        self.ask(file)?;
        let mut from = self.written();
        let to = (at.checked_next_multiple_of(PAGE).unwrap_or(at)).min(self.kept);
        let to = to.min(file.metadata()?.len());
        while from < to {
            let hole = hole(file, from..to)?.unwrap_or(to..to);
            write_zeros(from..hole.start, |at, zeros| write_all(file, at, zeros))?;
            if from < hole.start {
                *self.written.get_mut() = hole.start;
            }
            from = hole.end;
        }
        Ok(())
    }
}

/// `at` may be [`END`], which is also what the host calls the end.
pub(in super::super) fn write_at(
    file: &File,
    holes: &Holes,
    at: u64,
    bytes: &[u8],
) -> Result<usize> {
    {
        let room = holes.shared();
        if !room.own || room.sparse == Some(false) || !room.is_kept_before(at) {
            let done = file.seek_write(bytes, at)?;
            if at != END {
                room.wrote(at, done);
            }
            return Ok(done);
        }
    }
    let mut room = holes.alone();
    let from = match at {
        END => file.metadata()?.len(),
        at => at,
    };
    // The host itself writes what is before a write to a file without holes.
    if room.is_sparse(file)? && room.is_kept_before(from) {
        room.reach(file, from)?;
    }
    let done = file.seek_write(bytes, at)?;
    room.wrote(from, done);
    Ok(done)
}

fn write_all(file: &File, at: u64, bytes: &[u8]) -> Result<()> {
    match file.seek_write(bytes, at)? {
        written if written == bytes.len() => Ok(()),
        // The disk was full after some of them.
        _ => Err(Error::from_raw_os_error(ERROR_DISK_FULL as i32)),
    }
}

/// A file that may have holes has one there, and one stays on either side of what is written in it.
pub(in super::super) fn keep_holes(_file: &File, _from: u64) -> Result<()> {
    Ok(())
}

/// The host gives room to all that is before a write, but in a file that may have holes. A file
/// becomes one only when there is a piece to leave out: the host finds room for such a file a piece
/// at a time, so it may lie in more places on the disk than others do.
pub(in super::super) fn skip(file: &File, holes: &Holes, from: u64, at: u64, _: u64) -> Result<()> {
    let left_out = (from.checked_next_multiple_of(PIECE))
        .and_then(|first| first.checked_add(PIECE))
        .is_some_and(|past| past <= at);
    if !left_out || holes.shared().sparse == Some(true) {
        return Ok(());
    }
    let mut room = holes.alone();
    if room.is_sparse(file)? {
        return Ok(());
    }
    if room.is_kept_before(at) {
        room.ask(file)?;
    }
    if room.is_kept_before(from) {
        // As long as the file has no holes, the host writes what is before a write, and leaves what
        // programs wrote there through memory. A page after all of it is in nobody's way.
        let page = from.next_multiple_of(PAGE);
        let size = file.metadata()?.len();
        write_zeros(page..page + PAGE, |at, zeros| write_all(file, at, zeros))?;
        room.wrote(page, PAGE as usize);
        may_have_holes(file, &mut room)?;
        if size <= page && room.sparse == Some(true) {
            zero(file, page, page + PAGE)?;
        }
        return Ok(());
    }
    may_have_holes(file, &mut room)
}

/// Tells the host that `file` may have holes. A volume whose files have none leaves it as it is.
fn may_have_holes(file: &File, room: &mut Room) -> Result<()> {
    room.sparse = match control(file, FSCTL_SET_SPARSE, None::<&()>) {
        Ok(()) => Some(true),
        Err(why) if is(&why, ERROR_INVALID_FUNCTION) || is(&why, ERROR_NOT_SUPPORTED) => {
            Some(false)
        }
        Err(why) => return Err(why),
    };
    Ok(())
}

/// An empty file has no holes, and what is written to it next may have none either: it is a file
/// like any other again. One that the host leaves as it is only stays what it was.
pub(in super::super) fn emptied(file: &File, holes: &Holes, before: &Metadata) {
    if before.file_attributes() & FILE_ATTRIBUTE_SPARSE_FILE != 0 {
        let plain = FILE_SET_SPARSE_BUFFER { SetSparse: false };
        let mut room = holes.alone();
        room.sparse = control(file, FSCTL_SET_SPARSE, Some(&plain))
            .is_ok()
            .then_some(false);
    }
}

pub(in super::super) fn fill(file: &File, holes: &Holes, at: u64, length: u64) -> Result<()> {
    let end = at
        .checked_add(length)
        .ok_or_else(|| Error::from_raw_os_error(ERROR_INVALID_PARAMETER as i32))?;
    let fill = || fill_holes(file, at..end, |at, zeros| write_all(file, at, zeros));
    {
        let room = holes.shared();
        if !room.own || room.sparse == Some(false) || !room.is_kept_before(end) {
            return fill();
        }
    }
    let mut room = holes.alone();
    // Programs may have this part as their memory next, and what they write there is not told of. So
    // the file is written up to its end first, and no zeros are written there later.
    if room.is_sparse(file)? {
        room.reach(file, end)?;
    }
    fill()
}

/// The first hole in `range`, which is within the file.
pub(in super::super) fn hole(file: &File, range: Range<u64>) -> Result<Option<Range<u64>>> {
    let (Ok(first), Ok(end)) = (i64::try_from(range.start), i64::try_from(range.end)) else {
        return Err(Error::from_raw_os_error(ERROR_INVALID_PARAMETER as i32));
    };
    let mut from = first;
    while from < end {
        let asked = FILE_ALLOCATED_RANGE_BUFFER {
            FileOffset: from,
            Length: end - from,
        };
        let mut next = FILE_ALLOCATED_RANGE_BUFFER::default();
        let mut told = 0;
        // SAFETY: an open handle that waits for what it is asked, and two structures of the
        // sizes given, of which the call reads one and fills the other.
        let done = unsafe {
            DeviceIoControl(
                file.as_raw_handle(),
                FSCTL_QUERY_ALLOCATED_RANGES,
                (&raw const asked).cast(),
                size_of_val(&asked) as u32,
                (&raw mut next).cast(),
                size_of_val(&next) as u32,
                &mut told,
                std::ptr::null_mut(),
            )
        };
        if done == 0 {
            match Error::last_os_error() {
                // There are more after the first, which are asked for next.
                why if is(&why, ERROR_MORE_DATA) => {}
                // A volume whose files have no holes.
                why if is(&why, ERROR_INVALID_FUNCTION) => return Ok(None),
                why => return Err(why),
            }
        }
        if told == 0 {
            return Ok(Some(from as u64..range.end));
        }
        let start = next.FileOffset.clamp(from, end);
        if start > from {
            return Ok(Some(from as u64..start as u64));
        }
        from = next.FileOffset.saturating_add(next.Length).clamp(from, end);
    }
    Ok(None)
}

/// Up to where the file was written, or `None` on a volume that does not say. Zeros that the host has
/// written only in its memory yet are written too.
fn written_up_to(file: &File) -> Result<Option<u64>> {
    let asked = FILE_REGION_INPUT {
        FileOffset: 0,
        Length: i64::MAX,
        DesiredUsage: FILE_REGION_USAGE_VALID_CACHED_DATA,
    };
    let mut regions = FILE_REGION_OUTPUT::default();
    let mut told = 0;
    // SAFETY: an open handle that waits for what it is asked, and two structures of the sizes given,
    // of which the call reads one and fills the other.
    let done = unsafe {
        DeviceIoControl(
            file.as_raw_handle(),
            FSCTL_QUERY_FILE_REGIONS,
            (&raw const asked).cast(),
            size_of_val(&asked) as u32,
            (&raw mut regions).cast(),
            size_of_val(&regions) as u32,
            &mut told,
            std::ptr::null_mut(),
        )
    };
    if done == 0 {
        match Error::last_os_error() {
            // The part after it, which nobody asked for.
            why if is(&why, ERROR_MORE_DATA) => {}
            why if not_known(&why) => return Ok(None),
            why => return Err(why),
        }
    }
    let [first] = regions.Region;
    let is_written = first.Usage & FILE_REGION_USAGE_VALID_CACHED_DATA != 0;
    Ok(Some(match regions.RegionEntryCount {
        1.. if is_written && first.FileOffset == 0 => first.Length as u64,
        _ => 0,
    }))
}

/// NTFS gives the room of a file back in pieces of 64 KiB, and only for a call that covers the
/// whole piece: many calls that clear it bit by bit leave it its room.
pub(in super::super) const CLEARED_AS_ONE: u64 = PIECE;

/// A program has none of the file as its memory meanwhile.
pub(in super::super) fn clear(file: &File, holes: &Holes, at: u64, length: u64) -> Result<()> {
    let end = at.checked_add(length);
    let Some(end) = end.filter(|end| i64::try_from(*end).is_ok()) else {
        return Err(Error::from_raw_os_error(ERROR_INVALID_PARAMETER as i32));
    };
    {
        let room = holes.shared();
        if room.sparse == Some(true) && !room.is_kept_before(at) {
            zero(file, at, end)?;
            // What was written up to the middle of it may count as written up to its beginning now.
            room.written.fetch_min(at, Ordering::Relaxed);
            return Ok(());
        }
    }
    let mut room = holes.alone();
    let is_sparse = room.is_sparse(file)?;
    if room.is_kept_before(u64::MAX) {
        room.ask(file)?;
    }
    if !is_sparse && room.is_kept_before(u64::MAX) {
        // What programs wrote through memory counts as written once the host has put it into the
        // file, and no zeros are written there later.
        put(file)?;
        room.ask(file)?;
    }
    if room.is_kept_before(at) {
        let size = file.metadata()?.len();
        let first = at.next_multiple_of(PIECE);
        if first >= size || first + PIECE > end && end < size {
            // It reads as zeros already, and no whole piece of it comes back.
            return Ok(());
        }
        if is_sparse {
            room.reach(file, at)?;
        } else {
            // As long as the file has no holes, the host writes what is before a write.
            let to = at.next_multiple_of(PAGE).min(room.kept).min(size);
            let from = room.written().max((to - 1) / PAGE * PAGE);
            write_zeros(from..to, |at, zeros| write_all(file, at, zeros))?;
            room.wrote(from, (to - from) as usize);
        }
    }
    // Zeros are written to a file that may have no holes, and then take as long as any bytes.
    if !is_sparse {
        control(file, FSCTL_SET_SPARSE, None::<&()>)?;
        room.sparse = Some(true);
    }
    zero(file, at, end)?;
    room.written.fetch_min(at, Ordering::Relaxed);
    Ok(())
}

fn zero(file: &File, at: u64, end: u64) -> Result<()> {
    let range = FILE_ZERO_DATA_INFORMATION {
        FileOffset: at as i64,
        BeyondFinalZero: end as i64,
    };
    control(file, FSCTL_SET_ZERO_DATA, Some(&range))
}

/// Has the host put what it has of the file in memory into it. Its disk is not waited for.
fn put(file: &File) -> Result<()> {
    let mut status = IO_STATUS_BLOCK::default();
    // SAFETY: an open handle, no parameters, and a structure the call fills.
    let done = said(unsafe {
        NtFlushBuffersFileEx(
            file.as_raw_handle(),
            DATA_ONLY,
            std::ptr::null(),
            0,
            &mut status,
        )
    });
    match done {
        // Only NTFS knows it without the rest.
        Err(why) if not_known(&why) => file.sync_all(),
        done => done,
    }
}
