//! A pool on Windows: a section of the paging file, reserved for its whole length and
//! committed part by part. Committing a page through one view commits it for every view. The
//! host counts what is committed against all it can ever give, also what nobody touched, so a
//! pool commits only what is used.
//!
//! A pool with room for files is a placeholder of both lengths: the section's view takes the
//! first part, and the rest is cut into pieces as files are shown there. A view can only be
//! taken away whole, so the pages of files never are where the section's view is.
//!
//! The section allows code, and only the view of the process that made it does: a process
//! that opens the pool maps it for reading and writing alone.

use crate::{PAGE, VIEW};
use std::collections::BTreeMap;
use std::io::{Error, ErrorKind, Result};
use std::ops::Range;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard};
use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_INVALID_ADDRESS, HANDLE, INVALID_HANDLE_VALUE,
};
use windows_sys::Win32::System::Memory::{
    CreateFileMappingW, DiscardVirtualMemory, MapViewOfFile3, UnmapViewOfFile, UnmapViewOfFile2,
    VirtualAlloc, VirtualAlloc2, VirtualFree, VirtualProtect, VirtualQuery, VirtualUnlock,
    MEMORY_BASIC_INFORMATION, MEMORY_MAPPED_VIEW_ADDRESS, MEM_COMMIT, MEM_PRESERVE_PLACEHOLDER,
    MEM_RELEASE, MEM_REPLACE_PLACEHOLDER, MEM_RESERVE, MEM_RESERVE_PLACEHOLDER,
    PAGE_EXECUTE_READWRITE, PAGE_NOACCESS, PAGE_READONLY, PAGE_READWRITE, SEC_RESERVE,
};
use windows_sys::Win32::System::Threading::GetCurrentProcess;

/// Joins the placeholders of a range into one (`MEM_COALESCE_PLACEHOLDERS`).
const COALESCE: u32 = 0x1;

/// How much is committed at a time. A call of the host takes about as long for this much as for
/// one page.
const PART: u64 = 64 * 1024;

pub(crate) struct Section {
    section: HANDLE,
    view: *mut u8,
    // Whether this view may hold code: the maker's does.
    code: bool,
    len: u64,
    // Which parts are committed, a bit each. Only the maker commits, so only it knows.
    ready: Option<Vec<AtomicU64>>,
    // Held while parts are committed, and while pages have another access for a moment.
    access: Mutex<()>,
    room: Option<Room>,
    // Whether the view is not there now, and its addresses are kept for it.
    away: Mutex<bool>,
}

/// The addresses after a pool's view, for pages of files.
struct Room {
    base: *mut u8,
    len: usize,
    // How many bytes of pages each piece shows, by where the piece is in the room. What is
    // between two of them is one placeholder, however often pieces of it were shown: the host
    // keeps a record of each, in memory it cannot page out.
    shown: Mutex<BTreeMap<u64, usize>>,
}

// SAFETY: the view is raw memory reached through pointers the callers answer for, and the
// handle is of a kernel object any thread may use.
unsafe impl Send for Section {}
// SAFETY: as above.
unsafe impl Sync for Section {}

impl Section {
    pub(crate) fn create(len: u64, room: u64) -> Result<Self> {
        // No name that another program could open, and not inherited: a guest process is
        // given a handle of its own.
        // SAFETY: the call takes plain values; no attributes and no name are passed.
        let section = unsafe {
            CreateFileMappingW(
                INVALID_HANDLE_VALUE,
                std::ptr::null(),
                PAGE_EXECUTE_READWRITE | SEC_RESERVE,
                (len >> 32) as u32,
                len as u32,
                std::ptr::null(),
            )
        };
        if section.is_null() {
            return Err(Error::last_os_error());
        }
        if room == 0 {
            // SAFETY: the handle was made above and is owned by the result.
            return unsafe { Self::map(section, len, true) };
        }
        match Self::place(section, len as usize, room as usize) {
            Ok(made) => Ok(made),
            Err(error) => {
                // SAFETY: the handle is this function's to close on failure.
                unsafe { CloseHandle(section) };
                Err(error)
            }
        }
    }

    /// The view of `section` with `room` bytes of addresses after it. The result owns the
    /// handle; after a failure the caller still does.
    fn place(section: HANDLE, len: usize, room: usize) -> Result<Self> {
        // SAFETY: a new range anywhere the system chooses; nothing of this process is touched.
        let base: *mut u8 = unsafe {
            VirtualAlloc2(
                GetCurrentProcess(),
                std::ptr::null(),
                len + room,
                MEM_RESERVE | MEM_RESERVE_PLACEHOLDER,
                PAGE_NOACCESS,
                std::ptr::null_mut(),
                0,
            )
        }
        .cast();
        if base.is_null() {
            return Err(Error::last_os_error());
        }
        if let Err(error) = split(base, len) {
            // SAFETY: the range was made above, and is still one placeholder.
            unsafe { VirtualFree(base.cast(), 0, MEM_RELEASE) };
            return Err(error);
        }
        let room = Room {
            // SAFETY: inside the range made above.
            base: unsafe { base.add(len) },
            len: room,
            shown: Mutex::new(BTreeMap::new()),
        };
        // SAFETY: the first `len` bytes are a placeholder of exactly that size, and the section
        // is as long.
        let shown = unsafe { replace(section, base, 0, len, PAGE_EXECUTE_READWRITE) };
        if let Err(error) = shown {
            // SAFETY: the placeholder that was to become the view. `room` releases the other.
            unsafe { VirtualFree(base.cast(), 0, MEM_RELEASE) };
            return Err(error);
        }
        Ok(Self {
            section,
            view: base,
            code: true,
            len: len as u64,
            ready: Some(no_parts(len as u64)),
            access: Mutex::default(),
            room: Some(room),
            away: Mutex::default(),
        })
    }

    pub(crate) fn show_file(
        &self,
        piece: u64,
        file: u32,
        from: u64,
        len: u64,
        write: bool,
    ) -> Result<()> {
        self.room()?.show(piece, file, from, len as usize, write)
    }

    pub(crate) fn hide_file(&self, piece: u64) -> Result<()> {
        self.room()?.hide(piece)
    }

    fn room(&self) -> Result<&Room> {
        self.room
            .as_ref()
            .ok_or_else(|| Error::new(ErrorKind::InvalidInput, "the pool has no room for files"))
    }

    /// # Safety
    ///
    /// `handle` is this process's own handle of a section of at least `len` bytes. The result
    /// owns it.
    pub(crate) unsafe fn open(handle: usize, len: u64) -> Result<Self> {
        // SAFETY: the caller's contract.
        unsafe { Self::map(handle as HANDLE, len, false) }
    }

    /// # Safety
    ///
    /// As [`Section::open`].
    unsafe fn map(section: HANDLE, len: u64, code: bool) -> Result<Self> {
        let access = if code {
            PAGE_EXECUTE_READWRITE
        } else {
            PAGE_READWRITE
        };
        match Self::view(section, len as usize, access) {
            Ok(view) => Ok(Self {
                section,
                view,
                code,
                len,
                ready: code.then(|| no_parts(len)),
                access: Mutex::default(),
                room: None,
                away: Mutex::default(),
            }),
            Err(error) => {
                // SAFETY: the handle is this function's to close on failure.
                unsafe { CloseHandle(section) };
                Err(error)
            }
        }
    }

    /// A view of `section` in a placeholder, so that its addresses can be kept without it.
    fn view(section: HANDLE, len: usize, access: u32) -> Result<*mut u8> {
        // SAFETY: a new range anywhere the system chooses; nothing of this process is touched.
        let base: *mut u8 = unsafe {
            VirtualAlloc2(
                GetCurrentProcess(),
                std::ptr::null(),
                len,
                MEM_RESERVE | MEM_RESERVE_PLACEHOLDER,
                PAGE_NOACCESS,
                std::ptr::null_mut(),
                0,
            )
        }
        .cast();
        if base.is_null() {
            return Err(Error::last_os_error());
        }
        // SAFETY: the placeholder was made above, with the section's length.
        unsafe { replace(section, base, 0, len, access) }.inspect_err(|_| {
            // SAFETY: the placeholder is still one, and nobody else knows of it.
            unsafe { VirtualFree(base.cast(), 0, MEM_RELEASE) };
        })?;
        Ok(base)
    }

    fn away(&self) -> MutexGuard<'_, bool> {
        self.away.lock().unwrap_or_else(|held| held.into_inner())
    }

    pub(crate) fn leave(&self) -> Result<()> {
        let mut away = self.away();
        if *away {
            return Ok(());
        }
        let view = MEMORY_MAPPED_VIEW_ADDRESS {
            Value: self.view.cast(),
        };
        // SAFETY: the view is this value's own, and nobody reaches it by the caller's contract.
        if unsafe { UnmapViewOfFile2(GetCurrentProcess(), view, MEM_PRESERVE_PLACEHOLDER) } == 0 {
            return Err(Error::last_os_error());
        }
        *away = true;
        Ok(())
    }

    pub(crate) fn come_back(&self) -> Result<()> {
        let mut away = self.away();
        if *away {
            // SAFETY: the placeholder is the one the view left, of its length.
            unsafe {
                replace(
                    self.section,
                    self.view,
                    0,
                    self.len as usize,
                    PAGE_READWRITE,
                )
            }?;
            *away = false;
        }
        Ok(())
    }

    pub(crate) fn handle(&self) -> usize {
        self.section as usize
    }

    pub(crate) fn base(&self) -> *mut u8 {
        self.view
    }

    pub(crate) fn commit(&self, at: u64, len: u64) -> Result<()> {
        let Some(ready) = &self.ready else {
            return self.commit_pages(at, len);
        };
        let parts = at / PART..(at + len).div_ceil(PART);
        if parts.clone().all(|part| is_ready(ready, part)) {
            return Ok(());
        }
        let _access = self.access.lock().unwrap_or_else(|held| held.into_inner());
        // What is committed already may have been given another access, which committing it once
        // more would take away.
        for run in runs(parts, |part| !is_ready(ready, part)) {
            let at = run.start * PART;
            self.commit_pages(at, (run.end * PART).min(self.len) - at)?;
            for part in run {
                ready[(part / 64) as usize].fetch_or(1 << (part % 64), Ordering::Release);
            }
        }
        Ok(())
    }

    pub(crate) fn parts(&self) -> *const u64 {
        self.ready
            .as_ref()
            .map_or(std::ptr::null(), |ready| ready.as_ptr().cast())
    }

    /// How many bytes are committed, for the maker.
    pub(crate) fn committed(&self) -> u64 {
        let parts = self.ready.iter().flatten();
        let parts: u32 = parts
            .map(|it| it.load(Ordering::Acquire).count_ones())
            .sum();
        (u64::from(parts) * PART).min(self.len)
    }

    /// Whether a read or a write of the byte at `at`, which the host refused, can be done now.
    pub(crate) fn touched(&self, at: u64) -> bool {
        if self.commit(at - at % PAGE, PAGE).is_err() {
            return false;
        }
        // Another thread may have committed it since, or the page is shut.
        let _access = self.access.lock().unwrap_or_else(|held| held.into_inner());
        // SAFETY: zeros are a value of the type, and the call fills it.
        let mut about: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
        // SAFETY: the address is inside the view, as `Pool` checked, and is only asked about.
        let told = unsafe {
            VirtualQuery(
                self.view.add(at as usize).cast(),
                &mut about,
                size_of::<MEMORY_BASIC_INFORMATION>(),
            )
        };
        told != 0 && about.State == MEM_COMMIT && about.Protect != PAGE_NOACCESS
    }

    fn commit_pages(&self, at: u64, len: u64) -> Result<()> {
        // SAFETY: the range is inside the view, as `Pool` checked.
        let committed = unsafe {
            VirtualAlloc(
                self.view.add(at as usize).cast(),
                len as usize,
                MEM_COMMIT,
                PAGE_READWRITE,
            )
        };
        if committed.is_null() {
            return Err(Error::last_os_error());
        }
        Ok(())
    }
}

impl Section {
    pub(crate) fn allow_code(&self, at: u64, len: u64) -> Result<()> {
        if !self.code {
            return Err(Error::new(
                ErrorKind::PermissionDenied,
                "only the process that made the pool runs code in it",
            ));
        }
        let mut before = 0;
        // SAFETY: the range is inside the view and committed, as `Pool` and its caller answer
        // for; the pages keep their contents.
        let done = unsafe {
            VirtualProtect(
                self.view.add(at as usize).cast(),
                len as usize,
                PAGE_EXECUTE_READWRITE,
                &mut before,
            )
        };
        if done == 0 {
            return Err(Error::last_os_error());
        }
        Ok(())
    }

    pub(crate) fn shut(&self, at: u64, len: u64, shut: bool) -> Result<()> {
        self.commit(at, len)?;
        let _access = self.access.lock().unwrap_or_else(|held| held.into_inner());
        let access = if shut { PAGE_NOACCESS } else { PAGE_READWRITE };
        self.protect(at, len, access).map(drop)
    }

    /// Gives committed pages another access, and returns the first one's access before. They
    /// keep their contents.
    fn protect(&self, at: u64, len: u64, access: u32) -> Result<u32> {
        let mut before = 0;
        // SAFETY: the range is inside the view, as the callers checked. A touch that the new
        // access does not allow is a fault, which is the callers' to answer for.
        let done = unsafe {
            VirtualProtect(
                self.view.add(at as usize).cast(),
                len as usize,
                access,
                &mut before,
            )
        };
        if done == 0 {
            return Err(Error::last_os_error());
        }
        Ok(before)
    }

    /// `behind` says whether the view goes on after these pages.
    pub(crate) fn discard(&self, at: u64, len: u64, behind: bool) -> Result<()> {
        let Some(ready) = &self.ready else {
            return self.discard_run(at, len, behind);
        };
        // What was never committed has no memory to give back.
        let parts = at / PART..(at + len).div_ceil(PART);
        for run in runs(parts, |part| is_ready(ready, part)) {
            let from = at.max(run.start * PART);
            let to = (at + len).min(run.end * PART);
            let behind = to < self.len && is_ready(ready, to / PART);
            self.discard_run(from, to - from, behind)?;
        }
        Ok(())
    }

    fn discard_run(&self, at: u64, len: u64, behind: bool) -> Result<()> {
        let _access = self.access.lock().unwrap_or_else(|held| held.into_inner());
        // The system looks at every committed page from these on that has the same access before
        // it discards any: a gibibyte of them takes 11 ms. So the page behind gets another
        // access for as long as the call takes. Whoever reads or writes it meanwhile still can.
        let apart = match behind {
            true => self.protect(at + len, PAGE, PAGE_EXECUTE_READWRITE).ok(),
            false => None,
        };
        let discarded = self.discard_pages(at, len);
        if let Some(before) = apart {
            self.protect(at + len, PAGE, before)?;
        }
        discarded
    }

    fn discard_pages(&self, at: u64, len: u64) -> Result<()> {
        // A view of a section cannot be decommitted, and resetting or offering it leaves both
        // its contents and its memory where they are. Discarding is what gives the memory back.
        // SAFETY: the range is inside the view and committed, as `Pool` and its caller answer
        // for; the call drops the pages' contents and nothing else.
        let error =
            unsafe { DiscardVirtualMemory(self.view.add(at as usize).cast(), len as usize) };
        if error != 0 {
            return Err(Error::from_raw_os_error(error as i32));
        }
        Ok(())
    }

    pub(crate) fn let_go(&self, at: u64, len: u64) {
        // Unlocking pages that are not locked takes them out of the process's working set. The
        // call then says they were not locked, which is no failure here.
        // SAFETY: the range is inside the view, as `Pool` checked; the pages stay readable and
        // keep their contents.
        unsafe { VirtualUnlock(self.view.add(at as usize).cast(), len as usize) };
    }
}

fn no_parts(len: u64) -> Vec<AtomicU64> {
    let words = len.div_ceil(PART).div_ceil(64);
    (0..words).map(|_| AtomicU64::new(0)).collect()
}

fn is_ready(ready: &[AtomicU64], part: u64) -> bool {
    ready[(part / 64) as usize].load(Ordering::Acquire) & 1 << (part % 64) != 0
}

/// The parts of `parts` that `wanted` says yes to, those that lie together as one range.
fn runs(parts: Range<u64>, wanted: impl Fn(u64) -> bool) -> Vec<Range<u64>> {
    let mut runs: Vec<Range<u64>> = Vec::new();
    for part in parts.filter(|&part| wanted(part)) {
        match runs.last_mut() {
            Some(run) if run.end == part => run.end += 1,
            _ => runs.push(part..part + 1),
        }
    }
    runs
}

/// Makes the first `len` bytes of the placeholder at `at` a placeholder of their own.
fn split(at: *mut u8, len: usize) -> Result<()> {
    // SAFETY: the call changes placeholders only, and fails for anything else.
    let done = unsafe { VirtualFree(at.cast(), len, MEM_RELEASE | MEM_PRESERVE_PLACEHOLDER) };
    if done == 0 {
        return Err(Error::last_os_error());
    }
    Ok(())
}

/// Puts a view of `section` in place of the placeholder at `at`, which is exactly the whole
/// pages that `len` bytes take. The host refuses a length past the end of the section, also
/// within the last page, so the last bytes of a file are asked for as they are.
///
/// # Safety
///
/// `section` is a handle of a section. Nobody uses the addresses for anything else.
unsafe fn replace(section: HANDLE, at: *mut u8, from: u64, len: usize, access: u32) -> Result<()> {
    // SAFETY: the caller's contract; the call fails where there is no such placeholder.
    let view = unsafe {
        MapViewOfFile3(
            section,
            GetCurrentProcess(),
            at.cast(),
            from,
            len,
            MEM_REPLACE_PLACEHOLDER,
            access,
            std::ptr::null_mut(),
            0,
        )
    };
    if view.Value.is_null() {
        return Err(Error::last_os_error());
    }
    Ok(())
}

// SAFETY: the room is raw addresses reached through pointers the callers answer for, and what
// is shown there is changed under the lock.
unsafe impl Send for Room {}
// SAFETY: as above.
unsafe impl Sync for Room {}

impl Room {
    fn show(&self, piece: u64, file: u32, from: u64, len: usize, write: bool) -> Result<()> {
        let mut shown = self.shown.lock().unwrap_or_else(|held| held.into_inner());
        self.clear(&mut shown, piece)?;
        // SAFETY: the piece is inside the room, as `Pool` checked.
        let at = unsafe { self.base.add(piece as usize) };
        let pages = len.next_multiple_of(PAGE as usize);
        // The view needs a placeholder of exactly its own size: the piece's, or the part of it
        // that the file has.
        match split(at, VIEW as usize) {
            // It is exactly a piece already: it was shown before, or is all that is left.
            Err(error) if error.raw_os_error() == Some(ERROR_INVALID_ADDRESS as i32) => {}
            done => done?,
        }
        if pages != VIEW as usize {
            split(at, pages)?;
        }
        let access = if write { PAGE_READWRITE } else { PAGE_READONLY };
        // SAFETY: `file` is the handle of a file's memory, which `Pool` was given.
        if let Err(error) = unsafe { replace(file as usize as HANDLE, at, from, len, access) } {
            self.join(&shown, piece, pages)?;
            return Err(error);
        }
        shown.insert(piece, pages);
        Ok(())
    }

    fn hide(&self, piece: u64) -> Result<()> {
        let mut shown = self.shown.lock().unwrap_or_else(|held| held.into_inner());
        self.clear(&mut shown, piece)
    }

    /// Takes away the view at `piece`, if there is one.
    fn clear(&self, shown: &mut BTreeMap<u64, usize>, piece: u64) -> Result<()> {
        let Some(&len) = shown.get(&piece) else {
            return Ok(());
        };
        // SAFETY: the piece is inside the room, and a view of this room begins there.
        let at = unsafe { self.base.add(piece as usize) };
        // SAFETY: as above.
        let done = unsafe {
            UnmapViewOfFile2(
                GetCurrentProcess(),
                MEMORY_MAPPED_VIEW_ADDRESS { Value: at.cast() },
                MEM_PRESERVE_PLACEHOLDER,
            )
        };
        if done == 0 {
            return Err(Error::last_os_error());
        }
        shown.remove(&piece);
        self.join(shown, piece, len)
    }

    /// Makes `piece`, which has no view any more, one placeholder with what is free around it.
    /// A view that was shorter than the piece, with its `len` bytes of pages, left two of it.
    fn join(&self, shown: &BTreeMap<u64, usize>, piece: u64, len: usize) -> Result<()> {
        let before = shown.range(..piece).next_back();
        let from = before.map_or(0, |(&other, _)| other + VIEW);
        let after = shown.range(piece..).next();
        let to = after.map_or(self.len as u64, |(&other, _)| other);
        if to - from == VIEW && len == VIEW as usize {
            return Ok(());
        }
        // SAFETY: the range is this room's, and begins and ends where a piece does, or the room.
        let at = unsafe { self.base.add(from as usize) };
        // SAFETY: only placeholders are in the range.
        let done = unsafe { VirtualFree(at.cast(), (to - from) as usize, MEM_RELEASE | COALESCE) };
        if done == 0 {
            return Err(Error::last_os_error());
        }
        Ok(())
    }
}

impl Drop for Room {
    fn drop(&mut self) {
        let shown = self
            .shown
            .get_mut()
            .unwrap_or_else(|held| held.into_inner());
        let pieces: Vec<u64> = shown.keys().copied().collect();
        let mut shown = std::mem::take(shown);
        for piece in pieces {
            let _ = self.clear(&mut shown, piece);
        }
        // SAFETY: the range is this value's own: placeholders only, joined and then released.
        unsafe {
            VirtualFree(self.base.cast(), self.len, MEM_RELEASE | COALESCE);
            VirtualFree(self.base.cast(), 0, MEM_RELEASE);
        }
    }
}

impl Drop for Section {
    fn drop(&mut self) {
        let away = *self.away();
        // SAFETY: the view, or the addresses kept for it, and the handle are this value's own.
        unsafe {
            if away {
                VirtualFree(self.view.cast(), 0, MEM_RELEASE);
            } else {
                UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS {
                    Value: self.view.cast(),
                });
            }
            CloseHandle(self.section);
        }
    }
}
