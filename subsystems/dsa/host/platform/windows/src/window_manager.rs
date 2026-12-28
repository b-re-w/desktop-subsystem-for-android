//! Starting a user's window manager from the service.
//!
//! The service runs as SYSTEM in session 0, and a window manager there could show nothing, so it
//! has to run in the user's own session, as the user. SYSTEM may do that: it asks Windows for the
//! token of the session's user (`WTSQueryUserToken`, which is the limited token of an
//! administrator too, as a program started at sign-in has), and creates the process with it on
//! the session's desktop. That the window manager runs is read from its pipe, whose name says
//! which session it serves.
//!
//! `dsa-hostd serve`, run by hand, has no such right. It can start a window manager for its own
//! user, in its own session, as any program can.

use std::io;
use std::path::{Path, PathBuf};

use dsa_host_core::window_manager::{Changed, Followed, NotStarted, WindowManagerHost};
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::Environment::{CreateEnvironmentBlock, DestroyEnvironmentBlock};
use windows_sys::Win32::System::RemoteDesktop::{
    ProcessIdToSessionId, WTSActive, WTSConnected, WTSDisconnected, WTSEnumerateSessionsW,
    WTSFreeMemory, WTSQueryUserToken, WTS_SESSION_INFOW,
};
use windows_sys::Win32::System::Threading::{
    CreateProcessAsUserW, GetProcessId, CREATE_UNICODE_ENVIRONMENT, PROCESS_INFORMATION,
};

use crate::app_window::launch::{pipe_exists, window_manager_path, WINDOW_MANAGER_NAME};
use crate::compositor::current_session;
use crate::compositor::hosts::pipe_name;
use crate::pipe::{current_user_sid, OwnedHandle};
use crate::scm::SignIns;
use dsx_base::user::sessions_of;

/// Starts the window manager at `program` in every session someone is signed in to, as that
/// session's user, the way signing in starts it. A window manager already running in a
/// session keeps it, and the new one ends at once. Returns what could not be started.
pub fn start_for_signed_in_users(program: &Path) -> Vec<String> {
    let mut list: *mut WTS_SESSION_INFOW = std::ptr::null_mut();
    let mut count = 0u32;
    // SAFETY: this server (a null handle), and out pointers that outlive the call.
    if unsafe { WTSEnumerateSessionsW(std::ptr::null_mut(), 0, 1, &mut list, &mut count) } == 0 {
        return vec![format!(
            "listing the signed-in sessions: {}",
            io::Error::last_os_error()
        )];
    }
    // SAFETY: Windows returned `count` entries at `list`, freed below.
    let ids: Vec<u32> = unsafe { std::slice::from_raw_parts(list, count as usize) }
        .iter()
        .filter(|info| [WTSActive, WTSConnected, WTSDisconnected].contains(&info.State))
        .map(|info| info.SessionId)
        .collect();
    // SAFETY: the list WTSEnumerateSessionsW allocated, freed once and not used after.
    unsafe { WTSFreeMemory(list.cast()) };
    let mut problems = Vec::new();
    for id in ids {
        let mut token: HANDLE = std::ptr::null_mut();
        // SAFETY: an out pointer that outlives the call. A session with no one signed in to
        // it has no token, and nothing is started there.
        if unsafe { WTSQueryUserToken(id, &mut token) } == 0 {
            continue;
        }
        let token = OwnedHandle(token);
        if let Err(error) = run_in_session(&token, program) {
            problems.push(format!(
                "starting {} in session {id}: {error}",
                program.display()
            ));
        }
    }
    problems
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Runs `program` in the session `token` belongs to, as its user, with the user's environment,
/// and lets it go.
fn run_in_session(token: &OwnedHandle, program: &Path) -> io::Result<()> {
    start_in_session(token, program, "").map(drop)
}

/// Starts `program` with `arguments` as the user with SID `sid`, in their active session (or
/// another they are signed in to), and returns the process. Not SYSTEM, as `dsa-hostd serve`
/// run by hand is, it can start a program only as its own user.
pub(crate) fn start_as_user(
    sid: &str,
    program: &Path,
    arguments: &str,
) -> Result<OwnedHandle, String> {
    let sessions = match sessions_of(sid) {
        Ok(sessions) => sessions,
        Err(_) if current_user_sid().is_ok_and(|own| own == sid) => {
            return start_own(program, arguments)
                .map_err(|error| format!("could not run {}: {error}", program.display()));
        }
        Err(error) => {
            return Err(format!(
                "this service may not start programs in another user's session ({error}); run \
                 it as the installed service"
            ))
        }
    };
    let Some(session) = sessions
        .iter()
        .find(|session| session.active)
        .or(sessions.first())
    else {
        return Err("you have no signed-in Windows session on this computer".to_string());
    };
    start_in_session(&session.token, program, arguments)
        .map_err(|error| format!("could not run {}: {error}", program.display()))
}

/// Starts `program` with `arguments` as this process's own user, and returns the process.
fn start_own(program: &Path, arguments: &str) -> io::Result<OwnedHandle> {
    use windows_sys::Win32::System::Threading::CreateProcessW;
    let application = wide(&program.to_string_lossy());
    let mut command_line = wide(&format!("\"{}\" {arguments}", program.display()));
    // Started in the background, so the pointer does not turn busy while it starts.
    let startup = crate::background_process::startup_info();
    // SAFETY: a plain structure, zero is its documented initial state.
    let mut process: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: NUL-terminated strings that outlive the call and a writable command line.
    let created = unsafe {
        CreateProcessW(
            application.as_ptr(),
            command_line.as_mut_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            0,
            0,
            std::ptr::null(),
            std::ptr::null(),
            &startup,
            &mut process,
        )
    };
    if created == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the thread handle CreateProcessW returned, closed once.
    unsafe { CloseHandle(process.hThread) };
    Ok(OwnedHandle(process.hProcess))
}

/// Starts `program` with `arguments` in the session `token` belongs to, as its user, with the
/// user's environment, and returns the process.
fn start_in_session(
    token: &OwnedHandle,
    program: &Path,
    arguments: &str,
) -> io::Result<OwnedHandle> {
    let application = wide(&program.to_string_lossy());
    let mut command_line = if arguments.is_empty() {
        wide(&format!("\"{}\"", program.display()))
    } else {
        wide(&format!("\"{}\" {arguments}", program.display()))
    };
    let folder = program.parent().map(|dir| wide(&dir.to_string_lossy()));
    let mut desktop = wide("winsta0\\default");
    let mut environment = std::ptr::null_mut();
    // SAFETY: an out pointer and a valid token. The block is destroyed below.
    if unsafe { CreateEnvironmentBlock(&mut environment, token.0, 0) } == 0 {
        return Err(io::Error::last_os_error());
    }
    // Started in the background, so the pointer does not turn busy in the user's session
    // while it starts.
    let mut startup = crate::background_process::startup_info();
    startup.lpDesktop = desktop.as_mut_ptr();
    let mut process: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: NUL-terminated strings that outlive the call, a writable command line, and an
    // environment block of the kind the flag says. No handle is inherited.
    let created = unsafe {
        CreateProcessAsUserW(
            token.0,
            application.as_ptr(),
            command_line.as_mut_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            0,
            CREATE_UNICODE_ENVIRONMENT,
            environment,
            folder
                .as_ref()
                .map_or(std::ptr::null(), |folder| folder.as_ptr()),
            &startup,
            &mut process,
        )
    };
    let error = io::Error::last_os_error();
    // SAFETY: the block CreateEnvironmentBlock made, destroyed once.
    unsafe { DestroyEnvironmentBlock(environment) };
    if created == 0 {
        return Err(error);
    }
    // SAFETY: the thread handle CreateProcessAsUserW returned, closed once; the process
    // handle is the caller's.
    unsafe { CloseHandle(process.hThread) };
    Ok(OwnedHandle(process.hProcess))
}

/// The window manager of the user with SID `sid`.
pub struct UserWindowManager {
    sid: String,
    /// Says when the one that runs ends.
    followed: Followed,
    /// Says when somebody signs in, while the user has not.
    signs_in: Option<SignIns>,
}

impl UserWindowManager {
    pub fn new(sid: &str) -> UserWindowManager {
        UserWindowManager {
            sid: sid.to_string(),
            followed: Followed::default(),
            signs_in: None,
        }
    }

    /// Whether this process runs as the user, as `dsa-hostd serve` by hand does.
    fn is_own_user(&self) -> bool {
        current_user_sid().is_ok_and(|own| own == self.sid)
    }

    /// Hears of the end of `started`, which holds the process until then.
    fn follow(&mut self, started: &OwnedHandle) {
        // SAFETY: a process that is open.
        self.followed.follow(unsafe { GetProcessId(started.0) });
    }

    fn program(&self) -> Result<PathBuf, String> {
        let service = std::env::current_exe().ok();
        window_manager_path(service.as_deref())
            .ok_or_else(|| "dsa-wm.exe is not installed; repair the installation".to_string())
    }
}

impl WindowManagerHost for UserWindowManager {
    fn running(&mut self) -> bool {
        let serves = |session: &u32| pipe_exists(&pipe_name(*session));
        let session = match sessions_of(&self.sid) {
            Ok(sessions) => sessions.iter().map(|session| session.id).find(serves),
            Err(_) => self.is_own_user().then(current_session).filter(serves),
        };
        let Some(session) = session else {
            return false;
        };
        self.signs_in = None;
        // Whoever signs in has one that this service did not start.
        if !self.followed.is_there() {
            match process_in(session, WINDOW_MANAGER_NAME) {
                Some(process) => self.followed.follow(process),
                None => eprintln!("window manager: its process in session {session} is not found"),
            }
        }
        true
    }

    fn tell(&mut self, changed: Changed) {
        self.followed.tell(changed);
    }

    fn start(&mut self) -> Result<(), NotStarted> {
        let program = self.program().map_err(NotStarted::Failed)?;
        let not_run = |error: io::Error| {
            NotStarted::Failed(format!("could not run {}: {error}", program.display()))
        };
        let sessions = match sessions_of(&self.sid) {
            Ok(sessions) => sessions,
            // Not SYSTEM: it can start a program only as itself.
            Err(_) if self.is_own_user() => {
                let started = start_own(&program, "").map_err(not_run)?;
                self.follow(&started);
                return Ok(());
            }
            Err(error) => {
                return Err(NotStarted::Failed(format!(
                    "this service may not start programs in another user's session ({error}); \
                     run it as the installed service"
                )))
            }
        };
        let Some(session) = sessions
            .iter()
            .find(|session| session.active)
            .or(sessions.first())
        else {
            if self.signs_in.is_none() {
                self.signs_in = Some(crate::scm::on_sign_in(self.followed.changed()));
            }
            return Err(NotStarted::NobodySignedIn(
                "you have no signed-in Windows session on this computer. Android waits until \
                 you sign in, or stop it with `dsa stop`"
                    .to_string(),
            ));
        };
        let started = start_in_session(&session.token, &program, "").map_err(not_run)?;
        self.follow(&started);
        Ok(())
    }
}

/// The process of the program with the file name `name` in the session `session`, if one runs there.
fn process_in(session: u32, name: &str) -> Option<u32> {
    // SAFETY: a list of the processes of this moment, which is closed below.
    let list = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if list == INVALID_HANDLE_VALUE {
        return None;
    }
    let list = OwnedHandle(list);
    // SAFETY: plain data, for which zero is a value.
    let mut one: PROCESSENTRY32W = unsafe { std::mem::zeroed() };
    one.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
    // SAFETY: a list that is open and a record that says its size.
    let mut more = unsafe { Process32FirstW(list.0, &mut one) } != 0;
    while more {
        let length = one.szExeFile.iter().position(|&unit| unit == 0);
        let file = String::from_utf16_lossy(&one.szExeFile[..length.unwrap_or(0)]);
        let mut its = 0u32;
        if file.eq_ignore_ascii_case(name)
            // SAFETY: writes the local.
            && unsafe { ProcessIdToSessionId(one.th32ProcessID, &mut its) } != 0
            && its == session
        {
            return Some(one.th32ProcessID);
        }
        // SAFETY: as above.
        more = unsafe { Process32NextW(list.0, &mut one) } != 0;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fr3_the_window_manager_of_a_session_is_found_by_its_program() {
        let own = std::env::current_exe().unwrap();
        let name = own.file_name().unwrap().to_string_lossy().into_owned();
        assert!(process_in(current_session(), &name).is_some());
        assert_eq!(process_in(current_session(), "no such program.exe"), None);
    }
}
