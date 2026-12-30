//! Memory of a guest's program that a program of the host uses where it is.
//!
//! A program of the host outside the kernel's process has nothing of a guest's memory. For a
//! device that reads and writes a program's memory by itself (a GPU's compute driver), the
//! guest's program lends it a range of its own addresses: the kernel keeps the pages in its pool
//! as long as they are lent, and says which piece of the pool each lies in ([`Lent`]). The
//! borrower maps the very same pages ([`Borrowed`]), at the same addresses when they are free
//! there, so an address of the guest's program means the same memory to both and nothing is
//! copied.
//!
//! The pieces are said as handles of the lender's process. The borrower takes them out of it,
//! which only a process that may do so to the lender can: a guest's process cannot.

use crate::{Pool, PAGE, VIEW};
use std::io::{Error, ErrorKind, Read, Result};
use std::os::windows::io::{AsRawHandle, BorrowedHandle, FromRawHandle, OwnedHandle};
use windows_sys::Win32::Foundation::{
    DuplicateHandle, GetLastError, DUPLICATE_SAME_ACCESS, ERROR_INVALID_ADDRESS, HANDLE,
};
use windows_sys::Win32::System::Memory::{
    MapViewOfFile3, UnmapViewOfFile2, VirtualAlloc2, VirtualFree, MEMORY_MAPPED_VIEW_ADDRESS,
    MEM_PRESERVE_PLACEHOLDER, MEM_RELEASE, MEM_REPLACE_PLACEHOLDER, MEM_RESERVE,
    MEM_RESERVE_PLACEHOLDER, PAGE_NOACCESS, PAGE_READWRITE,
};
use windows_sys::Win32::System::Threading::GetCurrentProcess;

/// Joins the placeholders of a range into one (`MEM_COALESCE_PLACEHOLDERS`).
const COALESCE: u32 = 0x1;

/// The most one loan has: what a process may have of addresses is far more, and a number beyond
/// this is a mistake.
const MOST: u64 = 1 << 40;

/// Pages that follow each other in one piece of the pool.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Run {
    /// The piece, as a handle of the lender's process.
    section: u64,
    /// Where in the piece the pages begin.
    from: u64,
    len: u64,
}

/// Which memory is lent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Lent {
    /// Where the guest's program has it.
    pub address: u64,
    /// How many bytes it is.
    pub len: u64,
    runs: Vec<Run>,
}

impl Lent {
    /// The pages of `pool` that begin at `pages`, which the guest's program has one after the
    /// other from `address` on.
    pub fn new(pool: &Pool, address: u64, pages: &[u64]) -> Result<Self> {
        if address % PAGE != 0 || pages.is_empty() {
            return Err(Error::new(ErrorKind::InvalidInput, "not whole pages"));
        }
        let mut runs: Vec<Run> = Vec::new();
        for &page in pages {
            let section = (page % PAGE == 0)
                .then(|| pool.piece_of_programs(page))
                .flatten()
                .ok_or_else(|| Error::new(ErrorKind::InvalidInput, "no page of a piece"))?
                .0 as u64;
            let from = page % VIEW;
            match runs.last_mut() {
                Some(last) if last.section == section && last.from + last.len == from => {
                    last.len += PAGE;
                }
                _ => runs.push(Run {
                    section,
                    from,
                    len: PAGE,
                }),
            }
        }
        Ok(Self {
            address,
            len: pages.len() as u64 * PAGE,
            runs,
        })
    }

    /// As it goes to the borrower.
    pub fn to_bytes(&self) -> Vec<u8> {
        let head = [self.address, self.len, self.runs.len() as u64];
        let runs = (self.runs.iter()).flat_map(|run| [run.section, run.from, run.len]);
        head.into_iter()
            .chain(runs)
            .flat_map(u64::to_le_bytes)
            .collect()
    }

    /// As [`Lent::to_bytes`] wrote it.
    pub fn read(from: &mut impl Read) -> Result<Self> {
        let mut word = || {
            let mut bytes = [0; 8];
            from.read_exact(&mut bytes)
                .map(|()| u64::from_le_bytes(bytes))
        };
        let (address, len, count) = (word()?, word()?, word()?);
        let wrong = || Error::new(ErrorKind::InvalidData, "no loan of whole pages");
        let whole = address % PAGE == 0 && len % PAGE == 0 && address.checked_add(len).is_some();
        if !whole || len == 0 || len > MOST || count > len / PAGE {
            return Err(wrong());
        }
        let mut runs = Vec::with_capacity(count as usize);
        let mut told = 0;
        for _ in 0..count {
            let run = Run {
                section: word()?,
                from: word()?,
                len: word()?,
            };
            let inside = (run.from.checked_add(run.len)).is_some_and(|end| end <= VIEW);
            if !inside || run.len == 0 || run.from % PAGE != 0 || run.len % PAGE != 0 {
                return Err(wrong());
            }
            told += run.len;
            runs.push(run);
        }
        if told != len {
            return Err(wrong());
        }
        Ok(Self { address, len, runs })
    }
}

/// Lent memory as this process has it, until this is dropped.
pub struct Borrowed {
    /// The addresses it is in, which begin and end where the host lets a range do so.
    range: *mut u8,
    range_len: usize,
    /// Where the memory itself begins.
    at: *mut u8,
    len: usize,
    /// Where each view begins.
    views: Vec<usize>,
}

// SAFETY: raw addresses of shared memory, which the callers answer for.
unsafe impl Send for Borrowed {}
// SAFETY: as above.
unsafe impl Sync for Borrowed {}

impl Borrowed {
    /// Maps what `lender`'s process lent, at the addresses the guest's program has it when this
    /// process has nothing there, or else anywhere. `lender` allows its handles to be duplicated.
    pub fn new(lent: &Lent, lender: BorrowedHandle<'_>) -> Result<Self> {
        let first = lent.address / VIEW * VIEW;
        let before = (lent.address - first) as usize;
        let range_len = (before + lent.len as usize).next_multiple_of(VIEW as usize);
        let range = reserve(first, range_len).or_else(|_| reserve(0, range_len))?;
        let mut this = Self {
            range,
            range_len,
            // SAFETY: inside the range.
            at: unsafe { range.add(before) },
            len: lent.len as usize,
            views: Vec::with_capacity(lent.runs.len()),
        };
        let mut at = this.at;
        let mut have: Option<(u64, OwnedHandle)> = None;
        for run in &lent.runs {
            if have.as_ref().is_none_or(|(which, _)| *which != run.section) {
                have = Some((run.section, fetched(lender, run.section)?));
            }
            let section = have.as_ref().map(|(_, section)| section.as_raw_handle());
            this.map(at, section.unwrap_or_default().cast(), run)?;
            // SAFETY: the runs together are the memory's length, as `Lent` keeps it.
            at = unsafe { at.add(run.len as usize) };
        }
        Ok(this)
    }

    fn map(&mut self, at: *mut u8, section: HANDLE, run: &Run) -> Result<()> {
        // The run gets a placeholder of its own. What is left may be exactly that already, which
        // is refused as an address that cannot be split.
        // SAFETY: the addresses are placeholders of this range that nothing was mapped at.
        let split = unsafe {
            VirtualFree(
                at.cast(),
                run.len as usize,
                MEM_RELEASE | MEM_PRESERVE_PLACEHOLDER,
            )
        };
        // SAFETY: reads this thread's last error.
        if split == 0 && unsafe { GetLastError() } != ERROR_INVALID_ADDRESS {
            return Err(Error::last_os_error());
        }
        // SAFETY: the placeholder is exactly the run's, and the host refuses a handle that is no
        // section and a run that is not inside it.
        let view = unsafe {
            MapViewOfFile3(
                section,
                GetCurrentProcess(),
                at.cast(),
                run.from,
                run.len as usize,
                MEM_REPLACE_PLACEHOLDER,
                PAGE_READWRITE,
                std::ptr::null_mut(),
                0,
            )
        };
        if view.Value.is_null() {
            return Err(Error::last_os_error());
        }
        self.views.push(at as usize);
        Ok(())
    }

    /// Where this process has it. The guest's program may write it at any time.
    pub fn as_ptr(&self) -> *mut u8 {
        self.at
    }

    /// How many bytes it is.
    pub fn len(&self) -> usize {
        self.len
    }

    /// Whether it is no memory at all. It never is.
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }
}

impl Drop for Borrowed {
    fn drop(&mut self) {
        for &view in &self.views {
            // SAFETY: where a view of this value's begins, which nobody uses any more.
            unsafe {
                UnmapViewOfFile2(
                    GetCurrentProcess(),
                    MEMORY_MAPPED_VIEW_ADDRESS {
                        Value: view as *mut _,
                    },
                    MEM_PRESERVE_PLACEHOLDER,
                )
            };
        }
        // SAFETY: the range is this value's own: placeholders only, joined when they are more
        // than one and then released.
        unsafe {
            VirtualFree(self.range.cast(), self.range_len, MEM_RELEASE | COALESCE);
            VirtualFree(self.range.cast(), 0, MEM_RELEASE);
        }
    }
}

/// `len` bytes of addresses from `at` on, or anywhere for 0.
fn reserve(at: u64, len: usize) -> Result<*mut u8> {
    // SAFETY: a new range, which the host makes only where this process has nothing.
    let base = unsafe {
        VirtualAlloc2(
            GetCurrentProcess(),
            at as *const _,
            len,
            MEM_RESERVE | MEM_RESERVE_PLACEHOLDER,
            PAGE_NOACCESS,
            std::ptr::null_mut(),
            0,
        )
    };
    if base.is_null() {
        return Err(Error::last_os_error());
    }
    Ok(base.cast())
}

/// `lender`'s handle `value` as this process's own.
fn fetched(lender: BorrowedHandle<'_>, value: u64) -> Result<OwnedHandle> {
    let mut made: HANDLE = std::ptr::null_mut();
    // SAFETY: handles by value and an out pointer. A value that is no handle of the lender's
    // makes the call fail.
    let done = unsafe {
        DuplicateHandle(
            lender.as_raw_handle().cast(),
            value as HANDLE,
            GetCurrentProcess(),
            &mut made,
            0,
            0,
            DUPLICATE_SAME_ACCESS,
        )
    };
    if done == 0 {
        return Err(Error::last_os_error());
    }
    // SAFETY: made just now, and nobody else has it.
    Ok(unsafe { OwnedHandle::from_raw_handle(made.cast()) })
}
