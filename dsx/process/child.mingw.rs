//! A host process that the kernel's process starts for a guest process on Windows.
//!
//! The standard library's `Command` holds one lock around each start: the handles it makes for a
//! new process can be inherited by any that starts meanwhile, so it lets none. Guest processes
//! that begin at once would wait for each other there. Here a start names the handles its process
//! inherits, and Windows hands on no other, however many can be inherited and whoever starts
//! something at the same time. Windows then need not go through all of this process's handles
//! either, and a kernel's process has many.

use crate::contain::host::guests::token;
use crate::limits;
use std::ffi::OsStr;
use std::fs::File;
use std::io::{Error, ErrorKind, Result};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{
    AsHandle, AsRawHandle, BorrowedHandle, FromRawHandle, OwnedHandle, RawHandle,
};
use std::os::windows::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::ExitStatus;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, Ordering};
use windows_sys::Win32::Foundation::{
    DuplicateHandle, DUPLICATE_SAME_ACCESS, ERROR_ACCESS_DENIED, HANDLE, INVALID_HANDLE_VALUE,
    WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows_sys::Win32::System::Console::{GetStdHandle, STD_ERROR_HANDLE, STD_OUTPUT_HANDLE};
use windows_sys::Win32::System::Pipes::CreatePipe;
use windows_sys::Win32::System::Threading::{
    CreateProcessAsUserW, CreateProcessW, DeleteProcThreadAttributeList, GetCurrentProcess,
    GetExitCodeProcess, InitializeProcThreadAttributeList, TerminateProcess,
    UpdateProcThreadAttribute, WaitForSingleObject, CREATE_UNICODE_ENVIRONMENT, DETACHED_PROCESS,
    EXTENDED_STARTUPINFO_PRESENT, INFINITE, LPPROC_THREAD_ATTRIBUTE_LIST, PROCESS_INFORMATION,
    PROC_THREAD_ATTRIBUTE_HANDLE_LIST, STARTF_USESTDHANDLES, STARTUPINFOEXW,
};

/// A process this one started, as [`std::process::Child`] is one.
pub struct Child {
    process: OwnedHandle,
    id: u32,
}

impl Child {
    /// The host's number of the process.
    pub fn id(&self) -> u32 {
        self.id
    }

    /// Ends the process. One that has ended already is no error.
    pub fn kill(&mut self) -> Result<()> {
        // SAFETY: the handle is this value's own, with every right.
        if unsafe { TerminateProcess(self.raw(), 1) } != 0 {
            return Ok(());
        }
        let error = Error::last_os_error();
        // What Windows says of a process that has ended.
        if error.raw_os_error() == Some(ERROR_ACCESS_DENIED as i32) && self.try_wait().is_ok() {
            return Ok(());
        }
        Err(error)
    }

    /// Waits for the process to end and returns how it ended.
    pub fn wait(&mut self) -> Result<ExitStatus> {
        self.waited(INFINITE)?
            .ok_or_else(|| ErrorKind::TimedOut.into())
    }

    /// How the process ended, if it has.
    pub fn try_wait(&mut self) -> Result<Option<ExitStatus>> {
        self.waited(0)
    }

    fn waited(&self, milliseconds: u32) -> Result<Option<ExitStatus>> {
        // SAFETY: the handle is this value's own.
        match unsafe { WaitForSingleObject(self.raw(), milliseconds) } {
            WAIT_OBJECT_0 => {}
            WAIT_TIMEOUT => return Ok(None),
            _ => return Err(Error::last_os_error()),
        }
        let mut status = 0;
        // SAFETY: as above, and the status is this frame's.
        if unsafe { GetExitCodeProcess(self.raw(), &mut status) } == 0 {
            return Err(Error::last_os_error());
        }
        Ok(Some(ExitStatus::from_raw(status)))
    }

    fn raw(&self) -> HANDLE {
        self.process.as_raw_handle().cast()
    }
}

/// One the standard library started. Its input and outputs, unless they were taken, are closed.
impl From<std::process::Child> for Child {
    fn from(child: std::process::Child) -> Self {
        Self {
            id: child.id(),
            process: child.into(),
        }
    }
}

impl AsHandle for Child {
    fn as_handle(&self) -> BorrowedHandle<'_> {
        self.process.as_handle()
    }
}

impl AsRawHandle for Child {
    fn as_raw_handle(&self) -> RawHandle {
        self.process.as_raw_handle()
    }
}

/// Starts `program`, and returns the process and the end of a pipe that is its input. Its output
/// and its errors go where this process's go, and it has this process's folder and variables, and
/// the one that `also` names with its value.
///
/// In a container it has the token this process was given for guest processes, which has less than
/// this one's.
///
/// It has no console. With one, each guest process connects to the console host of the kernel's
/// process in its start, before any of its own code runs, and that one host serves the
/// connections of every guest process in turn. The handles it inherits need no console.
pub(crate) fn start(program: &Path, also: Option<(&str, &str)>) -> Result<(Child, File)> {
    let variables = also.map(|(name, value)| with_variable(name, value));
    let path = found(program)?;
    let mut line = vec![u16::from(b'"')];
    line.extend(program.as_os_str().encode_wide());
    line.extend([u16::from(b'"'), 0]);
    let (theirs, input) = pipe()?;
    // SAFETY: the calls only answer which handles those are.
    let (output, errors) = unsafe {
        (
            GetStdHandle(STD_OUTPUT_HANDLE),
            GetStdHandle(STD_ERROR_HANDLE),
        )
    };
    let streams = [
        inheritable(theirs.as_raw_handle().cast())?,
        inheritable(output)?,
        inheritable(errors)?,
    ];
    let given: [HANDLE; 3] = streams
        .each_ref()
        .map(|stream| (stream.as_ref()).map_or(null_mut(), |stream| stream.as_raw_handle().cast()));
    // Only handles that exist may be in the list.
    let handed: Vec<HANDLE> = (given.iter().copied())
        .filter(|handle| !handle.is_null())
        .collect();
    let list = Inherited::new(&handed)?;
    let mut start = STARTUPINFOEXW::default();
    start.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
    start.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
    [
        start.StartupInfo.hStdInput,
        start.StartupInfo.hStdOutput,
        start.StartupInfo.hStdError,
    ] = given;
    start.lpAttributeList = list.at();
    let variables = (variables.as_ref()).map_or(null(), |variables| variables.as_ptr().cast());
    let mut run = |token: Option<HANDLE>| {
        let mut made = PROCESS_INFORMATION::default();
        let flags = DETACHED_PROCESS | CREATE_UNICODE_ENVIRONMENT | EXTENDED_STARTUPINFO_PRESENT;
        let (path, line, start) = (path.as_ptr(), line.as_mut_ptr(), &start.StartupInfo);
        // SAFETY: the path and the line end with a zero, and the line may be written to. The
        // variables are UTF-16, as the flag says, and end with an empty one. The start
        // information is the extended one the flag announces, and what it names outlives the
        // call. The token is one this process was given and never closes.
        let started = unsafe {
            match token {
                None => CreateProcessW(
                    path,
                    line,
                    null(),
                    null(),
                    1,
                    flags,
                    variables,
                    null(),
                    start,
                    &mut made,
                ),
                Some(token) => CreateProcessAsUserW(
                    token,
                    path,
                    line,
                    null(),
                    null(),
                    1,
                    flags,
                    variables,
                    null(),
                    start,
                    &mut made,
                ),
            }
        };
        match started {
            0 => Err(Error::last_os_error()),
            _ => Ok(made),
        }
    };
    static REFUSED: AtomicBool = AtomicBool::new(false);
    let made = match token().filter(|_| !REFUSED.load(Ordering::Relaxed)) {
        None => run(None)?,
        Some(token) => match run(Some(token)) {
            Ok(made) => made,
            Err(why) => {
                // What is wrong with the program is wrong with either token, and is said.
                let made = run(None)?;
                if !REFUSED.swap(true, Ordering::Relaxed) {
                    eprintln!(
                        "Windows starts no guest process with the token made for them ({why}): \
                         they have the kernel's process's"
                    );
                }
                made
            }
        },
    };
    // SAFETY: the call made both handles for this function. Nothing asks for the thread's.
    let process = unsafe {
        drop(OwnedHandle::from_raw_handle(made.hThread.cast()));
        OwnedHandle::from_raw_handle(made.hProcess.cast())
    };
    let id = made.dwProcessId;
    Ok((Child { process, id }, input))
}

/// This process's variables, with `name` as `value`, as Windows takes them for a new process: each
/// ends with a zero, in the order of their names in capitals, and an empty one is the last.
pub(crate) fn with_variable(name: &str, value: &str) -> Vec<u16> {
    let capitals = |name: &OsStr| name.to_string_lossy().to_uppercase();
    let mut all: Vec<_> = (std::env::vars_os())
        .filter(|(had, _)| !had.eq_ignore_ascii_case(name))
        .chain([(name.into(), value.into())])
        .collect();
    all.sort_by_cached_key(|(name, _)| capitals(name));
    let mut block = Vec::new();
    for (name, value) in &all {
        block.extend(name.encode_wide());
        block.push(u16::from(b'='));
        block.extend(value.encode_wide());
        block.push(0);
    }
    block.push(0);
    block
}

/// The file of `program`, as Windows takes it, with a zero at the end. The suffix of a program may
/// be left out. A name with no folder is that of a program beside this one, and never one in the
/// folder this process happens to be in.
fn found(program: &Path) -> Result<Vec<u16>> {
    let invalid = |why| Error::new(ErrorKind::InvalidInput, why);
    let Some(name) = program.file_name() else {
        return Err(invalid("program path has no file name"));
    };
    if program.as_os_str().encode_wide().any(|unit| unit == 0) {
        return Err(invalid("program path holds a zero"));
    }
    let mut path = program.to_path_buf();
    let bare = path.as_os_str() == name;
    if bare {
        path = std::env::current_exe()?.with_file_name(name);
    }
    let suffixed = (path.extension()).is_some_and(|it| it.eq_ignore_ascii_case("exe"));
    if !suffixed {
        let mut with = path.clone().into_os_string();
        with.push(".exe");
        if Path::new(&with).exists() {
            path = PathBuf::from(with);
        }
    }
    if bare && !path.exists() {
        return Err(Error::new(ErrorKind::NotFound, "program not found"));
    }
    long(&path)
}

/// `path` with a zero at the end, in the form without a limit when it is a long one.
fn long(path: &Path) -> Result<Vec<u16>> {
    /// A folder's path may be this long, with room for a file's short name in it.
    const SHORT: usize = 248;
    let units = |text: &OsStr| text.encode_wide().collect::<Vec<u16>>();
    let mut wide = units(path.as_os_str());
    let plain = !path.as_os_str().as_encoded_bytes().starts_with(br"\\?\");
    if wide.len() >= SHORT && plain {
        let whole = units(std::path::absolute(path)?.as_os_str());
        let share = units(OsStr::new(r"\\"));
        wide = match whole.strip_prefix(share.as_slice()) {
            Some(rest) => [&units(OsStr::new(r"\\?\UNC\")), rest].concat(),
            None => [units(OsStr::new(r"\\?\")), whole].concat(),
        };
    }
    wide.push(0);
    Ok(wide)
}

/// The two ends of a pipe, to read and to write. No process inherits either.
fn pipe() -> Result<(OwnedHandle, File)> {
    let (mut read, mut write): (HANDLE, HANDLE) = (null_mut(), null_mut());
    // SAFETY: both results are this frame's. With no attributes nobody inherits them.
    if unsafe { CreatePipe(&mut read, &mut write, null(), 0) } == 0 {
        return Err(Error::last_os_error());
    }
    // SAFETY: the call made both for this function.
    Ok(unsafe {
        (
            OwnedHandle::from_raw_handle(read.cast()),
            File::from_raw_handle(write.cast()),
        )
    })
}

/// A copy of this process's `own` handle that a new process may inherit. `None` when it has none.
fn inheritable(own: HANDLE) -> Result<Option<OwnedHandle>> {
    if own.is_null() || own == INVALID_HANDLE_VALUE {
        return Ok(None);
    }
    let mut copy = null_mut();
    // SAFETY: the handle is this process's, and the copy is made into this process too.
    let done = unsafe {
        let this = GetCurrentProcess();
        DuplicateHandle(this, own, this, &mut copy, 0, 1, DUPLICATE_SAME_ACCESS)
    };
    if done == 0 {
        return Err(Error::last_os_error());
    }
    // SAFETY: the call made it for this function.
    Ok(Some(unsafe { OwnedHandle::from_raw_handle(copy.cast()) }))
}

/// What says to a start which handles its process inherits and what it is refused ([`limits`]), of
/// words, so that it is aligned.
struct Inherited<'a> {
    list: Vec<usize>,
    _handles: &'a [HANDLE],
}

impl<'a> Inherited<'a> {
    fn new(handles: &'a [HANDLE]) -> Result<Self> {
        let mut size = 0;
        let entries = 1 + limits::ENTRIES;
        // SAFETY: with no list the call only says how large one for that many entries is.
        unsafe { InitializeProcThreadAttributeList(null_mut(), entries, 0, &mut size) };
        let mut list = vec![0usize; size.div_ceil(size_of::<usize>())];
        // SAFETY: the list is at least `size` bytes.
        let begun = unsafe {
            InitializeProcThreadAttributeList(list.as_mut_ptr().cast(), entries, 0, &mut size)
        };
        if begun == 0 {
            return Err(Error::last_os_error());
        }
        // From here on it is ended when it goes. Its words stay where they are.
        let made = Self {
            list,
            _handles: handles,
        };
        // SAFETY: the list was begun above, and the handles outlive it.
        let named = unsafe {
            UpdateProcThreadAttribute(
                made.at(),
                0,
                PROC_THREAD_ATTRIBUTE_HANDLE_LIST as usize,
                handles.as_ptr().cast(),
                size_of_val(handles),
                null_mut(),
                null(),
            )
        };
        if named == 0 {
            return Err(Error::last_os_error());
        }
        // SAFETY: the list has room for these beside the handles.
        unsafe { limits::add(made.at()) }?;
        Ok(made)
    }

    fn at(&self) -> LPPROC_THREAD_ATTRIBUTE_LIST {
        self.list.as_ptr().cast_mut().cast()
    }
}

impl Drop for Inherited<'_> {
    fn drop(&mut self) {
        // SAFETY: the list was begun, and nothing uses it after this.
        unsafe { DeleteProcThreadAttributeList(self.at()) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use windows_sys::Win32::Foundation::CompareObjectHandles;
    use windows_sys::Win32::System::Threading::{
        GetProcessMitigationPolicy, ProcessChildProcessPolicy, ProcessDynamicCodePolicy,
        ProcessExtensionPointDisablePolicy, ProcessImageLoadPolicy, ProcessStrictHandleCheckPolicy,
        ProcessSystemCallDisablePolicy, PROCESS_MITIGATION_POLICY,
    };

    /// A program of the system's that reads its input to the end, and says nothing of an empty one.
    fn reader() -> PathBuf {
        Path::new(&std::env::var_os("SystemRoot").unwrap()).join(r"System32\sort.exe")
    }

    #[test]
    fn nfr4_a_process_reads_its_input_and_says_how_it_ended() {
        let (mut child, input) = start(&reader(), None).unwrap();
        assert!(child.try_wait().unwrap().is_none(), "its input goes on");
        drop(input);
        assert_eq!(child.wait().unwrap().code(), Some(0));
        assert_eq!(child.try_wait().unwrap().unwrap().code(), Some(0));
        child.kill().unwrap();
    }

    #[test]
    fn nfr5_a_process_has_the_variable_it_is_given_beside_those_of_this_one() {
        let shell = std::env::var_os("ComSpec").unwrap();
        let given = Some(("DSX_CHILD_TEST", "40"));
        let (mut child, mut input) = start(Path::new(&shell), given).unwrap();
        input
            .write_all(b"if defined SystemRoot exit %DSX_CHILD_TEST%\r\nexit 1\r\n")
            .unwrap();
        drop(input);
        assert_eq!(child.wait().unwrap().code(), Some(40));
        assert!(std::env::var_os("DSX_CHILD_TEST").is_none());
    }

    #[test]
    fn x_fr2_a_process_starts_no_program() {
        let shell = std::env::var_os("ComSpec").unwrap();
        let (mut child, mut input) = start(Path::new(&shell), None).unwrap();
        // A command of the shell's own runs, and a program does not.
        input
            .write_all(b"ver >nul || exit 1\r\nsort.exe <nul >nul 2>nul && exit 2\r\nexit 40\r\n")
            .unwrap();
        drop(input);
        assert_eq!(child.wait().unwrap().code(), Some(40));
    }

    /// The word that says what `child` keeps to of `policy`.
    fn policy(child: &Child, policy: PROCESS_MITIGATION_POLICY) -> u32 {
        let mut word = 0u32;
        // SAFETY: each policy asked for is one word of flags, and the process is open.
        let told =
            unsafe { GetProcessMitigationPolicy(child.raw(), policy, (&raw mut word).cast(), 4) };
        assert_ne!(told, 0, "{policy}: {}", Error::last_os_error());
        word
    }

    #[test]
    fn x_fr2_a_process_is_refused_from_its_start_what_it_has_no_use_for() {
        let (mut child, input) = start(&reader(), None).unwrap();
        for (name, which, flags) in [
            ("programs of its own", ProcessChildProcessPolicy, 1),
            // Raised at once, and for good.
            ("wrong handles", ProcessStrictHandleCheckPolicy, 3),
            ("win32k", ProcessSystemCallDisablePolicy, 1),
            ("extension points", ProcessExtensionPointDisablePolicy, 1),
            ("code made while it runs", ProcessDynamicCodePolicy, 1),
            ("libraries from elsewhere", ProcessImageLoadPolicy, 3),
        ] {
            let set = policy(&child, which);
            assert_eq!(set & flags, flags, "{name}: {set:#x}");
        }
        drop(input);
        assert!(child.wait().unwrap().success());
    }

    #[test]
    fn nfr4_processes_that_start_at_once_inherit_none_of_each_others_handles() {
        let _starts = (crate::crash::tests::STARTS.lock()).unwrap_or_else(|held| held.into_inner());
        let (kept, _write) = pipe().unwrap();
        let other = inheritable(kept.as_raw_handle().cast()).unwrap().unwrap();
        let mut started: Vec<_> = std::thread::scope(|scope| {
            let starts: Vec<_> = (0..8)
                .map(|_| scope.spawn(|| start(&reader(), None).unwrap()))
                .collect();
            (starts.into_iter())
                .map(|start| start.join().unwrap())
                .collect()
        });
        for (child, _) in &started {
            assert!(!has(child, other.as_raw_handle().cast()));
        }
        // Once a process has ended, nobody has the end of its pipe that is read.
        while let Some((mut child, mut input)) = started.pop() {
            child.kill().unwrap();
            assert_eq!(child.wait().unwrap().code(), Some(1));
            assert!(input.write_all(b"x").is_err(), "another process has it");
        }
    }

    /// Whether `child` has what this process's `own` handle names, at the same value: an inherited
    /// handle has the value it had.
    fn has(child: &Child, own: HANDLE) -> bool {
        let mut copy = null_mut();
        // SAFETY: the copy is made into this process, compared and closed.
        unsafe {
            let this = GetCurrentProcess();
            let from = child.raw();
            if DuplicateHandle(from, own, this, &mut copy, 0, 0, DUPLICATE_SAME_ACCESS) == 0 {
                return false;
            }
            let copy = OwnedHandle::from_raw_handle(copy.cast());
            CompareObjectHandles(copy.as_raw_handle().cast(), own) != 0
        }
    }

    #[test]
    fn nfr4_a_program_that_is_not_there_is_said_to_be_missing() {
        let missing = |path: &str| start(Path::new(path), None).err().unwrap();
        assert_eq!(missing("no-such-program").kind(), ErrorKind::NotFound);
        let beside = reader().with_file_name("no-such-program.exe");
        assert_eq!(
            missing(beside.to_str().unwrap()).raw_os_error(),
            Some(2),
            "Windows's own word for it"
        );
        assert_eq!(missing("").kind(), ErrorKind::InvalidInput);
    }

    #[test]
    fn nfr4_a_program_is_found_by_a_long_path_and_without_its_suffix() {
        let text = |path: &Path| {
            let wide = long(path).unwrap();
            String::from_utf16(&wide[..wide.len() - 1]).unwrap()
        };
        let deep = "d".repeat(250);
        assert_eq!(text(Path::new(r"C:\a\b.exe")), r"C:\a\b.exe");
        assert_eq!(
            text(Path::new(&format!(r"C:\{deep}\b.exe"))),
            format!(r"\\?\C:\{deep}\b.exe")
        );
        assert_eq!(
            text(Path::new(&format!(r"\\server\share\{deep}\b.exe"))),
            format!(r"\\?\UNC\server\share\{deep}\b.exe")
        );
        let (mut child, input) = start(&reader().with_extension(""), None).unwrap();
        drop(input);
        assert!(child.wait().unwrap().success());
    }
}
