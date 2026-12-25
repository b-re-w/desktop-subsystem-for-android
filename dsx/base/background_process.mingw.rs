//! Starting a helper program on Windows: `CreateProcessW` with the start-up flag that keeps
//! the busy pointer away, and pipes for the output a caller reads.

use std::fs::File;
use std::io;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle, RawHandle};
use std::path::PathBuf;
use std::time::Duration;

use windows_sys::Win32::Foundation::{
    SetHandleInformation, GENERIC_WRITE, HANDLE, HANDLE_FLAG_INHERIT, INVALID_HANDLE_VALUE,
    WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows_sys::Win32::System::Pipes::CreatePipe;
use windows_sys::Win32::System::Threading::{
    CreateProcessW, DeleteProcThreadAttributeList, GetExitCodeProcess,
    InitializeProcThreadAttributeList, TerminateProcess, UpdateProcThreadAttribute,
    WaitForSingleObject, CREATE_NO_WINDOW, CREATE_UNICODE_ENVIRONMENT, DETACHED_PROCESS,
    EXTENDED_STARTUPINFO_PRESENT, INFINITE, PROCESS_INFORMATION, PROC_THREAD_ATTRIBUTE_HANDLE_LIST,
    STARTF_FORCEOFFFEEDBACK, STARTF_USESTDHANDLES, STARTUPINFOEXW, STARTUPINFOW,
};

use super::command_line;

/// The start-up information of a program started in the background: its size, and the
/// flag that keeps Windows from showing the busy pointer while it starts. A caller adds
/// what else it needs (a desktop, standard handles).
pub fn startup_info() -> STARTUPINFOW {
    STARTUPINFOW {
        cb: std::mem::size_of::<STARTUPINFOW>() as u32,
        dwFlags: STARTF_FORCEOFFFEEDBACK,
        ..Default::default()
    }
}

/// Where a helper's standard output and error go.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Output {
    /// Nowhere.
    Discard,
    /// To pipes the caller reads ([`BackgroundChild::stdout`], [`BackgroundChild::stderr`]).
    Capture,
}

/// A helper to start: the program, its arguments, variables it gets beside this process's
/// own, and where its output goes. It has no console window, and its standard input is at its end
/// from the start.
pub struct Background {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
    pub output: Output,
}

impl Background {
    pub fn new(program: impl Into<PathBuf>) -> Background {
        Background {
            program: program.into(),
            args: Vec::new(),
            env: Vec::new(),
            output: Output::Discard,
        }
    }
}

/// A started helper. Dropping it closes the handles and leaves the process running.
pub struct BackgroundChild {
    process: OwnedHandle,
    id: u32,
    /// The read end of its standard output, when it was captured.
    pub stdout: Option<File>,
    /// The read end of its standard error, when it was captured.
    pub stderr: Option<File>,
}

impl BackgroundChild {
    pub fn id(&self) -> u32 {
        self.id
    }

    /// The process handle, with all access, for as long as this lives.
    pub fn raw_handle(&self) -> RawHandle {
        self.process.as_raw_handle()
    }

    /// Waits at most `timeout` (forever with `None`) for the process to end, on its handle.
    /// Its exit code once it has ended; `None` while it still runs.
    pub fn wait_for(&self, timeout: Option<Duration>) -> io::Result<Option<u32>> {
        let millis = timeout.map_or(INFINITE, |t| {
            u32::try_from(t.as_millis()).unwrap_or(INFINITE - 1)
        });
        // SAFETY: a process handle of ours.
        match unsafe { WaitForSingleObject(self.handle(), millis) } {
            WAIT_OBJECT_0 => {
                let mut code = 0u32;
                // SAFETY: a process handle of ours and a local to write to.
                if unsafe { GetExitCodeProcess(self.handle(), &mut code) } == 0 {
                    return Err(io::Error::last_os_error());
                }
                Ok(Some(code))
            }
            WAIT_TIMEOUT => Ok(None),
            _ => Err(io::Error::last_os_error()),
        }
    }

    /// Its exit code if it has ended, without waiting.
    pub fn try_wait(&self) -> io::Result<Option<u32>> {
        self.wait_for(Some(Duration::ZERO))
    }

    /// Ends the process.
    pub fn kill(&self) -> io::Result<()> {
        // SAFETY: a process handle of ours, with all access.
        if unsafe { TerminateProcess(self.handle(), 1) } == 0 {
            // A process that has already ended refuses; that is no failure.
            if matches!(self.try_wait(), Ok(Some(_))) {
                return Ok(());
            }
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    fn handle(&self) -> HANDLE {
        self.process.as_raw_handle() as HANDLE
    }
}

/// A handle this process owns, closed when dropped.
fn owned(handle: HANDLE) -> OwnedHandle {
    // SAFETY: a handle just created by this process and owned by nothing else.
    unsafe { OwnedHandle::from_raw_handle(handle as RawHandle) }
}

fn inheritable() -> SECURITY_ATTRIBUTES {
    SECURITY_ATTRIBUTES {
        nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: std::ptr::null_mut(),
        bInheritHandle: 1,
    }
}

/// The `NUL` device, inheritable, for output that goes nowhere. A program in an app container may
/// not open it on every Windows: Windows Server's gives containers no right to it.
fn null_device() -> io::Result<OwnedHandle> {
    let name: Vec<u16> = "NUL".encode_utf16().chain([0]).collect();
    let attributes = inheritable();
    // SAFETY: a NUL-terminated name and attributes that outlive the call.
    let handle = unsafe {
        CreateFileW(
            name.as_ptr(),
            GENERIC_WRITE,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            &attributes,
            OPEN_EXISTING,
            0,
            std::ptr::null_mut(),
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    Ok(owned(handle))
}

/// A standard input that is at its end, inheritable: a pipe that nobody can write to.
fn ended_input() -> io::Result<OwnedHandle> {
    let attributes = inheritable();
    let (mut read, mut write): (HANDLE, HANDLE) = (std::ptr::null_mut(), std::ptr::null_mut());
    // SAFETY: two handles to fill and attributes that outlive the call.
    if unsafe { CreatePipe(&mut read, &mut write, &attributes, 0) } == 0 {
        return Err(io::Error::last_os_error());
    }
    drop(owned(write));
    Ok(owned(read))
}

/// A pipe whose write end the child inherits and whose read end stays here.
fn output_pipe() -> io::Result<(File, OwnedHandle)> {
    let attributes = inheritable();
    let (mut read, mut write): (HANDLE, HANDLE) = (std::ptr::null_mut(), std::ptr::null_mut());
    // SAFETY: two handles to fill and attributes that outlive the call.
    if unsafe { CreatePipe(&mut read, &mut write, &attributes, 0) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let (read, write) = (owned(read), owned(write));
    // SAFETY: the read end just made; only the write end goes to the child.
    if unsafe { SetHandleInformation(read.as_raw_handle() as HANDLE, HANDLE_FLAG_INHERIT, 0) } == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok((File::from(read), write))
}

/// This process's variables with `extra` set over them, in order, as the block `CreateProcessW`
/// takes: `NAME=value` strings, sorted by name without regard to case, each ended by a
/// NUL and the whole by another.
fn environment_block(extra: &[(String, String)]) -> Vec<u16> {
    let mut vars: Vec<(String, String)> = std::env::vars_os()
        .map(|(k, v)| {
            (
                k.to_string_lossy().into_owned(),
                v.to_string_lossy().into_owned(),
            )
        })
        .collect();
    // Set in order, so a later one of the same name wins, as with `Command::env`.
    for (name, value) in extra {
        vars.retain(|(k, _)| !k.eq_ignore_ascii_case(name));
        vars.push((name.clone(), value.clone()));
    }
    vars.sort_by_key(|(k, _)| k.to_uppercase());
    let mut block = Vec::new();
    for (k, v) in vars {
        block.extend(format!("{k}={v}").encode_utf16());
        block.push(0);
    }
    if block.is_empty() {
        block.push(0);
    }
    block.push(0);
    block
}

/// An attribute list that lets the child inherit exactly `handles` and no other handle
/// of this process, deleted when dropped.
struct InheritOnly {
    /// The list's memory, in `usize`s so it is aligned for the pointers it holds.
    memory: Vec<usize>,
    /// The handles the list points at, which must stay where they are while it lives.
    handles: Box<[HANDLE]>,
}

impl InheritOnly {
    fn new(handles: Vec<HANDLE>) -> io::Result<InheritOnly> {
        let mut size = 0usize;
        // SAFETY: asks only for the size; it fails with the size filled in.
        unsafe { InitializeProcThreadAttributeList(std::ptr::null_mut(), 1, 0, &mut size) };
        let words = size.div_ceil(std::mem::size_of::<usize>());
        let mut memory = vec![0usize; words.max(1)];
        // SAFETY: memory of the size asked for.
        if unsafe { InitializeProcThreadAttributeList(memory.as_mut_ptr().cast(), 1, 0, &mut size) }
            == 0
        {
            return Err(io::Error::last_os_error());
        }
        let handles = handles.into_boxed_slice();
        let mut list = InheritOnly { memory, handles };
        // SAFETY: an initialized list, and handles that live as long as it does.
        let updated = unsafe {
            UpdateProcThreadAttribute(
                list.memory.as_mut_ptr().cast(),
                0,
                PROC_THREAD_ATTRIBUTE_HANDLE_LIST as usize,
                list.handles.as_ptr().cast(),
                std::mem::size_of_val(&*list.handles),
                std::ptr::null_mut(),
                std::ptr::null(),
            )
        };
        if updated == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(list)
    }

    fn as_ptr(&mut self) -> *mut std::ffi::c_void {
        self.memory.as_mut_ptr().cast()
    }
}

impl Drop for InheritOnly {
    fn drop(&mut self) {
        // SAFETY: a list initialized in `new`, deleted once.
        unsafe { DeleteProcThreadAttributeList(self.memory.as_mut_ptr().cast()) };
    }
}

/// Starts `background` with no console window, no busy pointer and nothing to read. The child inherits only its standard handles: an output pipe of another helper started at
/// the same time never leaks into it, so each pipe ends when its own child does.
pub fn spawn(background: &Background) -> io::Result<BackgroundChild> {
    let input = ended_input()?;
    let (stdout, stderr, out_write, err_write) = match background.output {
        Output::Discard => (None, None, null_device()?, None),
        Output::Capture => {
            let (out_read, out_write) = output_pipe()?;
            let (err_read, err_write) = output_pipe()?;
            (Some(out_read), Some(err_read), out_write, Some(err_write))
        }
    };
    let raw = |h: &OwnedHandle| h.as_raw_handle() as HANDLE;
    let out = raw(&out_write);
    let mut handles = vec![raw(&input), out];
    handles.extend(err_write.as_ref().map(raw));
    let err = err_write.as_ref().map_or(out, raw);
    let mut inherit = InheritOnly::new(handles)?;

    let mut startup = STARTUPINFOEXW {
        StartupInfo: startup_info(),
        lpAttributeList: inherit.as_ptr(),
    };
    startup.StartupInfo.cb = std::mem::size_of::<STARTUPINFOEXW>() as u32;
    startup.StartupInfo.dwFlags |= STARTF_USESTDHANDLES;
    startup.StartupInfo.hStdInput = raw(&input);
    startup.StartupInfo.hStdOutput = out;
    startup.StartupInfo.hStdError = err;

    let program = background.program.to_string_lossy();
    let application: Vec<u16> = program.encode_utf16().chain([0]).collect();
    let mut line: Vec<u16> = command_line(&program, &background.args)
        .encode_utf16()
        .chain([0])
        .collect();
    // One that only answers has every stream it uses here, so it gets no console at all: Windows
    // would start another process to host it.
    let console = match background.output {
        Output::Discard => CREATE_NO_WINDOW,
        Output::Capture => DETACHED_PROCESS,
    };
    let mut flags = console | EXTENDED_STARTUPINFO_PRESENT;
    let environment = if background.env.is_empty() {
        None
    } else {
        flags |= CREATE_UNICODE_ENVIRONMENT;
        Some(environment_block(&background.env))
    };
    let mut process = PROCESS_INFORMATION::default();
    // SAFETY: NUL-terminated strings, a writable command line, an environment block of
    // the kind the flags say, and an extended start-up structure whose attribute list
    // names only the handles above, all of which outlive the call.
    let created = unsafe {
        CreateProcessW(
            application.as_ptr(),
            line.as_mut_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            1,
            flags,
            environment
                .as_ref()
                .map_or(std::ptr::null(), |block| block.as_ptr().cast()),
            std::ptr::null(),
            &startup.StartupInfo,
            &mut process,
        )
    };
    if created == 0 {
        return Err(io::Error::last_os_error());
    }
    drop(owned(process.hThread));
    // The child's ends close here, so each pipe ends when the child does.
    drop((inherit, out_write, err_write, input));
    Ok(BackgroundChild {
        process: owned(process.hProcess),
        id: process.dwProcessId,
        stdout,
        stderr,
    })
}
