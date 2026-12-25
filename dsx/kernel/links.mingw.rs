//! A connection over a named pipe of Windows.
//!
//! The host's own pool of threads says when something ended, so no thread waits for a
//! connection.
//!
//! A program of the host that starts again says so by opening a pipe of this process's once
//! ([`super::listens_name`]): Windows tells nobody when a named pipe is made, so the program
//! tells. This process waits for that with one connect under way on each such pipe, which the
//! pool of threads hears end; no thread of its own waits, and nothing looks on a timer. Only the
//! program's keeper may open the pipe, which Windows sees to: the pipe lets in that user (or the
//! host's service) alone, to read, and nobody to make another of it. A program inside this
//! process's container is not let in, since the pipe names no container.

//!
//! Memory that the guest's program lends a program of the host goes over a pipe of its own, one
//! for each loan: the program listens for it at its own place with a dot and the key's two words
//! after it, as 32 digits. This process opens that pipe, which must be the same keeper's, and
//! writes which memory it is ([`dsx_memory::Lent`]). The program maps it and keeps the pipe open
//! for as long as it uses the memory: the pipe's end is its word that it let go of it, and comes
//! too when the program ends in any way.

use super::{Carrier, Keeper, Link, Loan, PipeEnd, Presence, Program};
use std::cell::UnsafeCell;
use std::ffi::c_void;
use std::io;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use windows_sys::Win32::Foundation::{
    CloseHandle, LocalFree, ERROR_IO_PENDING, ERROR_NO_DATA, ERROR_PIPE_BUSY, ERROR_PIPE_CONNECTED,
    HANDLE, INVALID_HANDLE_VALUE,
};
use windows_sys::Win32::Security::Authorization::ConvertStringSidToSidW;
use windows_sys::Win32::Security::{
    AddAccessAllowedAce, CreateWellKnownSid, EqualSid, GetAce, GetKernelObjectSecurity,
    GetSecurityDescriptorOwner, GetSecurityDescriptorSacl, GetSidSubAuthority, GetTokenInformation,
    InitializeAcl, InitializeSecurityDescriptor, IsWellKnownSid, SetSecurityDescriptorDacl,
    TokenOwner, TokenUser, WinLocalSystemSid, ACE_HEADER, LABEL_SECURITY_INFORMATION,
    OWNER_SECURITY_INFORMATION, PSID, SECURITY_ATTRIBUTES, SECURITY_DESCRIPTOR,
    SYSTEM_MANDATORY_LABEL_ACE, TOKEN_OWNER, TOKEN_QUERY, TOKEN_USER,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, ReadFile, WriteFile, FILE_APPEND_DATA, FILE_FLAG_FIRST_PIPE_INSTANCE,
    FILE_FLAG_OVERLAPPED, FILE_GENERIC_READ, FILE_GENERIC_WRITE, OPEN_EXISTING, PIPE_ACCESS_DUPLEX,
    SECURITY_IDENTIFICATION, SECURITY_SQOS_PRESENT,
};
use windows_sys::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, WaitNamedPipeW,
    PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE,
};
use windows_sys::Win32::System::Threading::{
    CancelThreadpoolIo, CloseThreadpoolIo, CreateThreadpoolIo, GetCurrentProcess, OpenProcessToken,
    StartThreadpoolIo, TrySubmitThreadpoolCallback, PTP_CALLBACK_INSTANCE, PTP_IO,
};
use windows_sys::Win32::System::IO::{CancelIoEx, OVERLAPPED};

/// Reading and writing. All of writing to a file would ask, of a pipe, to serve it too
/// (`FILE_CREATE_PIPE_INSTANCE`, which is the same bit), and a service gives that to nobody.
const USE: u32 = (FILE_GENERIC_READ | FILE_GENERIC_WRITE) & !FILE_APPEND_DATA;

/// How long a program that has all its pipes in use may take to have another.
const BUSY_MS: u32 = 5000;

struct Asked {
    link: Arc<Link>,
    place: Vec<u16>,
    keeper: Keeper,
}

/// Opens the pipe of `program` for `link`, on a thread of the host's pool: one whose program has
/// no pipe free is waited for, which no processor of the kernel does.
pub(super) fn carry(link: &Arc<Link>, program: &Program, _: Option<&Returns>) {
    let asked = Box::into_raw(Box::new(Asked {
        link: link.clone(),
        place: (program.place.encode_utf16())
            .chain(std::iter::once(0))
            .collect(),
        keeper: program.keeper,
    }));
    // SAFETY: the call back gets `asked` once, or never when this says so.
    if unsafe { TrySubmitThreadpoolCallback(Some(open), asked.cast(), std::ptr::null()) } == 0 {
        // SAFETY: nobody else has it.
        unsafe { Box::from_raw(asked) }.link.refused();
    }
}

/// What carries a connection over `pipe`, which it closes. A pipe of Windows goes both ways, so its
/// end is one handle.
pub(super) fn over(pipe: PipeEnd) -> io::Result<Box<dyn Carrier>> {
    // SAFETY: the caller gives the pipe away, which was opened to be used so.
    let pipe = unsafe { Busy::new(pipe.reads as HANDLE, close_pipe) }?;
    Ok(Box::new(Over(pipe)))
}

unsafe extern "system" fn open(_: PTP_CALLBACK_INSTANCE, asked: *mut c_void) {
    // SAFETY: what `carry` handed over, once.
    let asked = unsafe { Box::from_raw(asked.cast::<Asked>()) };
    match open_busy(&asked.place, asked.keeper) {
        Ok(busy) => asked.link.answered(Box::new(Pipe {
            busy,
            place: asked.place,
            keeper: asked.keeper,
        })),
        Err(_) => asked.link.refused(),
    }
}

/// Room for what the host says of a user, aligned for any of it.
type Told = [u64; 64];

/// Whether the pipe belongs to `keeper`, by the host's own word.
fn kept_by(pipe: HANDLE, keeper: Keeper) -> bool {
    owned(pipe, |owner| match keeper {
        // SAFETY: the owner was just read.
        Keeper::Service => unsafe { IsWellKnownSid(owner, WinLocalSystemSid) != 0 },
        Keeper::User => is_this_user(owner),
    })
}

/// Whether the pipe's owner is one `is` says yes to. A user's program cannot make another user its
/// pipe's owner.
fn owned(pipe: HANDLE, is: impl FnOnce(PSID) -> bool) -> bool {
    let mut told: Told = [0; 64];
    let mut owner: PSID = std::ptr::null_mut();
    let (mut needed, mut by_default) = (0, 0);
    // SAFETY: an open pipe, and room of the size given; the owner lies in that room.
    let known = unsafe {
        GetKernelObjectSecurity(
            pipe,
            OWNER_SECURITY_INFORMATION,
            told.as_mut_ptr().cast(),
            size_of::<Told>() as u32,
            &mut needed,
        ) != 0
            && GetSecurityDescriptorOwner(told.as_mut_ptr().cast(), &mut owner, &mut by_default)
                != 0
            && !owner.is_null()
    };
    known && is(owner)
}

/// The integrity level of a program with the rights a user's programs have
/// (`SECURITY_MANDATORY_MEDIUM_RID`).
const MEDIUM: u32 = 0x2000;

/// Whether the pipe is one that a program of the user `owner` (an `S-1-...` string) made with the
/// rights the user's programs have. One of the user's that runs with lower rights, as a browser's
/// page does, owns its pipes too: Windows labels those with its integrity level.
fn made_by(pipe: HANDLE, owner: &str) -> bool {
    let mut user: PSID = std::ptr::null_mut();
    // SAFETY: a string that ends with a zero; what is made is freed below.
    if unsafe { ConvertStringSidToSidW(wide(owner).as_ptr(), &mut user) } == 0 {
        return false;
    }
    // SAFETY: two valid SIDs.
    let own = owned(pipe, |owner| unsafe { EqualSid(owner, user) != 0 });
    // SAFETY: made above, and not used after.
    unsafe { LocalFree(user) };
    own && integrity(pipe).is_some_and(|level| level >= MEDIUM)
}

/// The integrity level the pipe is labelled with; medium for one without a label, as Windows has
/// it. `None` when Windows does not say.
fn integrity(pipe: HANDLE) -> Option<u32> {
    let mut told: Told = [0; 64];
    let (mut needed, mut present, mut by_default) = (0, 0, 0);
    let mut labels = std::ptr::null_mut();
    // SAFETY: an open pipe, and room of the size given; the list lies in that room.
    let known = unsafe {
        GetKernelObjectSecurity(
            pipe,
            LABEL_SECURITY_INFORMATION,
            told.as_mut_ptr().cast(),
            size_of::<Told>() as u32,
            &mut needed,
        ) != 0
            && GetSecurityDescriptorSacl(
                told.as_mut_ptr().cast(),
                &mut present,
                &mut labels,
                &mut by_default,
            ) != 0
    };
    if !known {
        return None;
    }
    if present == 0 || labels.is_null() {
        return Some(MEDIUM);
    }
    // SAFETY: a list Windows made, whose count says how many entries it has.
    let count = unsafe { (*labels).AceCount };
    for index in 0..u32::from(count) {
        let mut entry: *mut c_void = std::ptr::null_mut();
        // SAFETY: an entry of the list, which starts with its header; a label's holds a SID, the
        // last part of which is the level.
        unsafe {
            if GetAce(labels, index, &mut entry) == 0 {
                return None;
            }
            if u32::from((*entry.cast::<ACE_HEADER>()).AceType) == LABEL {
                let label = entry.cast::<SYSTEM_MANDATORY_LABEL_ACE>();
                let sid = (&raw mut (*label).SidStart).cast::<c_void>();
                return Some(*GetSidSubAuthority(sid, 0));
            }
        }
    }
    Some(MEDIUM)
}

/// The kind of a label's entry (`SYSTEM_MANDATORY_LABEL_ACE_TYPE`).
const LABEL: u32 = 0x11;

/// Whether `owner` is who runs this process, or whom the host makes the owner of what this
/// process makes: for an administrator's process those are all administrators.
fn is_this_user(owner: PSID) -> bool {
    let mut token: HANDLE = std::ptr::null_mut();
    // SAFETY: this process's own token, closed below.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
        return false;
    }
    let same = [TokenUser, TokenOwner].into_iter().any(|which| {
        let mut told: Told = [0; 64];
        let mut length = 0;
        let size = size_of::<Told>() as u32;
        // SAFETY: room of the size given, aligned for what is asked, which starts with the SID's
        // address: that lies in the same room.
        unsafe {
            if GetTokenInformation(token, which, told.as_mut_ptr().cast(), size, &mut length) == 0 {
                return false;
            }
            let who = if which == TokenUser {
                (*told.as_ptr().cast::<TOKEN_USER>()).User.Sid
            } else {
                (*told.as_ptr().cast::<TOKEN_OWNER>()).Owner
            };
            EqualSid(owner, who) != 0
        }
    });
    // SAFETY: opened above.
    unsafe { CloseHandle(token) };
    same
}

/// How something that was started for a `T` ended: the host's error number, 0 for none, and how
/// many bytes it was.
pub(crate) type Ended<T> = fn(&Arc<T>, u32, usize);

/// What is under way, as the host hands it back: the first field's address.
#[repr(C)]
struct Under {
    overlapped: OVERLAPPED,
    /// Takes the whole, whose beginning this is.
    done: unsafe fn(*mut Under, u32, usize),
}

/// One thing under way for a `T`, which it keeps.
#[repr(C)]
struct UnderFor<T> {
    under: Under,
    whose: Arc<T>,
    ended: Ended<T>,
}

/// # Safety
///
/// `under` is the beginning of an `UnderFor<T>` that was let go as a box, and is taken once.
unsafe fn ended<T>(under: *mut Under, result: u32, count: usize) {
    // SAFETY: the caller's contract.
    let under = unsafe { Box::from_raw(under.cast::<UnderFor<T>>()) };
    (under.ended)(&under.whose, result, count);
}

/// An open pipe or socket, and what is under way on it.
pub(crate) struct Busy {
    /// The handle, until it is closed.
    handle: Mutex<Option<HANDLE>>,
    io: PTP_IO,
    over: AtomicBool,
    /// How the host closes such a handle.
    shut: unsafe fn(HANDLE),
}

// SAFETY: the handles are the host's, for any thread to use.
unsafe impl Send for Busy {}
// SAFETY: as above.
unsafe impl Sync for Busy {}

impl Busy {
    /// # Safety
    ///
    /// `handle` is open for such use and the caller's, who gives it away: `shut` closes it, also
    /// when this fails.
    pub(crate) unsafe fn new(handle: HANDLE, shut: unsafe fn(HANDLE)) -> io::Result<Self> {
        // SAFETY: the caller's contract.
        let io = unsafe {
            CreateThreadpoolIo(handle, Some(done), std::ptr::null_mut(), std::ptr::null())
        };
        if io == 0 {
            let error = io::Error::last_os_error();
            // SAFETY: as above.
            unsafe { shut(handle) };
            return Err(error);
        }
        Ok(Self {
            handle: Mutex::new(Some(handle)),
            io,
            over: AtomicBool::new(false),
            shut,
        })
    }

    /// Calls `what` with the handle, while it is open. Nobody closes it meanwhile: this
    /// process's container has the host end it for the use of a handle that is closed, and
    /// another thread may have been given the same number. So `what` never waits, nor asks this
    /// for the handle again.
    pub(crate) fn with<T>(&self, what: impl FnOnce(HANDLE) -> T) -> Option<T> {
        let handle = self.handle.lock().unwrap_or_else(|held| held.into_inner());
        handle.map(what)
    }

    /// Whether the handle is closed.
    pub(crate) fn closed(&self) -> bool {
        self.with(|_| ()).is_none()
    }

    /// Starts something with `begin`, which says as the host's calls do whether it did. `ended`
    /// is called once then, on a thread of the pool.
    pub(crate) fn start<T: Send + Sync + 'static>(
        &self,
        whose: &Arc<T>,
        told: Ended<T>,
        begin: impl FnOnce(HANDLE, *mut OVERLAPPED) -> i32,
    ) -> io::Result<()> {
        self.begun(whose, told, false, begin).map(drop)
    }

    /// As [`Self::start`], on a handle whose host tells the pool nothing of what ended at once
    /// (`FILE_SKIP_COMPLETION_PORT_ON_SUCCESS`): how many bytes that was then, and `ended` is not called.
    pub(crate) fn start_or_end<T: Send + Sync + 'static>(
        &self,
        whose: &Arc<T>,
        told: Ended<T>,
        begin: impl FnOnce(HANDLE, *mut OVERLAPPED) -> i32,
    ) -> io::Result<Option<usize>> {
        self.begun(whose, told, true, begin)
    }

    fn begun<T: Send + Sync + 'static>(
        &self,
        whose: &Arc<T>,
        told: Ended<T>,
        at_once: bool,
        begin: impl FnOnce(HANDLE, *mut OVERLAPPED) -> i32,
    ) -> io::Result<Option<usize>> {
        // Held until the host has what is started: the handle stays open for that long.
        let open = self.handle.lock().unwrap_or_else(|held| held.into_inner());
        let handle = open.ok_or(io::ErrorKind::NotConnected)?;
        let under = Box::into_raw(Box::new(UnderFor {
            under: Under {
                // SAFETY: zeros are a fresh one.
                overlapped: unsafe { std::mem::zeroed() },
                done: ended::<T>,
            },
            whose: whose.clone(),
            ended: told,
        }));
        // SAFETY: the pool is told before each one that it is to hear of, and told otherwise
        // when there is none after all.
        unsafe { StartThreadpoolIo(self.io) };
        let ended = match begin(handle, under.cast()) {
            0 => Err(io::Error::last_os_error()),
            _ if !at_once => return Ok(None),
            // SAFETY: the host is done with it, and wrote there how many bytes it was.
            _ => Ok(Some(unsafe { (*under).under.overlapped.InternalHigh })),
        };
        if (ended.as_ref()).is_err_and(|it| it.raw_os_error() == Some(ERROR_IO_PENDING as i32)) {
            return Ok(None);
        }
        // SAFETY: the host has nothing of it any more and tells nobody, so it is this function's again.
        unsafe {
            CancelThreadpoolIo(self.io);
            drop(Box::from_raw(under));
        }
        ended
    }

    pub(super) fn read(
        &self,
        link: &Arc<Link>,
        ended: Ended<Link>,
        to: *mut u8,
        room: usize,
    ) -> io::Result<()> {
        // SAFETY: the memory is the link's, which what is under way keeps.
        self.start(link, ended, |handle, under| unsafe {
            ReadFile(handle, to, room as u32, std::ptr::null_mut(), under)
        })
    }

    pub(super) fn write(
        &self,
        link: &Arc<Link>,
        ended: Ended<Link>,
        from: *const u8,
        length: usize,
    ) -> io::Result<()> {
        // SAFETY: as above.
        self.start(link, ended, |handle, under| unsafe {
            WriteFile(handle, from, length as u32, std::ptr::null_mut(), under)
        })
    }

    pub(crate) fn cancel(&self) {
        // SAFETY: the handle is open.
        self.with(|handle| unsafe { CancelIoEx(handle, std::ptr::null()) });
    }

    /// Closes the handle at once, and what is under way on it ends as given up. [`Busy::close`]
    /// is still to be called when it has.
    pub(crate) fn abandon(&self) {
        let open = (self.handle.lock())
            .unwrap_or_else(|held| held.into_inner())
            .take();
        if let Some(handle) = open {
            // SAFETY: the one owner closes it, once.
            unsafe { (self.shut)(handle) };
        }
    }

    pub(crate) fn close(&self) {
        self.abandon();
        if !self.over.swap(true, Ordering::AcqRel) {
            // SAFETY: nothing is under way, and it is done once.
            unsafe { CloseThreadpoolIo(self.io) };
        }
    }
}

impl Drop for Busy {
    fn drop(&mut self) {
        self.close();
    }
}

unsafe extern "system" fn done(
    _: PTP_CALLBACK_INSTANCE,
    _: *mut c_void,
    overlapped: *mut c_void,
    result: u32,
    count: usize,
    _: PTP_IO,
) {
    let under = overlapped.cast::<Under>();
    // SAFETY: what `start` handed over, once.
    unsafe { ((*under).done)(under, result, count) };
}

pub(crate) unsafe fn close_pipe(pipe: HANDLE) {
    // SAFETY: the caller's contract.
    unsafe { CloseHandle(pipe) };
}

/// A pipe to a program of the host.
struct Pipe {
    busy: Busy,
    /// Where the program listens, with a zero at the end, and whose it has to be.
    place: Vec<u16>,
    keeper: Keeper,
}

/// A pipe that somebody else gave this process.
struct Over(Busy);

/// Opens the pipe at `place` for this process's own use, as a connection of the guest's is
/// opened: for overlapped reads and writes, and only when the pipe belongs to `keeper`.
pub fn open_own(place: &str, keeper: Keeper) -> io::Result<std::os::windows::io::OwnedHandle> {
    use std::os::windows::io::FromRawHandle;
    let place: Vec<u16> = place.encode_utf16().chain(std::iter::once(0)).collect();
    let handle = opened(&place, keeper)?;
    // SAFETY: opened above, and nobody else has it.
    Ok(unsafe { std::os::windows::io::OwnedHandle::from_raw_handle(handle) })
}

/// [`open_own`], for a service that is a program of the user `owner` (an `S-1-...` string): the
/// pipe has to be made by that user's program, and by none that runs with lower rights.
pub fn open_made_by(place: &str, owner: &str) -> io::Result<std::os::windows::io::OwnedHandle> {
    use std::os::windows::io::FromRawHandle;
    let handle = opened_when(&wide(place), |pipe| made_by(pipe, owner))?;
    // SAFETY: opened above, and nobody else has it.
    Ok(unsafe { std::os::windows::io::OwnedHandle::from_raw_handle(handle) })
}

/// The pipe at `place`, opened when it belongs to `keeper`.
fn opened(place: &[u16], keeper: Keeper) -> io::Result<HANDLE> {
    opened_when(place, |pipe| kept_by(pipe, keeper))
}

/// The pipe at `place`, opened when `is_right` says so of it.
fn opened_when(place: &[u16], is_right: impl FnOnce(HANDLE) -> bool) -> io::Result<HANDLE> {
    let handle = loop {
        // SAFETY: the name ends with a zero. The other side may learn who this process
        // is, and may not act as it.
        let handle = unsafe {
            CreateFileW(
                place.as_ptr(),
                USE,
                0,
                std::ptr::null(),
                OPEN_EXISTING,
                FILE_FLAG_OVERLAPPED | SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION,
                std::ptr::null_mut(),
            )
        };
        if handle != INVALID_HANDLE_VALUE {
            break handle;
        }
        let error = io::Error::last_os_error();
        // SAFETY: as above. It returns when a pipe is free, which another may take first.
        if error.raw_os_error() != Some(ERROR_PIPE_BUSY as i32)
            || unsafe { WaitNamedPipeW(place.as_ptr(), BUSY_MS) } == 0
        {
            return Err(error);
        }
    };
    if !is_right(handle) {
        // SAFETY: opened above, and nobody else has it.
        unsafe { CloseHandle(handle) };
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(handle)
}

fn open_busy(place: &[u16], keeper: Keeper) -> io::Result<Busy> {
    let handle = opened(place, keeper)?;
    // SAFETY: the handle was just opened for such use, and nobody else has it.
    unsafe { Busy::new(handle, close_pipe) }
}

/// A loan and the pipe it goes over.
struct Lending {
    pipe: Busy,
    loan: Loan,
    /// How much of the loan's bytes went.
    went: AtomicUsize,
    /// Room for the byte that never comes: a read of it ends when the program closes the pipe.
    end: UnsafeCell<u8>,
    /// The connection the memory was lent over, which ends when the program does not get it.
    link: Mutex<Option<Arc<Link>>>,
}

// SAFETY: `end` is written by the host alone, for the one read there is, and never read.
unsafe impl Sync for Lending {}

/// What a thread of the pool opens the pipe of a loan with.
struct Lends {
    link: Arc<Link>,
    loan: Loan,
    place: Vec<u16>,
    keeper: Keeper,
}

/// The connection ends: its program cannot be reached with what it waits for.
fn unlent(link: &Link) {
    if let Some(carrier) = link.carrier.get() {
        carrier.cancel();
    }
}

unsafe extern "system" fn lend(_: PTP_CALLBACK_INSTANCE, lends: *mut c_void) {
    // SAFETY: what `Pipe::lend` handed over, once.
    let lends = unsafe { Box::from_raw(lends.cast::<Lends>()) };
    let Ok(pipe) = open_busy(&lends.place, lends.keeper) else {
        return unlent(&lends.link);
    };
    let lending = Arc::new(Lending {
        pipe,
        loan: lends.loan,
        went: AtomicUsize::new(0),
        end: UnsafeCell::new(0),
        link: Mutex::new(Some(lends.link)),
    });
    lending.go_on();
}

impl Lending {
    /// Writes what is left, then waits for the program to close the pipe. Under way it keeps
    /// itself: once nothing is, the loan is over.
    fn go_on(self: &Arc<Self>) {
        let went = self.went.load(Ordering::Acquire);
        let left = &self.loan.bytes[went..];
        let started = if left.is_empty() {
            // The program has it, so the connection may outlive the loan or the other way round.
            self.link().take();
            // SAFETY: the byte lives as long as what is under way, which keeps this.
            self.pipe.start(self, Self::ended, |handle, under| unsafe {
                ReadFile(handle, self.end.get(), 1, std::ptr::null_mut(), under)
            })
        } else {
            let length = u32::try_from(left.len()).unwrap_or(u32::MAX);
            // SAFETY: the bytes live as long as what is under way, which keeps this.
            self.pipe.start(self, Self::wrote, |handle, under| unsafe {
                WriteFile(handle, left.as_ptr(), length, std::ptr::null_mut(), under)
            })
        };
        if started.is_err() {
            self.over();
        }
    }

    fn link(&self) -> std::sync::MutexGuard<'_, Option<Arc<Link>>> {
        self.link.lock().unwrap_or_else(|held| held.into_inner())
    }

    fn wrote(this: &Arc<Self>, result: u32, count: usize) {
        if result != 0 || count == 0 {
            return this.over();
        }
        this.went.fetch_add(count, Ordering::AcqRel);
        this.go_on();
    }

    fn ended(this: &Arc<Self>, _: u32, _: usize) {
        this.over();
    }

    fn over(&self) {
        self.pipe.abandon();
        if let Some(link) = self.link().take() {
            unlent(&link);
        }
    }
}

// A pipe that is gone tells it as an end: the host's program is done.
fn came(link: &Arc<Link>, result: u32, count: usize) {
    link.came(if result == 0 { count } else { 0 });
}

fn went(link: &Arc<Link>, result: u32, count: usize) {
    link.went(if result == 0 { count } else { 0 });
}

impl Carrier for Over {
    fn read(&self, link: &Arc<Link>, to: *mut u8, room: usize) -> Result<(), i32> {
        self.0.read(link, came, to, room).map_err(|_| 0)
    }

    fn write(&self, link: &Arc<Link>, from: *const u8, length: usize) -> Result<(), i32> {
        self.0.write(link, went, from, length).map_err(|_| 0)
    }

    fn cancel(&self) {
        self.0.cancel();
    }

    fn close(&self) {
        self.0.close();
    }
}

impl Carrier for Pipe {
    fn read(&self, link: &Arc<Link>, to: *mut u8, room: usize) -> Result<(), i32> {
        self.busy.read(link, came, to, room).map_err(|_| 0)
    }

    fn write(&self, link: &Arc<Link>, from: *const u8, length: usize) -> Result<(), i32> {
        self.busy.write(link, went, from, length).map_err(|_| 0)
    }

    fn cancel(&self) {
        self.busy.cancel();
    }

    fn lends(&self) -> bool {
        true
    }

    fn lend(&self, link: &Arc<Link>, loan: Loan) {
        let key = format!(".{:016x}{:016x}", loan.key[0], loan.key[1]);
        let place = (self.place.iter().copied())
            .filter(|&unit| unit != 0)
            .chain(key.encode_utf16())
            .chain(std::iter::once(0))
            .collect();
        let lends = Box::into_raw(Box::new(Lends {
            link: link.clone(),
            loan,
            place,
            keeper: self.keeper,
        }));
        // SAFETY: the call back gets `lends` once, or never when this says so.
        if unsafe { TrySubmitThreadpoolCallback(Some(lend), lends.cast(), std::ptr::null()) } == 0 {
            // SAFETY: nobody else has it. Dropped, the loan is over.
            drop(unsafe { Box::from_raw(lends) });
            self.busy.cancel();
        }
    }

    fn close(&self) {
        self.busy.close();
    }
}

/// `SECURITY_DESCRIPTOR_REVISION` and `ACL_REVISION`.
const DESCRIPTOR_REVISION: u32 = 1;
const LIST_REVISION: u32 = 2;

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Who `keeper` is, written in `room`, where the result points.
fn keeper_sid(keeper: Keeper, room: &mut Told) -> Option<PSID> {
    let mut size = size_of::<Told>() as u32;
    match keeper {
        Keeper::Service => {
            // SAFETY: room of the size given.
            let made = unsafe {
                CreateWellKnownSid(
                    WinLocalSystemSid,
                    std::ptr::null_mut(),
                    room.as_mut_ptr().cast(),
                    &mut size,
                )
            };
            (made != 0).then(|| room.as_mut_ptr().cast())
        }
        Keeper::User => {
            let mut token: HANDLE = std::ptr::null_mut();
            // SAFETY: this process's own token, closed below.
            if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
                return None;
            }
            let mut length = 0;
            // SAFETY: room of the size given, aligned for a TOKEN_USER, whose SID lies in the
            // same room.
            let told = unsafe {
                GetTokenInformation(
                    token,
                    TokenUser,
                    room.as_mut_ptr().cast(),
                    size,
                    &mut length,
                )
            };
            // SAFETY: opened above.
            unsafe { CloseHandle(token) };
            // SAFETY: what was just written.
            (told != 0).then(|| unsafe { (*room.as_ptr().cast::<TOKEN_USER>()).User.Sid })
        }
    }
}

/// Makes this process's pipe at `place`, the one instance there may be, which only `keeper`
/// may open, and only to read.
fn listens_pipe(place: &[u16], keeper: Keeper) -> io::Result<HANDLE> {
    let mut room: Told = [0; 64];
    let who = keeper_sid(keeper, &mut room).ok_or_else(io::Error::last_os_error)?;
    let mut list = [0u64; 32];
    // SAFETY: zeros are what is made below.
    let mut descriptor: SECURITY_DESCRIPTOR = unsafe { std::mem::zeroed() };
    let descriptor_at = std::ptr::from_mut(&mut descriptor).cast();
    // SAFETY: the list's room is of the size given and aligned, and the SID was just read. The
    // descriptor and the list outlive the pipe's making, which copies them.
    let made = unsafe {
        InitializeAcl(
            list.as_mut_ptr().cast(),
            size_of_val(&list) as u32,
            LIST_REVISION,
        ) != 0
            && AddAccessAllowedAce(
                list.as_mut_ptr().cast(),
                LIST_REVISION,
                FILE_GENERIC_READ,
                who,
            ) != 0
            && InitializeSecurityDescriptor(descriptor_at, DESCRIPTOR_REVISION) != 0
            && SetSecurityDescriptorDacl(descriptor_at, 1, list.as_ptr().cast(), 0) != 0
    };
    if !made {
        return Err(io::Error::last_os_error());
    }
    let attributes = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: descriptor_at,
        bInheritHandle: 0,
    };
    // SAFETY: the name ends with a zero, and the attributes are whole. It fails when somebody
    // has a pipe of that name already, and there is never a second instance.
    let pipe = unsafe {
        CreateNamedPipeW(
            place.as_ptr(),
            PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED | FILE_FLAG_FIRST_PIPE_INSTANCE,
            PIPE_TYPE_BYTE | PIPE_REJECT_REMOTE_CLIENTS,
            1,
            0,
            0,
            0,
            &attributes,
        )
    };
    if pipe == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    Ok(pipe)
}

/// Hears one program of the host say that it listens again, as long as it lives.
pub(super) struct Returns(Arc<Heard>);

struct Heard {
    pipe: Busy,
    presence: Arc<Presence>,
}

impl Drop for Returns {
    fn drop(&mut self) {
        // The connect under way ends as given up, and nothing waits again.
        self.0.pipe.abandon();
    }
}

impl Heard {
    /// Somebody opened the pipe: the program listens. The pipe is let go of, for the next time.
    fn came(&self) {
        // SAFETY: the open pipe, which nothing else uses now.
        self.pipe.with(|pipe| unsafe { DisconnectNamedPipe(pipe) });
        self.presence.listens();
    }
}

/// Waits for `program` to say that it listens again, which `presence` hears. `None`, after
/// saying why, when the host cannot.
pub(super) fn returns(program: &Program, presence: &Arc<Presence>) -> Option<Returns> {
    let name = super::listens_name(&program.place)?;
    let place = wide(&format!(r"\\.\pipe\LOCAL\{name}"));
    let made = listens_pipe(&place, program.keeper)
        // SAFETY: the pipe was just made for such use, and nobody else has it.
        .and_then(|pipe| unsafe { Busy::new(pipe, close_pipe) });
    let pipe = match made {
        Ok(pipe) => pipe,
        Err(why) => {
            eprintln!(
                "the guest is not told when {} listens again, only when it connects: {why}",
                program.name
            );
            return None;
        }
    };
    let heard = Arc::new(Heard {
        pipe,
        presence: presence.clone(),
    });
    wait(&heard);
    Some(Returns(heard))
}

/// Has the pool of threads say when somebody opens the pipe next.
fn wait(heard: &Arc<Heard>) {
    loop {
        // SAFETY: the open pipe, and what is under way, which stays until it has ended.
        let started = heard.pipe.start(heard, someone_came, |pipe, under| unsafe {
            ConnectNamedPipe(pipe, under)
        });
        match started.map_err(|why| why.raw_os_error().map(|code| code as u32)) {
            Ok(()) => return,
            // Somebody opened it before it was waited for, and may have closed it again.
            Err(Some(ERROR_PIPE_CONNECTED | ERROR_NO_DATA)) => heard.came(),
            // It was closed: nothing is heard any more.
            Err(_) => return,
        }
    }
}

fn someone_came(heard: &Arc<Heard>, result: u32, _: usize) {
    // Closed meanwhile: the program is not waited for any more.
    if heard.pipe.closed() {
        return;
    }
    match result {
        0 | ERROR_PIPE_CONNECTED | ERROR_NO_DATA => {
            heard.came();
            wait(heard);
        }
        _ => {
            eprintln!("the guest is not told any more when a program listens again: error {result}")
        }
    }
}

/// Where the kernel's process runs, for a program of the host that tells it it listens again.
#[derive(Debug, Clone, Copy)]
pub struct Inside<'a> {
    /// The host's session it runs in.
    pub session: u32,
    /// The SID of the host's container it runs in.
    pub container: &'a str,
}

/// Tells the kernel's process that the program that serves the guest at `place` listens (again):
/// opens its pipe for that once and closes it, as the program's keeper. With `inside` the kernel
/// runs in that container, whose pipes others reach by the session and the container's SID;
/// without, it runs as this process does. An error when no kernel's process has such a pipe,
/// which is so when none runs: its guest then connects when it starts.
pub fn listening_again(place: &str, inside: Option<Inside<'_>>) -> io::Result<()> {
    let name = super::listens_name(place).ok_or(io::ErrorKind::InvalidInput)?;
    let path = wide(&match inside {
        Some(Inside { session, container }) => {
            format!(r"\\.\pipe\Sessions\{session}\AppContainerNamedObjects\{container}\{name}")
        }
        None => format!(r"\\.\pipe\LOCAL\{name}"),
    });
    loop {
        // SAFETY: the name ends with a zero. The kernel's process may learn who this is, and
        // may not act as it.
        let pipe = unsafe {
            CreateFileW(
                path.as_ptr(),
                FILE_GENERIC_READ,
                0,
                std::ptr::null(),
                OPEN_EXISTING,
                SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION,
                std::ptr::null_mut(),
            )
        };
        if pipe != INVALID_HANDLE_VALUE {
            // SAFETY: opened above, and nobody else has it. Closing it is the whole word.
            unsafe { CloseHandle(pipe) };
            return Ok(());
        }
        let error = io::Error::last_os_error();
        // The kernel's process hears another program of the same place this very moment: the
        // host says when the pipe is free again.
        // SAFETY: as above.
        if error.raw_os_error() != Some(ERROR_PIPE_BUSY as i32)
            || unsafe { WaitNamedPipeW(path.as_ptr(), BUSY_MS) } == 0
        {
            return Err(error);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::{channel, RecvTimeoutError};
    use std::time::Duration;

    static CLOSED: AtomicBool = AtomicBool::new(false);

    unsafe fn noted(pipe: HANDLE) {
        CLOSED.store(true, Ordering::Release);
        // SAFETY: the caller's contract.
        unsafe { close_pipe(pipe) };
    }

    /// The kernel sets something on a connection while the host says on another thread that the
    /// connection failed, which closes it: the host ends the process for the use of a handle
    /// that is closed.
    #[test]
    fn fr28_what_carries_a_connection_is_not_closed_while_it_is_used() {
        let place = wide(&format!(
            r"\\.\pipe\LOCAL\dsx-links-test-{}",
            std::process::id()
        ));
        let pipe = listens_pipe(&place, Keeper::User).unwrap();
        // SAFETY: just made for such use, and nobody else has it.
        let busy = Arc::new(unsafe { Busy::new(pipe, noted) }.unwrap());
        let (tell, told) = channel();
        let closes = busy
            .with(|_| {
                let other = busy.clone();
                let closes = std::thread::spawn(move || {
                    other.abandon();
                    tell.send(()).unwrap();
                });
                // It has nothing to wait for but this use of the handle.
                let waited = told.recv_timeout(Duration::from_millis(200));
                assert_eq!(waited, Err(RecvTimeoutError::Timeout));
                assert!(!CLOSED.load(Ordering::Acquire));
                closes
            })
            .unwrap();
        closes.join().unwrap();
        assert!(CLOSED.load(Ordering::Acquire));
        assert!(busy.closed());
        assert!(busy.with(|_| ()).is_none());
    }
}
