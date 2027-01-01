//! Programs with the user's rights beside a container, which its programs may ask for one thing.
//!
//! A container keeps its programs from what is the user's. Where they need one thing of it, a
//! process outside ([`Beside`]) does that thing for them, over a pipe that only the user and the
//! programs of that one container may open.

use crate::contain::host::guests::kernel_of;
use crate::contain::Container;
use std::ffi::c_void;
use std::fs::File;
use std::io::{Error, ErrorKind, Read, Result, Write};
use std::os::windows::io::{AsRawHandle, FromRawHandle, IntoRawHandle, OwnedHandle};
use std::ptr::{null, null_mut};
use std::sync::Arc;
use std::thread::JoinHandle;
use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, LocalFree, ERROR_BROKEN_PIPE, ERROR_IO_PENDING, ERROR_PIPE_BUSY,
    ERROR_PIPE_CONNECTED, GENERIC_READ, GENERIC_WRITE, HANDLE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0,
};
use windows_sys::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows_sys::Win32::Security::{
    EqualSid, GetKernelObjectSecurity, GetSecurityDescriptorOwner, GetTokenInformation,
    TokenAppContainerSid, TokenOwner, TokenUser, OWNER_SECURITY_INFORMATION, PSID,
    SECURITY_ATTRIBUTES, TOKEN_APPCONTAINER_INFORMATION, TOKEN_OWNER, TOKEN_QUERY, TOKEN_USER,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, ReadFile, WriteFile, FILE_FLAG_OVERLAPPED, OPEN_EXISTING, PIPE_ACCESS_DUPLEX,
    SECURITY_ANONYMOUS, SECURITY_SQOS_PRESENT,
};
use windows_sys::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, GetNamedPipeClientProcessId, SetNamedPipeHandleState,
    WaitNamedPipeW, PIPE_READMODE_MESSAGE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE,
    PIPE_TYPE_MESSAGE, PIPE_UNLIMITED_INSTANCES,
};
use windows_sys::Win32::System::Threading::{
    CreateEventW, GetCurrentProcess, GetCurrentThread, OpenProcessToken, OpenThreadToken, SetEvent,
    WaitForMultipleObjects, INFINITE,
};
use windows_sys::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};

/// What a pipe holds at a time each way.
const KEPT: u32 = 16 << 10;
/// How long a program waits, in milliseconds, for the next end of a pipe whose last one was taken.
const BUSY_MS: u32 = 5000;

/// Answers one program that opened the pipe, until it closes it.
pub(crate) type Serve = Arc<dyn Fn(&mut Pipe) + Send + Sync>;

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

/// The pipe of `service` for the programs of the container with the identifier `container`.
fn pipe_name(service: &str, container: &str) -> Vec<u16> {
    wide(&format!(r"\\.\pipe\dsx-{service}-{container}"))
}

/// How what is written to a pipe comes out of it.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Bytes,
    /// Each write is a message, and is read whole.
    Messages,
}

/// What stands in a pipe's name for the container of a program that is in none.
pub(crate) const ALONE: &str = "alone";

/// Which programs of a container may open a pipe.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Whose {
    /// The kernel's process alone.
    Kernels,
    /// The guest processes, and the kernel's too.
    Guests,
}

/// Where the programs of one container find a service, and who may open it there.
pub(crate) struct Place {
    name: Vec<u16>,
    described: Described,
    kind: Kind,
    act: Box<Act>,
}

impl Place {
    /// The pipe of `service` for the programs of `container` that `whose` says, made with the
    /// rights of whom they run as.
    pub(crate) fn of(
        container: &Container,
        service: &str,
        whose: Whose,
        kind: Kind,
    ) -> Result<Self> {
        let user = container.user()?;
        let sid = container.sid()?;
        let inside = match whose {
            Whose::Kernels => &kernel_of(&sid)?,
            Whose::Guests => &sid,
        };
        // The user and those programs alone; they run at low integrity, so the pipe
        // is open to that from below.
        let described = Described::of(&format!(
            "D:P(A;;GA;;;{user})(A;;GRGW;;;{inside})S:(ML;;NW;;;LW)"
        ))?;
        Self::made(container, pipe_name(service, &sid), described, kind)
    }

    /// The pipe of `service` about the programs of `container`, for programs outside of it: the user's, the
    /// administrators' and the system's.
    pub(crate) fn outside(container: &Container, service: &str) -> Result<Self> {
        let user = container.user()?;
        let described = Described::of(&format!("D:P(A;;GA;;;{user})(A;;GRGW;;;BA)(A;;GRGW;;;SY)"))?;
        let name = pipe_name(service, &container.sid()?);
        Self::made(container, name, described, Kind::Bytes)
    }

    /// As [`Place::outside`], about a program of the calling process's in no container ([`ALONE`]).
    pub(crate) fn alone(service: &str) -> Result<Self> {
        // SAFETY: the handle stands for this process.
        let user = Who::of(unsafe { GetCurrentProcess() })?.user;
        Ok(Self {
            name: pipe_name(service, ALONE),
            described: Described::of(&format!("D:P(A;;GA;;;{user})(A;;GRGW;;;BA)(A;;GRGW;;;SY)"))?,
            kind: Kind::Bytes,
            act: Box::new(|work: &mut dyn FnMut()| {
                work();
                Ok(())
            }),
        })
    }

    fn made(
        container: &Container,
        name: Vec<u16>,
        described: Described,
        kind: Kind,
    ) -> Result<Self> {
        let acting = container.acting()?;
        Ok(Self {
            name,
            described,
            kind,
            act: Box::new(move |work: &mut dyn FnMut()| match &acting {
                Some(user) => user.act(work),
                None => {
                    work();
                    Ok(())
                }
            }),
        })
    }

    /// A new end of the pipe, for the next program that opens it.
    pub(crate) fn make(&self) -> Result<Pipe> {
        let mut made = Err(Error::from(ErrorKind::Other));
        (self.act)(&mut || made = instance(&self.name, &self.described, self.kind))?;
        made
    }
}

/// Answers the programs of a container, for as long as it is kept.
pub(crate) struct Beside {
    stop: OwnedHandle,
    thread: Option<JoinHandle<()>>,
}

impl Beside {
    /// Begins `service` for the programs of `container` that `whose` says, with the rights of whom
    /// they run as.
    /// Each program that opens the pipe is answered on a thread of its own with `stack` bytes
    /// of stack. Two processes of one user may begin the same service for one container: each
    /// serves the same pipe, and any of them answers for both.
    pub(crate) fn start(
        container: &Container,
        service: &'static str,
        whose: Whose,
        stack: usize,
        serve: Serve,
    ) -> Result<Self> {
        Self::serve(
            Place::of(container, service, whose, Kind::Bytes)?,
            service,
            stack,
            serve,
        )
    }

    /// Answers the programs that open the pipe at `place` as [`Beside::start`] does, on threads called
    /// `service`.
    pub(crate) fn serve(
        place: Place,
        service: &'static str,
        stack: usize,
        serve: Serve,
    ) -> Result<Self> {
        // SAFETY: an event of this process alone, owned by what is made.
        let stop = unsafe { CreateEventW(null(), 1, 0, null()) };
        if stop.is_null() {
            return Err(Error::last_os_error());
        }
        // SAFETY: just made, and owned here.
        let stop = unsafe { OwnedHandle::from_raw_handle(stop) };
        // The first one is made here, so that a pipe of that name that is somebody else's is
        // known at once.
        let first = place.make()?;
        let waiting = Waiting {
            stop: raw(&stop),
            place: Arc::new(place),
            service,
            stack,
            serve,
        };
        let thread = std::thread::Builder::new()
            .name(service.into())
            .spawn(move || waiting.run(first))?;
        Ok(Self {
            stop,
            thread: Some(thread),
        })
    }
}

impl Drop for Beside {
    fn drop(&mut self) {
        // SAFETY: the event is this value's own.
        unsafe { SetEvent(raw(&self.stop)) };
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn raw(handle: &OwnedHandle) -> HANDLE {
    handle.as_raw_handle()
}

/// A security descriptor the host made from text.
struct Described(*mut c_void);

// SAFETY: it is only read, by calls that may run on any thread.
unsafe impl Send for Described {}
// SAFETY: as above.
unsafe impl Sync for Described {}

impl Described {
    fn of(rules: &str) -> Result<Self> {
        let rules = wide(rules);
        let mut described: *mut c_void = null_mut();
        // SAFETY: the text ends with a zero; what is made is freed when this is dropped.
        match unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                rules.as_ptr(),
                SDDL_REVISION_1,
                &mut described,
                null_mut(),
            )
        } {
            0 => Err(Error::last_os_error()),
            _ => Ok(Self(described)),
        }
    }
}

impl Drop for Described {
    fn drop(&mut self) {
        // SAFETY: made by the host for this value, and freed once.
        unsafe { LocalFree(self.0) };
    }
}

/// A new end of the pipe for the next program that opens it. A pipe of that name that somebody
/// else made is refused: who made it first says who else may listen and who may open it.
fn instance(name: &[u16], described: &Described, kind: Kind) -> Result<Pipe> {
    let attributes = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: described.0,
        bInheritHandle: 0,
    };
    let kind = match kind {
        Kind::Bytes => PIPE_TYPE_BYTE,
        Kind::Messages => PIPE_TYPE_MESSAGE | PIPE_READMODE_MESSAGE,
    };
    // SAFETY: the name ends with a zero, and the description outlives the call.
    let pipe = unsafe {
        CreateNamedPipeW(
            name.as_ptr(),
            PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED,
            kind | PIPE_REJECT_REMOTE_CLIENTS,
            PIPE_UNLIMITED_INSTANCES,
            KEPT,
            KEPT,
            0,
            &attributes,
        )
    };
    if pipe == INVALID_HANDLE_VALUE {
        return Err(Error::last_os_error());
    }
    let pipe = Pipe::new(pipe)?;
    if !kept_by_user(raw(&pipe.handle)) {
        return Err(ErrorKind::PermissionDenied.into());
    }
    Ok(pipe)
}

/// Does work with the rights of whom the container's programs run as.
type Act = dyn Fn(&mut dyn FnMut()) -> Result<()> + Send + Sync;

struct Waiting {
    stop: HANDLE,
    place: Arc<Place>,
    service: &'static str,
    stack: usize,
    serve: Serve,
}

// SAFETY: the event outlives the thread, which the one who owns it joins before closing it.
unsafe impl Send for Waiting {}

impl Waiting {
    /// Waits for each program that opens the pipe, and answers each on a thread of its own,
    /// until it is told to stop.
    fn run(self, mut next: Pipe) {
        let Self {
            stop,
            place,
            service,
            stack,
            serve,
        } = self;
        loop {
            let connected = match next.connect(stop) {
                Connected::No => return,
                it => it,
            };
            let Ok(made) = place.make() else {
                return;
            };
            let mut pipe = std::mem::replace(&mut next, made);
            // A program that went away at once has nothing to answer.
            if connected != Connected::Yes {
                continue;
            }
            let (place, serve) = (place.clone(), serve.clone());
            let _ = std::thread::Builder::new()
                .name(service.into())
                .stack_size(stack)
                .spawn(move || {
                    let _ = (place.act)(&mut || serve(&mut pipe));
                });
        }
    }
}

/// Whether a program opened a pipe.
#[derive(PartialEq, Eq)]
enum Connected {
    Yes,
    /// One did, and has gone already.
    Gone,
    /// Nobody will: it was told to stop.
    No,
}

/// An end of a pipe whose calls may be waited for together with something else.
pub(crate) struct Pipe {
    handle: OwnedHandle,
    done: OwnedHandle,
}

impl Pipe {
    fn new(pipe: HANDLE) -> Result<Self> {
        // SAFETY: just made, and owned here.
        let handle = unsafe { OwnedHandle::from_raw_handle(pipe) };
        // SAFETY: an event of this process alone, owned here.
        let done = unsafe { CreateEventW(null(), 1, 0, null()) };
        if done.is_null() {
            return Err(Error::last_os_error());
        }
        // SAFETY: just made.
        let done = unsafe { OwnedHandle::from_raw_handle(done) };
        Ok(Self { handle, done })
    }

    /// Opens the pipe of `service` as [`open`] does.
    pub(crate) fn open(service: &str, container: &str) -> Result<Self> {
        Self::new(opened(service, container, FILE_FLAG_OVERLAPPED)?.into_raw_handle())
    }

    pub(crate) fn handle(&self) -> HANDLE {
        raw(&self.handle)
    }

    /// The pipe alone, for other use.
    pub(crate) fn into_handle(self) -> OwnedHandle {
        self.handle
    }

    /// The same end once more, for other use beside this one.
    pub(crate) fn again(&self) -> Result<OwnedHandle> {
        self.handle.try_clone()
    }

    /// The number of the process that opened it.
    pub(crate) fn client(&self) -> Result<u32> {
        let mut client = 0;
        // SAFETY: an open pipe, and a word of this function's.
        match unsafe { GetNamedPipeClientProcessId(raw(&self.handle), &mut client) } {
            0 => Err(Error::last_os_error()),
            _ => Ok(client),
        }
    }

    fn overlapped(&self) -> OVERLAPPED {
        OVERLAPPED {
            hEvent: raw(&self.done),
            ..Default::default()
        }
    }

    /// The pipe itself, for the caller to use and to close.
    pub(crate) fn into_raw(self) -> usize {
        self.handle.into_raw_handle() as usize
    }

    /// Waits for a program to open it, or for `stop`.
    fn connect(&mut self, stop: HANDLE) -> Connected {
        let mut overlapped = self.overlapped();
        // SAFETY: the pipe and the event are this value's, and the call is waited for below.
        if unsafe { ConnectNamedPipe(raw(&self.handle), &mut overlapped) } != 0 {
            return Connected::Yes;
        }
        // SAFETY: plain call.
        match unsafe { GetLastError() } {
            ERROR_PIPE_CONNECTED => return Connected::Yes,
            ERROR_IO_PENDING => {}
            _ => return Connected::Gone,
        }
        let both = [raw(&self.done), stop];
        // SAFETY: two open events.
        let woke = unsafe { WaitForMultipleObjects(2, both.as_ptr(), 0, INFINITE) };
        if woke != WAIT_OBJECT_0 {
            // SAFETY: the call above is still under way on this pipe.
            unsafe { CancelIoEx(raw(&self.handle), &overlapped) };
        }
        let mut count = 0;
        // SAFETY: the call above, which is over once this returns.
        let made = unsafe { GetOverlappedResult(raw(&self.handle), &overlapped, &mut count, 1) };
        match (woke == WAIT_OBJECT_0, made != 0) {
            (false, _) => Connected::No,
            (true, true) => Connected::Yes,
            (true, false) => Connected::Gone,
        }
    }

    fn finish(&self, started: i32, overlapped: &OVERLAPPED) -> Result<usize> {
        // SAFETY: plain call.
        if started == 0 && unsafe { GetLastError() } != ERROR_IO_PENDING {
            return Err(Error::last_os_error());
        }
        let mut count = 0;
        // SAFETY: the call that `overlapped` belongs to, which is over once this returns.
        if unsafe { GetOverlappedResult(raw(&self.handle), overlapped, &mut count, 1) } == 0 {
            return Err(Error::last_os_error());
        }
        Ok(count as usize)
    }
}

impl Read for Pipe {
    fn read(&mut self, into: &mut [u8]) -> Result<usize> {
        let mut overlapped = self.overlapped();
        let room = into.len().min(KEPT as usize) as u32;
        // SAFETY: room of the size given, which outlives the call: it is waited for.
        let started = unsafe {
            ReadFile(
                raw(&self.handle),
                into.as_mut_ptr(),
                room,
                null_mut(),
                &mut overlapped,
            )
        };
        match self.finish(started, &overlapped) {
            // The other end is gone: that is the end of what it says.
            Err(error) if error.raw_os_error() == Some(ERROR_BROKEN_PIPE as i32) => Ok(0),
            other => other,
        }
    }
}

impl Write for Pipe {
    fn write(&mut self, bytes: &[u8]) -> Result<usize> {
        let mut overlapped = self.overlapped();
        let length = bytes.len().min(KEPT as usize) as u32;
        // SAFETY: bytes of the length given, which outlive the call: it is waited for.
        let started = unsafe {
            WriteFile(
                raw(&self.handle),
                bytes.as_ptr(),
                length,
                null_mut(),
                &mut overlapped,
            )
        };
        self.finish(started, &overlapped)
    }

    fn flush(&mut self) -> Result<()> {
        Ok(())
    }
}

/// An open token, closed when dropped.
struct Token(HANDLE);

impl Drop for Token {
    fn drop(&mut self) {
        // SAFETY: opened for this value, and closed once.
        unsafe { CloseHandle(self.0) };
    }
}

/// Whom this thread acts as, which is the process's own user unless it took another's rights.
fn token() -> Option<Token> {
    let mut token = null_mut();
    // SAFETY: this thread's own token, if it has one, closed when dropped.
    if unsafe { OpenThreadToken(GetCurrentThread(), TOKEN_QUERY, 1, &mut token) } != 0 {
        return Some(Token(token));
    }
    // SAFETY: this process's own token, closed when dropped.
    (unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } != 0)
        .then_some(Token(token))
}

/// Room for what a token says of itself, aligned for the structures it begins with.
type Told = [u64; 64];

/// The identifier of the container this process runs in, if it runs in one.
pub(crate) fn container() -> Option<String> {
    container_of(&token()?)
}

fn container_of(token: &Token) -> Option<String> {
    let mut told: Told = [0; 64];
    let mut length = 0;
    // SAFETY: room of the size given, aligned for what is asked, whose identifier lies in it.
    unsafe {
        if GetTokenInformation(
            token.0,
            TokenAppContainerSid,
            told.as_mut_ptr().cast(),
            size_of::<Told>() as u32,
            &mut length,
        ) == 0
        {
            return None;
        }
        spelled((*told.as_ptr().cast::<TOKEN_APPCONTAINER_INFORMATION>()).TokenAppContainer)
    }
}

/// Opens the pipe of `service` for the programs of the container `container`, when it is the
/// user's: a pipe of that name that somebody else made hears nothing.
pub(crate) fn open(service: &str, container: &str) -> Result<File> {
    opened(service, container, 0).map(File::from)
}

/// As [`open`], for a service whose pipe carries messages, as a handle that reads and writes at
/// once and is the caller's to close.
pub(crate) fn open_messages(service: &str, container: &str) -> Result<usize> {
    let pipe = opened(service, container, FILE_FLAG_OVERLAPPED)?;
    let mode = PIPE_READMODE_MESSAGE;
    // SAFETY: an end just opened, and the mode lives through the call.
    if unsafe { SetNamedPipeHandleState(pipe.as_raw_handle(), &mode, null(), null()) } == 0 {
        return Err(Error::last_os_error());
    }
    Ok(pipe.into_raw_handle() as usize)
}

/// Opens the pipe of each service whose name begins with `services`, for the programs outside of the
/// container `container`. Only those that `user`, the system or the administrators made.
pub(crate) fn open_every(services: &str, container: &str, user: &str) -> Result<Vec<File>> {
    let (before, after) = (format!("dsx-{services}"), format!("-{container}"));
    let keepers = [user, "S-1-5-18", "S-1-5-32-544"];
    let mut pipes = Vec::new();
    for pipe in std::fs::read_dir(r"\\.\pipe\")? {
        let name = pipe?.file_name().to_string_lossy().into_owned();
        // Another container's may begin with the same, and has another end.
        let service = name
            .strip_prefix(&before)
            .and_then(|it| it.strip_suffix(&after));
        if service.is_none_or(|it| it.is_empty() || !it.bytes().all(|it| it.is_ascii_digit())) {
            continue;
        }
        // One that is gone meanwhile has nobody to ask.
        let kept = |pipe| owner(pipe).is_some_and(|it| keepers.contains(&it.as_str()));
        let name = wide(&format!(r"\\.\pipe\{name}"));
        pipes.extend(opened_at(&name, 0, kept).ok().map(File::from));
    }
    Ok(pipes)
}

/// Whom a process runs as.
pub(crate) struct Who {
    pub user: String,
    /// The identifier of the container it runs in, if it runs in one.
    pub container: Option<String>,
}

impl Who {
    /// Of an open process.
    pub(crate) fn of(process: HANDLE) -> Result<Self> {
        let mut token = null_mut();
        // SAFETY: the handle is the caller's, and the token is closed when dropped.
        if unsafe { OpenProcessToken(process, TOKEN_QUERY, &mut token) } == 0 {
            return Err(Error::last_os_error());
        }
        let token = Token(token);
        let mut told: Told = [0; 64];
        let mut length = 0;
        // SAFETY: room of the size given, aligned for what is asked, whose identifier lies in it.
        let user = unsafe {
            if GetTokenInformation(
                token.0,
                TokenUser,
                told.as_mut_ptr().cast(),
                size_of::<Told>() as u32,
                &mut length,
            ) == 0
            {
                return Err(Error::last_os_error());
            }
            spelled((*told.as_ptr().cast::<TOKEN_USER>()).User.Sid)
        };
        Ok(Self {
            user: user.ok_or_else(Error::last_os_error)?,
            container: container_of(&token),
        })
    }
}

/// The identifier at `sid` as text.
///
/// # Safety
///
/// It is one, or null.
unsafe fn spelled(sid: PSID) -> Option<String> {
    let mut text = null_mut();
    // SAFETY: the caller's word. The text ends with a zero and is freed once.
    unsafe {
        if sid.is_null() || ConvertSidToStringSidW(sid, &mut text) == 0 {
            return None;
        }
        let length = (0..).take_while(|&at| *text.add(at) != 0).count();
        let made = String::from_utf16_lossy(std::slice::from_raw_parts(text, length));
        LocalFree(text.cast());
        Some(made)
    }
}

/// Who made the pipe.
fn owner(pipe: HANDLE) -> Option<String> {
    let mut told: Told = [0; 64];
    let mut owner: PSID = null_mut();
    let (mut needed, mut by_default) = (0, 0);
    // SAFETY: an open pipe, and room of the size given; the owner lies in that room.
    unsafe {
        let known = GetKernelObjectSecurity(
            pipe,
            OWNER_SECURITY_INFORMATION,
            told.as_mut_ptr().cast(),
            size_of::<Told>() as u32,
            &mut needed,
        ) != 0
            && GetSecurityDescriptorOwner(told.as_mut_ptr().cast(), &mut owner, &mut by_default)
                != 0;
        known.then(|| spelled(owner)).flatten()
    }
}

fn opened(service: &str, container: &str, flags: u32) -> Result<OwnedHandle> {
    opened_at(&pipe_name(service, container), flags, kept_by_user)
}

/// Opens the pipe called `name` if `kept` says so of it.
fn opened_at(name: &[u16], flags: u32, kept: impl Fn(HANDLE) -> bool) -> Result<OwnedHandle> {
    let pipe = loop {
        // SAFETY: the name ends with a zero. Whoever answers is not let to act as this process.
        let pipe = unsafe {
            CreateFileW(
                name.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                0,
                null(),
                OPEN_EXISTING,
                flags | SECURITY_SQOS_PRESENT | SECURITY_ANONYMOUS,
                null_mut(),
            )
        };
        if pipe != INVALID_HANDLE_VALUE {
            break pipe;
        }
        let error = Error::last_os_error();
        // Another program opened the end there was, and the next one is being made. The host says when
        // it is there, which another may take first.
        // SAFETY: the name ends with a zero.
        if error.raw_os_error() != Some(ERROR_PIPE_BUSY as i32)
            || unsafe { WaitNamedPipeW(name.as_ptr(), BUSY_MS) } == 0
        {
            return Err(error);
        }
    };
    // SAFETY: just opened, and owned by what is returned.
    let owned = unsafe { OwnedHandle::from_raw_handle(pipe) };
    if !kept(pipe) {
        return Err(ErrorKind::PermissionDenied.into());
    }
    Ok(owned)
}

/// Whether the pipe's owner is whom this thread acts as, or whom the host makes the owner of
/// what that user makes. A program in a container cannot make such a pipe.
fn kept_by_user(pipe: HANDLE) -> bool {
    let mut told: Told = [0; 64];
    let mut owner: PSID = null_mut();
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
    let Some(token) = token().filter(|_| known) else {
        return false;
    };
    [TokenUser, TokenOwner].into_iter().any(|which| {
        let mut mine: Told = [0; 64];
        let mut length = 0;
        // SAFETY: room of the size given, aligned for what is asked, which starts with the SID's
        // address: that lies in the same room.
        unsafe {
            if GetTokenInformation(
                token.0,
                which,
                mine.as_mut_ptr().cast(),
                size_of::<Told>() as u32,
                &mut length,
            ) == 0
            {
                return false;
            }
            let who = if which == TokenUser {
                (*mine.as_ptr().cast::<TOKEN_USER>()).User.Sid
            } else {
                (*mine.as_ptr().cast::<TOKEN_OWNER>()).Owner
            };
            EqualSid(owner, who) != 0
        }
    })
}
