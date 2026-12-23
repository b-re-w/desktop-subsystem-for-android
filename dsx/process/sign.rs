//! The user's sign-in for a proxy that asks for it, for the guest's programs.
//!
//! A proxy may ask who the user is by the user's own sign-in (Negotiate or NTLM), which the
//! host's programs give it without asking the user. The guest process that makes the connection
//! runs in a container, which the host does not let near the user's sign-in. So a process with
//! the user's rights ([`Signing`], started beside the container) makes the tokens, and a guest
//! process asks it for them over a pipe that only it and the programs of that one container may
//! open ([`signer`]). Nothing else crosses: the token for one connection to one proxy, which says
//! nothing that the proxy may not hear.

use crate::contain::Container;
use std::ffi::c_void;
use std::fs::File;
use std::io::{Error, ErrorKind, Read, Result, Write};
use std::os::windows::io::{FromRawHandle, OwnedHandle};
use std::ptr::{null, null_mut};
use std::sync::Arc;
use std::thread::JoinHandle;
use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, LocalFree, ERROR_BROKEN_PIPE, ERROR_IO_PENDING,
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
    ConnectNamedPipe, CreateNamedPipeW, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE,
    PIPE_UNLIMITED_INSTANCES,
};
use windows_sys::Win32::System::Threading::{
    CreateEventW, GetCurrentProcess, GetCurrentThread, OpenProcessToken, OpenThreadToken, SetEvent,
    WaitForMultipleObjects, INFINITE,
};
use windows_sys::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};

/// What a pipe holds at a time each way: a token is a few kilobytes.
const KEPT: u32 = 16 << 10;

/// What the host's calls for a token need, with what they load the first time.
const STACK: usize = 256 << 10;

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

/// The pipe of the programs of the container with the identifier `container`.
fn pipe_name(container: &str) -> Vec<u16> {
    wide(&format!(r"\\.\pipe\dsx-sign-{container}"))
}

/// Makes the user's tokens for the programs of a container, for as long as it is kept.
pub struct Signing {
    stop: OwnedHandle,
    thread: Option<JoinHandle<()>>,
}

impl Signing {
    /// Begins for the programs of `container`, as whom they run as. Two kernels of one user may
    /// run in one container: each serves the same pipe, and any of them answers for both, as the
    /// tokens are the same user's.
    pub fn start(container: &Container) -> Result<Self> {
        let user = container.user()?;
        let sid = container.sid()?;
        let name = pipe_name(&sid);
        // The user and the container's programs alone; those run at low integrity, so the pipe
        // is open to that from below.
        let rules = wide(&format!(
            "D:P(A;;GA;;;{user})(A;;GRGW;;;{sid})S:(ML;;NW;;;LW)"
        ));
        let mut described: *mut c_void = null_mut();
        // SAFETY: the text ends with a zero; what is made is freed when `Described` is dropped.
        if unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                rules.as_ptr(),
                SDDL_REVISION_1,
                &mut described,
                null_mut(),
            )
        } == 0
        {
            return Err(Error::last_os_error());
        }
        let described = Described(described);
        // SAFETY: an event of this process alone, owned by what is made.
        let stop = unsafe { CreateEventW(null(), 1, 0, null()) };
        if stop.is_null() {
            return Err(Error::last_os_error());
        }
        // SAFETY: just made, and owned here.
        let stop = unsafe { OwnedHandle::from_raw_handle(stop) };
        let acting = container.acting()?;
        let act = move |work: &mut dyn FnMut()| match &acting {
            Some(user) => user.act(work),
            None => {
                work();
                Ok(())
            }
        };
        // The first one is made here, so that a pipe of that name that is somebody else's is
        // known at once.
        let mut first = Err(Error::from(ErrorKind::Other));
        act(&mut || first = instance(&name, &described))?;
        let first = first?;
        let waiting = Waiting {
            stop: raw(&stop),
            name,
            described,
            act: Box::new(act),
        };
        let thread = std::thread::Builder::new()
            .name("sign".into())
            .spawn(move || waiting.run(first))?;
        Ok(Self {
            stop,
            thread: Some(thread),
        })
    }
}

impl Drop for Signing {
    fn drop(&mut self) {
        // SAFETY: the event is this value's own.
        unsafe { SetEvent(raw(&self.stop)) };
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn raw(handle: &OwnedHandle) -> HANDLE {
    std::os::windows::io::AsRawHandle::as_raw_handle(handle)
}

/// A security descriptor the host made from text.
struct Described(*mut c_void);

// SAFETY: it is only read, by calls that may run on any thread.
unsafe impl Send for Described {}

impl Drop for Described {
    fn drop(&mut self) {
        // SAFETY: made by the host for this value, and freed once.
        unsafe { LocalFree(self.0) };
    }
}

/// A new end of the pipe for the next program that opens it. A pipe of that name that somebody
/// else made is refused: who made it first says who else may listen and who may open it.
fn instance(name: &[u16], described: &Described) -> Result<Pipe> {
    let attributes = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: described.0,
        bInheritHandle: 0,
    };
    // SAFETY: the name ends with a zero, and the description outlives the call.
    let pipe = unsafe {
        CreateNamedPipeW(
            name.as_ptr(),
            PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED,
            PIPE_TYPE_BYTE | PIPE_REJECT_REMOTE_CLIENTS,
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
    name: Vec<u16>,
    described: Described,
    act: Box<Act>,
}

// SAFETY: the event outlives the thread, which the one who owns it joins before closing it.
unsafe impl Send for Waiting {}

impl Waiting {
    /// Waits for each program that opens the pipe, and answers each on a thread of its own,
    /// until it is told to stop.
    fn run(self, mut next: Pipe) {
        let Self {
            stop,
            name,
            described,
            act,
        } = self;
        let act: Arc<Act> = Arc::from(act);
        loop {
            let connected = match next.connect(stop) {
                Connected::No => return,
                it => it,
            };
            let mut made = Err(Error::from(ErrorKind::Other));
            if act(&mut || made = instance(&name, &described)).is_err() {
                return;
            }
            let Ok(made) = made else {
                return;
            };
            let mut pipe = std::mem::replace(&mut next, made);
            // A program that went away at once has nothing to answer.
            if connected != Connected::Yes {
                continue;
            }
            let act = act.clone();
            let _ = std::thread::Builder::new()
                .name("sign".into())
                .stack_size(STACK)
                .spawn(move || {
                    let _ = act(&mut || {
                        let _ = dsx_proxy::sign::serve(&mut pipe, &dsx_proxy::sign::User);
                    });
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
struct Pipe {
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

    fn overlapped(&self) -> OVERLAPPED {
        OVERLAPPED {
            hEvent: raw(&self.done),
            ..Default::default()
        }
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

/// The signer for this process's programs: the user's own when this process has the user's
/// rights, and the one beside its container otherwise.
pub fn signer() -> Box<dyn dsx_proxy::sign::Signer> {
    match container() {
        Some(container) => Box::new(dsx_proxy::sign::Remote(move || open(&container))),
        None => Box::new(dsx_proxy::sign::User),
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
fn container() -> Option<String> {
    let token = token()?;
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
        let sid = (*told.as_ptr().cast::<TOKEN_APPCONTAINER_INFORMATION>()).TokenAppContainer;
        if sid.is_null() {
            return None;
        }
        let mut text = null_mut();
        if ConvertSidToStringSidW(sid, &mut text) == 0 {
            return None;
        }
        let length = (0..).take_while(|&at| *text.add(at) != 0).count();
        let made = String::from_utf16_lossy(std::slice::from_raw_parts(text, length));
        LocalFree(text.cast());
        Some(made)
    }
}

/// Opens the pipe of the container `container`, when it is the user's: a pipe of that name that
/// somebody else made hears nothing.
fn open(container: &str) -> Result<File> {
    let name = pipe_name(container);
    // SAFETY: the name ends with a zero. Whoever answers is not let to act as this process.
    let pipe = unsafe {
        CreateFileW(
            name.as_ptr(),
            GENERIC_READ | GENERIC_WRITE,
            0,
            null(),
            OPEN_EXISTING,
            SECURITY_SQOS_PRESENT | SECURITY_ANONYMOUS,
            null_mut(),
        )
    };
    if pipe == INVALID_HANDLE_VALUE {
        return Err(Error::last_os_error());
    }
    // SAFETY: just opened, and owned by what is returned.
    let file = unsafe { File::from_raw_handle(pipe) };
    if !kept_by_user(pipe) {
        return Err(ErrorKind::PermissionDenied.into());
    }
    Ok(file)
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
