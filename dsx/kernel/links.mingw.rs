//! A connection over a named pipe of Windows.
//!
//! The host's own pool of threads says when something ended, so no thread waits for a
//! connection.

use super::{Carrier, Keeper, Link, Program};
use std::ffi::c_void;
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_IO_PENDING, ERROR_PIPE_BUSY, HANDLE, INVALID_HANDLE_VALUE,
};
use windows_sys::Win32::Security::{
    EqualSid, GetKernelObjectSecurity, GetSecurityDescriptorOwner, GetTokenInformation,
    IsWellKnownSid, TokenOwner, TokenUser, WinLocalSystemSid, OWNER_SECURITY_INFORMATION, PSID,
    TOKEN_OWNER, TOKEN_QUERY, TOKEN_USER,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, ReadFile, WriteFile, FILE_APPEND_DATA, FILE_FLAG_OVERLAPPED, FILE_GENERIC_READ,
    FILE_GENERIC_WRITE, OPEN_EXISTING, SECURITY_IDENTIFICATION, SECURITY_SQOS_PRESENT,
};
use windows_sys::Win32::System::Pipes::WaitNamedPipeW;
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
pub(super) fn carry(link: &Arc<Link>, program: &Program) {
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

/// What carries a connection over `pipe`, which it closes.
pub(super) fn over(pipe: usize) -> io::Result<Box<dyn Carrier>> {
    // SAFETY: the caller gives the pipe away, which was opened to be used so.
    let pipe = unsafe { Busy::new(pipe as HANDLE, close_pipe) }?;
    Ok(Box::new(Pipe(pipe)))
}

unsafe extern "system" fn open(_: PTP_CALLBACK_INSTANCE, asked: *mut c_void) {
    // SAFETY: what `carry` handed over, once.
    let asked = unsafe { Box::from_raw(asked.cast::<Asked>()) };
    match Pipe::open(&asked.place, asked.keeper) {
        Ok(pipe) => asked.link.answered(Box::new(pipe)),
        Err(_) => asked.link.refused(),
    }
}

/// Room for what the host says of a user, aligned for any of it.
type Told = [u64; 64];

/// Whether the pipe belongs to `keeper`, by the host's own word. A user's program cannot make
/// another user its pipe's owner.
fn kept_by(pipe: HANDLE, keeper: Keeper) -> bool {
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
    known
        && match keeper {
            // SAFETY: the owner was just read.
            Keeper::Service => unsafe { IsWellKnownSid(owner, WinLocalSystemSid) != 0 },
            Keeper::User => is_this_user(owner),
        }
}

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

    pub(crate) fn handle(&self) -> Option<HANDLE> {
        *self.handle.lock().unwrap_or_else(|held| held.into_inner())
    }

    /// Starts something with `begin`, which says as the host's calls do whether it did. `ended`
    /// is called once then.
    pub(crate) fn start<T: Send + Sync + 'static>(
        &self,
        whose: &Arc<T>,
        told: Ended<T>,
        begin: impl FnOnce(HANDLE, *mut OVERLAPPED) -> i32,
    ) -> io::Result<()> {
        let handle = self.handle().ok_or(io::ErrorKind::NotConnected)?;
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
        if begin(handle, under.cast()) != 0 {
            return Ok(());
        }
        let error = io::Error::last_os_error();
        if error.raw_os_error() == Some(ERROR_IO_PENDING as i32) {
            return Ok(());
        }
        // SAFETY: the host did not take it, so it is this function's again.
        unsafe {
            CancelThreadpoolIo(self.io);
            drop(Box::from_raw(under));
        }
        Err(error)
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
        if let Some(handle) = self.handle() {
            // SAFETY: the handle is open.
            unsafe { CancelIoEx(handle, std::ptr::null()) };
        }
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

unsafe fn close_pipe(pipe: HANDLE) {
    // SAFETY: the caller's contract.
    unsafe { CloseHandle(pipe) };
}

struct Pipe(Busy);

/// Opens the pipe at `place` for this process's own use, as a connection of the guest's is
/// opened: for overlapped reads and writes, and only when the pipe belongs to `keeper`.
pub fn open_own(place: &str, keeper: Keeper) -> io::Result<std::os::windows::io::OwnedHandle> {
    use std::os::windows::io::FromRawHandle;
    let place: Vec<u16> = place.encode_utf16().chain(std::iter::once(0)).collect();
    let handle = opened(&place, keeper)?;
    // SAFETY: opened above, and nobody else has it.
    Ok(unsafe { std::os::windows::io::OwnedHandle::from_raw_handle(handle) })
}

/// The pipe at `place`, opened when it belongs to `keeper`.
fn opened(place: &[u16], keeper: Keeper) -> io::Result<HANDLE> {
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
    if !kept_by(handle, keeper) {
        // SAFETY: opened above, and nobody else has it.
        unsafe { CloseHandle(handle) };
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(handle)
}

impl Pipe {
    fn open(place: &[u16], keeper: Keeper) -> io::Result<Self> {
        let handle = opened(place, keeper)?;
        // SAFETY: the handle was just opened for such use, and nobody else has it.
        unsafe { Busy::new(handle, close_pipe) }.map(Self)
    }
}

// A pipe that is gone tells it as an end: the host's program is done.
fn came(link: &Arc<Link>, result: u32, count: usize) {
    link.came(if result == 0 { count } else { 0 });
}

fn went(link: &Arc<Link>, result: u32, count: usize) {
    link.went(if result == 0 { count } else { 0 });
}

impl Carrier for Pipe {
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
