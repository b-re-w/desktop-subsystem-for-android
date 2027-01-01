//! Starting a helper program on Windows: `CreateProcessW` with the start-up flag that keeps
//! the busy pointer away, and pipes for the output a caller reads.

use std::fs::File;
use std::hash::{BuildHasher, RandomState};
use std::io;
use std::os::windows::io::{
    AsHandle, AsRawHandle, BorrowedHandle, FromRawHandle, OwnedHandle, RawHandle,
};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use windows_sys::Win32::Foundation::{
    DuplicateHandle, DUPLICATE_SAME_ACCESS, ERROR_IO_PENDING, ERROR_OPERATION_ABORTED,
    GENERIC_WRITE, HANDLE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, ReadFile, FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED, OPEN_EXISTING,
    PIPE_ACCESS_INBOUND, SECURITY_ANONYMOUS, SECURITY_SQOS_PRESENT,
};
use windows_sys::Win32::System::Pipes::{
    CreateNamedPipeW, CreatePipe, PeekNamedPipe, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE,
};
use windows_sys::Win32::System::Threading::{
    CreateEventW, CreateProcessAsUserW, CreateProcessW, DeleteProcThreadAttributeList,
    GetCurrentProcess, GetExitCodeProcess, GetProcessId, InitializeProcThreadAttributeList,
    OpenProcess, TerminateProcess, UpdateProcThreadAttribute, WaitForMultipleObjects,
    WaitForSingleObject, CREATE_NO_WINDOW, CREATE_UNICODE_ENVIRONMENT, DETACHED_PROCESS,
    EXTENDED_STARTUPINFO_PRESENT, INFINITE, PROCESS_CREATE_PROCESS, PROCESS_INFORMATION,
    PROC_THREAD_ATTRIBUTE_HANDLE_LIST, PROC_THREAD_ATTRIBUTE_PARENT_PROCESS,
    PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE, STARTF_FORCEOFFFEEDBACK, STARTF_USESTDHANDLES,
    STARTUPINFOEXW, STARTUPINFOW,
};
use windows_sys::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};

use crate::user;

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
    /// Whose rights it has ([`user::ordinary_token`]); this process's own without one.
    pub token: Option<user::OwnedHandle>,
    /// The process it is a child of, by its number; this one without one. Its output is discarded.
    pub under: Option<u32>,
}

impl Background {
    pub fn new(program: impl Into<PathBuf>) -> Background {
        Background {
            program: program.into(),
            args: Vec::new(),
            env: Vec::new(),
            output: Output::Discard,
            token: None,
            under: None,
        }
    }
}

/// A program to start with everything about it said, where [`Background`] is a helper's usual way.
pub struct Start<'a> {
    pub program: &'a Path,
    /// Its whole command line, its own name first ([`command_line`]).
    pub line: &'a str,
    /// Its current folder; this process's own without one.
    pub folder: Option<&'a Path>,
    /// Variables it gets beside this process's own.
    pub env: &'a [(String, String)],
    /// Its standard input, output and error. It inherits these and no other handle. A `None`
    /// is no handle, in whose place a pseudo console gives its own when all three are `None`.
    pub streams: [Option<BorrowedHandle<'a>>; 3],
    pub console: Console,
    /// Whose rights it has; this process's own without one.
    pub token: Option<&'a user::OwnedHandle>,
    /// The process it is a child of, by its number, so that the host's list of processes has it there and
    /// what ends this one's children leaves it alone. It has no streams then: they would be handles of
    /// that process's. This one without one.
    pub under: Option<u32>,
}

/// The console a started program is in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Console {
    None,
    /// One of its own that nobody sees.
    Unseen,
    /// The one this process is in.
    Shared,
    /// A pseudo console, by its handle (`HPCON`), which stays open through the start.
    Pseudo(isize),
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
    /// The process of this handle, which has all access. Somebody else started it for this one.
    pub fn of(process: OwnedHandle) -> io::Result<BackgroundChild> {
        // SAFETY: an open handle.
        let id = unsafe { GetProcessId(process.as_raw_handle() as HANDLE) };
        if id == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(BackgroundChild {
            process,
            id,
            stdout: None,
            stderr: None,
        })
    }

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

/// The `NUL` device, for output that goes nowhere. A program in an app container may
/// not open it on every Windows: Windows Server's gives containers no right to it.
fn null_device() -> io::Result<File> {
    File::options().write(true).open("NUL")
}

/// A pipe's reading and writing end. No program inherits either unless its start names it.
pub fn pipe() -> io::Result<(File, File)> {
    let (mut read, mut write): (HANDLE, HANDLE) = (std::ptr::null_mut(), std::ptr::null_mut());
    // SAFETY: two handles to fill, and no attributes.
    if unsafe { CreatePipe(&mut read, &mut write, std::ptr::null(), 0) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok((File::from(owned(read)), File::from(owned(write))))
}

/// The reading end of a pipe, for one thread that waits for what is written and for something else
/// at once.
pub struct PipeOutput {
    pipe: OwnedHandle,
    /// Set when a read is done.
    done: OwnedHandle,
}

impl PipeOutput {
    /// Such an end, and the writing end for a program, which writes as to any pipe. No program
    /// inherits either unless its start names it.
    pub fn pipe() -> io::Result<(PipeOutput, File)> {
        static MADE: AtomicU64 = AtomicU64::new(0);
        // A pipe without a name has no end that a thread can wait for beside others. This one takes
        // no program that finds its name: both of its ends are opened here.
        let name = format!(
            r"\\.\pipe\LOCAL\dsx-output-{}-{:016x}",
            std::process::id(),
            RandomState::new().hash_one(MADE.fetch_add(1, Ordering::Relaxed))
        );
        let name: Vec<u16> = name.encode_utf16().chain([0]).collect();
        let mode = PIPE_ACCESS_INBOUND | FILE_FLAG_OVERLAPPED | FILE_FLAG_FIRST_PIPE_INSTANCE;
        let kind = PIPE_TYPE_BYTE | PIPE_REJECT_REMOTE_CLIENTS;
        let made = |handle: HANDLE| match handle {
            INVALID_HANDLE_VALUE => Err(io::Error::last_os_error()),
            handle => Ok(owned(handle)),
        };
        // SAFETY: the name ends with a zero, and there are no attributes. The call fails when there
        // is a pipe of that name, and the pipe takes one other end.
        let pipe = made(unsafe {
            CreateNamedPipeW(name.as_ptr(), mode, kind, 1, 0, 4096, 0, std::ptr::null())
        })?;
        // SAFETY: as above.
        let writes = made(unsafe {
            CreateFileW(
                name.as_ptr(),
                GENERIC_WRITE,
                0,
                std::ptr::null(),
                OPEN_EXISTING,
                SECURITY_SQOS_PRESENT | SECURITY_ANONYMOUS,
                std::ptr::null_mut(),
            )
        })?;
        // SAFETY: an event without a name, that stays set until the next read.
        let done = unsafe { CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()) };
        if done.is_null() {
            return Err(io::Error::last_os_error());
        }
        let done = owned(done);
        Ok((PipeOutput { pipe, done }, File::from(writes)))
    }

    /// Reads what is written, waiting for it no longer than until `end` is set. Says how much it
    /// read, and whether that was because of `end`: then it may be nothing.
    pub fn read_until(
        &mut self,
        into: &mut [u8],
        end: Option<BorrowedHandle<'_>>,
    ) -> io::Result<(usize, bool)> {
        let pipe = self.pipe.as_raw_handle() as HANDLE;
        let done = self.done.as_raw_handle() as HANDLE;
        let mut under = OVERLAPPED {
            hEvent: done,
            ..Default::default()
        };
        let room = u32::try_from(into.len()).unwrap_or(u32::MAX);
        // SAFETY: room of the size given. It and `under` stay until the read is done or was taken
        // back, which is waited for below on every way out.
        let begun = unsafe {
            ReadFile(
                pipe,
                into.as_mut_ptr(),
                room,
                std::ptr::null_mut(),
                &mut under,
            )
        };
        if begun == 0 {
            let why = io::Error::last_os_error();
            if why.raw_os_error() != Some(ERROR_IO_PENDING as i32) {
                return Err(why);
            }
        }
        let mut ended = false;
        if let Some(end) = end {
            let both = [end.as_raw_handle() as HANDLE, done];
            // SAFETY: two open handles, which live through the call.
            let first = unsafe { WaitForMultipleObjects(2, both.as_ptr(), 0, INFINITE) };
            // The end is the first when both are set. A read that is done is not taken back.
            if first != WAIT_OBJECT_0 + 1 {
                ended = true;
                // SAFETY: the read begun above.
                unsafe { CancelIoEx(pipe, &under) };
            }
        }
        let mut length = 0;
        // SAFETY: the read begun above, which is waited for.
        match unsafe { GetOverlappedResult(pipe, &under, &mut length, 1) } {
            0 => match io::Error::last_os_error() {
                why if ended && why.raw_os_error() == Some(ERROR_OPERATION_ABORTED as i32) => {
                    Ok((0, true))
                }
                why => Err(why),
            },
            _ => Ok((length as usize, ended)),
        }
    }

    /// How many bytes wait to be read.
    pub fn waiting(&self) -> usize {
        let mut bytes = 0;
        // SAFETY: an open pipe, and a value to fill. Nothing is read.
        let known = unsafe {
            PeekNamedPipe(
                self.pipe.as_raw_handle() as HANDLE,
                std::ptr::null_mut(),
                0,
                std::ptr::null_mut(),
                &mut bytes,
                std::ptr::null_mut(),
            )
        };
        match known {
            0 => 0,
            _ => bytes as usize,
        }
    }
}

/// A copy of `handle` that a program can inherit.
fn inheritable(handle: BorrowedHandle<'_>) -> io::Result<OwnedHandle> {
    let mut copy: HANDLE = std::ptr::null_mut();
    // SAFETY: an open handle of this process's, and a handle to fill.
    let copied = unsafe {
        let this = GetCurrentProcess();
        let own = handle.as_raw_handle() as HANDLE;
        DuplicateHandle(this, own, this, &mut copy, 0, 1, DUPLICATE_SAME_ACCESS)
    };
    if copied == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(owned(copy))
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

/// What a start says beside the start-up information: that the child inherits exactly `handles`
/// and no other handle of this process, and its pseudo console. Deleted when dropped.
struct Attributes {
    /// The list's memory, in `usize`s so it is aligned for the pointers it holds.
    memory: Vec<usize>,
    /// The handles the list points at, which must stay where they are while it lives.
    handles: Box<[HANDLE]>,
    /// The process the child is under, which the list points at.
    under: Option<Box<(HANDLE, OwnedHandle)>>,
}

impl Attributes {
    fn new(handles: Vec<HANDLE>, console: Console, under: Option<u32>) -> io::Result<Attributes> {
        let mut size = 0usize;
        // SAFETY: asks only for the size; it fails with the size filled in.
        unsafe { InitializeProcThreadAttributeList(std::ptr::null_mut(), 3, 0, &mut size) };
        let words = size.div_ceil(std::mem::size_of::<usize>());
        let mut memory = vec![0usize; words.max(1)];
        // SAFETY: memory of the size asked for.
        if unsafe { InitializeProcThreadAttributeList(memory.as_mut_ptr().cast(), 3, 0, &mut size) }
            == 0
        {
            return Err(io::Error::last_os_error());
        }
        let handles = handles.into_boxed_slice();
        let mut list = Attributes {
            memory,
            handles,
            under: None,
        };
        // Windows takes no empty list of handles. A start without any inherits nothing at all.
        if !list.handles.is_empty() {
            let (at, size) = (list.handles.as_ptr(), std::mem::size_of_val(&*list.handles));
            list.set(PROC_THREAD_ATTRIBUTE_HANDLE_LIST, at.cast(), size)?;
        }
        if let Console::Pseudo(console) = console {
            // Its handle is the value itself, not a pointer to it.
            let size = std::mem::size_of_val(&console);
            list.set(PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE, console as _, size)?;
        }
        if let Some(id) = under {
            // SAFETY: a plain call. The handle it makes is this function's.
            let process = unsafe { OpenProcess(PROCESS_CREATE_PROCESS, 0, id) };
            if process.is_null() {
                return Err(io::Error::last_os_error());
            }
            let under = list.under.insert(Box::new((process, owned(process))));
            let at: *const HANDLE = &under.0;
            let size = std::mem::size_of::<HANDLE>();
            list.set(PROC_THREAD_ATTRIBUTE_PARENT_PROCESS, at.cast(), size)?;
        }
        Ok(list)
    }

    fn set(&mut self, what: u32, value: *const std::ffi::c_void, size: usize) -> io::Result<()> {
        // SAFETY: an initialized list with room for this one, and a value that lives as long as
        // the list does.
        let updated = unsafe {
            UpdateProcThreadAttribute(
                self.as_ptr(),
                0,
                what as usize,
                value,
                size,
                std::ptr::null_mut(),
                std::ptr::null(),
            )
        };
        if updated == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    fn as_ptr(&mut self) -> *mut std::ffi::c_void {
        self.memory.as_mut_ptr().cast()
    }
}

impl Drop for Attributes {
    fn drop(&mut self) {
        // SAFETY: a list initialized in `new`, deleted once.
        unsafe { DeleteProcThreadAttributeList(self.memory.as_mut_ptr().cast()) };
    }
}

/// Starts `background` with no console window, no busy pointer and nothing to read. The child inherits only its standard handles: an output pipe of another helper started at
/// the same time never leaks into it, so each pipe ends when its own child does.
pub fn spawn(background: &Background) -> io::Result<BackgroundChild> {
    // A standard input that is at its end: nobody can write to it.
    let (input, _) = pipe()?;
    let (stdout, stderr, out, err) = match background.output {
        Output::Discard => (None, None, null_device()?, None),
        Output::Capture => {
            let (out_read, out_write) = pipe()?;
            let (err_read, err_write) = pipe()?;
            (Some(out_read), Some(err_read), out_write, Some(err_write))
        }
    };
    let streams = [&input, &out, err.as_ref().unwrap_or(&out)];
    let streams = match background.under {
        Some(_) => [None; 3],
        None => streams.map(|stream| Some(stream.as_handle())),
    };
    let child = start(&Start {
        program: &background.program,
        line: &command_line(&background.program.to_string_lossy(), &background.args),
        folder: None,
        env: &background.env,
        streams,
        // One that only answers has every stream it uses here, so it gets no console at all:
        // Windows would start another process to host it.
        console: match background.output {
            Output::Discard => Console::Unseen,
            Output::Capture => Console::None,
        },
        token: background.token.as_ref(),
        under: background.under,
    })?;
    // This process's copies of the child's ends close here, so each pipe ends when the child does.
    Ok(BackgroundChild {
        stdout,
        stderr,
        ..child
    })
}

/// Starts a program as `start` says, without the busy pointer.
pub fn start(start: &Start<'_>) -> io::Result<BackgroundChild> {
    let mut streams = [const { None }; 3];
    for (copy, stream) in streams.iter_mut().zip(start.streams) {
        *copy = stream.map(inheritable).transpose()?;
    }
    let raw = |stream: &OwnedHandle| stream.as_raw_handle() as HANDLE;
    let handles: Vec<HANDLE> = streams.iter().flatten().map(raw).collect();
    let inherits = i32::from(!handles.is_empty());
    let mut attributes = Attributes::new(handles, start.console, start.under)?;
    // A child has the rights of the process it is under, unless they are said.
    let own = match (start.token, start.under) {
        (None, Some(_)) => Some(user::own_token()?),
        _ => None,
    };
    let [input, output, error] =
        (streams.each_ref()).map(|stream| stream.as_ref().map_or(std::ptr::null_mut(), raw));

    let mut startup = STARTUPINFOEXW {
        StartupInfo: startup_info(),
        lpAttributeList: attributes.as_ptr(),
    };
    startup.StartupInfo.cb = std::mem::size_of::<STARTUPINFOEXW>() as u32;
    // Also without any: the child would take the values of this process's own handles instead.
    startup.StartupInfo.dwFlags |= STARTF_USESTDHANDLES;
    startup.StartupInfo.hStdInput = input;
    startup.StartupInfo.hStdOutput = output;
    startup.StartupInfo.hStdError = error;

    let application = wide(&start.program.to_string_lossy());
    let mut line = wide(start.line);
    let folder = start.folder.map(|folder| wide(&folder.to_string_lossy()));
    let mut flags = EXTENDED_STARTUPINFO_PRESENT;
    flags |= match start.console {
        Console::None => DETACHED_PROCESS,
        Console::Unseen => CREATE_NO_WINDOW,
        Console::Shared | Console::Pseudo(_) => 0,
    };
    let environment = if start.env.is_empty() {
        None
    } else {
        flags |= CREATE_UNICODE_ENVIRONMENT;
        Some(environment_block(start.env))
    };
    let folder = folder
        .as_ref()
        .map_or(std::ptr::null(), |text| text.as_ptr());
    let environment = (environment.as_ref()).map_or(std::ptr::null(), |block| block.as_ptr());
    let mut process = PROCESS_INFORMATION::default();
    // SAFETY: NUL-terminated strings, a writable command line, an environment block of
    // the kind the flags say, an open token, and an extended start-up structure whose attribute
    // list names only the handles above, all of which outlive the call.
    let created = unsafe {
        match start.token.or(own.as_ref()) {
            Some(token) => CreateProcessAsUserW(
                token.0,
                application.as_ptr(),
                line.as_mut_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                inherits,
                flags,
                environment.cast(),
                folder,
                &startup.StartupInfo,
                &mut process,
            ),
            None => CreateProcessW(
                application.as_ptr(),
                line.as_mut_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                inherits,
                flags,
                environment.cast(),
                folder,
                &startup.StartupInfo,
                &mut process,
            ),
        }
    };
    if created == 0 {
        return Err(io::Error::last_os_error());
    }
    drop(owned(process.hThread));
    Ok(BackgroundChild {
        process: owned(process.hProcess),
        id: process.dwProcessId,
        stdout: None,
        stderr: None,
    })
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::os::windows::io::AsHandle;
    use std::sync::mpsc::channel;

    #[test]
    fn l_fr1_a_program_starts_under_a_process_that_is_there_and_under_no_other() {
        let shell = std::env::var("ComSpec").unwrap();
        let mut background = Background::new(shell);
        background.args = vec!["/c".into(), "exit 7".into()];
        background.under = Some(std::process::id());
        let child = spawn(&background).unwrap();
        assert_eq!(
            child.wait_for(Some(Duration::from_secs(60))).unwrap(),
            Some(7)
        );
        // The number of no process: those are multiples of four.
        background.under = Some(3);
        assert!(spawn(&background).is_err());
    }

    /// A program that runs on may keep the writing end of what another one's output went to.
    #[test]
    fn l_fr18_an_output_is_read_until_something_else_happens_while_the_pipe_stays_open() {
        let (mut reads, mut writes) = PipeOutput::pipe().unwrap();
        // SAFETY: an event without a name, that stays set once it is.
        let end = owned(unsafe { CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()) });
        let (say, said) = channel();
        std::thread::scope(|threads| {
            let end = &end;
            threads.spawn(move || {
                let mut room = [0; 8];
                loop {
                    let (length, is_end) =
                        (reads.read_until(&mut room, Some(end.as_handle()))).unwrap();
                    let left = reads.waiting();
                    say.send((room[..length].to_vec(), is_end, left)).unwrap();
                    if is_end {
                        break;
                    }
                }
                // What is there is read without waiting for more, and the pipe's end is told.
                let length = reads.read_until(&mut room, None).unwrap().0;
                say.send((room[..length].to_vec(), false, 0)).unwrap();
                assert!(reads.read_until(&mut room, None).is_err());
            });
            let next = || said.recv_timeout(Duration::from_secs(10)).unwrap();
            writes.write_all(b"first").unwrap();
            assert_eq!(next(), (b"first".to_vec(), false, 0));
            // SAFETY: an open event.
            unsafe { windows_sys::Win32::System::Threading::SetEvent(end.as_raw_handle()) };
            assert_eq!(next(), (Vec::new(), true, 0));
            writes.write_all(b"rest").unwrap();
            drop(writes);
            assert_eq!(next().0, b"rest");
        });
    }
}
