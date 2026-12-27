//! The host's memory for each user's Android: its kernel's process, the processes of its apps
//! and the user's window processes, as Task Manager counts them.
//!
//! - The guest: Android's kernel (`dsa-kernel.exe`) and each of its processes
//!   (`dsa-process.exe`, an app's under the app's own name) are programs of this host, run as the
//!   user whose Android it is. They hold the guest's memory as their own.
//! - The window manager (`dsa-wm.exe`), the graphics renderer it starts (`dsa-gfx.exe`, which
//!   holds the guest's GPU resources) and the app window hosts (`dsa-app-window.exe`, an app's
//!   under the app's own name) run in the user's session, under the user's own account, and so
//!   does the settings app (`DsaSettings.exe`) while it is open.
//! - What an app's windows and processes are children of (`dsa-app.exe`, under the app's own name)
//!   runs while the app has either ([`crate::app_programs::groups`]).
//! - The programs of an app are in its folder of DSA's ([`crate::app_programs`]), and that place
//!   tells them apart, as their names are the app's.
//! - The service (`dsa-hostd.exe`) runs once for the machine, as SYSTEM, and is listed for
//!   every user.
//!
//! The service runs as SYSTEM, which may open every one of them for a memory query. The
//! rules that pick the processes are plain functions, tested on every platform; reading the
//! processes is Windows only.
//!
//! Of each process Windows is asked for its counters, which costs one call, and of those that are
//! reported where the pages are that they do not hold ([`dsx_memory::elsewhere`]). The private working set is what the process has alone. A shared page is in the
//! working set of every process that has it, and Windows does not say which page it is, so what
//! the processes share is not counted here: the guest's kernel says it, each page once
//! (`dsa_host_core::memory::breakdown`).

use dsa_host_core::memory::{HostProcessMemory, HostRole};
#[cfg(windows)]
use dsa_protocol::host_api::types::GuestProcess;

use crate::host_config::{GROUP_PROGRAM, GUEST_PROGRAM, KERNEL_PROGRAM};
use crate::installer_actions::{GROUP_FOLDER, PROCESS_FOLDER};

/// The window manager's program file.
pub const WINDOW_MANAGER_EXE: &str = "dsa-wm.exe";
/// The graphics renderer's program file, which the window manager starts.
pub const RENDERER_EXE: &str = "dsa-gfx.exe";
/// The app window host as installed; each app runs it under the app's own name.
pub const APP_WINDOW_EXE: &str = "dsa-app-window.exe";
/// The settings app's program file.
pub const SETTINGS_EXE: &str = "DsaSettings.exe";
/// The service's program file.
pub const SERVICE_EXE: &str = "dsa-hostd.exe";

/// One process as the system lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessInfo {
    pub pid: u32,
    /// Its program file's full path, or its file name when the path cannot be read.
    pub image: String,
    /// Its account's SID (`S-1-...`).
    pub account: String,
    pub working_set_kb: u64,
    pub private_kb: u64,
    /// The private working set (Task Manager's "Memory" column), `None` where Windows does
    /// not count it (before Windows 10 1809).
    pub private_working_set_kb: Option<u64>,
}

fn file_name(image: &str) -> &str {
    image.rsplit(['\\', '/']).next().unwrap_or(image)
}

/// What `process` does for the Android of the user `user_sid`. `None` for any other process,
/// and for another user's.
pub fn role_of(process: &ProcessInfo, user_sid: &str) -> Option<HostRole> {
    let name = file_name(&process.image);
    // One service for the machine, whoever asks.
    if name.eq_ignore_ascii_case(SERVICE_EXE) {
        return Some(HostRole::Service);
    }
    if !process.account.eq_ignore_ascii_case(user_sid) {
        return None;
    }
    if name.eq_ignore_ascii_case(KERNEL_PROGRAM) {
        return Some(HostRole::Kernel);
    }
    if name.eq_ignore_ascii_case(GUEST_PROGRAM) {
        return Some(HostRole::GuestProcess);
    }
    if name.eq_ignore_ascii_case(GROUP_PROGRAM) {
        return Some(HostRole::AppGroup);
    }
    if name.eq_ignore_ascii_case(WINDOW_MANAGER_EXE) {
        return Some(HostRole::WindowManager);
    }
    if name.eq_ignore_ascii_case(RENDERER_EXE) {
        return Some(HostRole::Renderer);
    }
    if name.eq_ignore_ascii_case(SETTINGS_EXE) {
        return Some(HostRole::Settings);
    }
    if name.eq_ignore_ascii_case(APP_WINDOW_EXE) {
        return Some(HostRole::AppWindow);
    }
    // `apps\<user>\<package>\<App>.exe`, or `...\process\<App>.exe` or `...\group\<App>.exe`.
    let mut above = process.image.rsplit(['\\', '/']).skip(1).peekable();
    let is = |part: Option<&str>, name: &str| part.is_some_and(|it| it.eq_ignore_ascii_case(name));
    let role = [
        (PROCESS_FOLDER, HostRole::GuestProcess),
        (GROUP_FOLDER, HostRole::AppGroup),
    ]
    .into_iter()
    .find(|(folder, _)| (above.next_if(|part| part.eq_ignore_ascii_case(folder))).is_some())
    .map_or(HostRole::AppWindow, |(_, role)| role);
    let apps = crate::installer_actions::APP_PROGRAMS_FOLDER;
    (is(above.nth(1), user_sid) && is(above.next(), apps)).then_some(role)
}

/// The processes of the user's Android among `processes`: the guest's first (its kernel and its
/// processes), then the window manager, the graphics renderer, the app windows and what
/// groups them, the settings app and the service.
pub fn select(processes: &[ProcessInfo], user_sid: &str) -> Vec<HostProcessMemory> {
    let mut found: Vec<HostProcessMemory> = processes
        .iter()
        .filter_map(|p| {
            Some(HostProcessMemory {
                role: role_of(p, user_sid)?,
                pid: p.pid,
                working_set_kb: p.working_set_kb,
                private_kb: p.private_kb,
                private_working_set_kb: p.private_working_set_kb.map(|kb| kb.min(p.working_set_kb)),
                elsewhere: None,
            })
        })
        .collect();
    found.sort_by_key(|p| (p.role.rank(), p.pid));
    found
}

/// Measures the processes of each user's Android from the system's process list.
#[cfg(windows)]
pub struct WindowsHostMemory;

#[cfg(windows)]
impl dsa_host_core::memory::HostMemory for WindowsHostMemory {
    fn measure(
        &self,
        user: &str,
        _guest: Option<&str>,
    ) -> (
        Vec<HostProcessMemory>,
        Option<dsa_host_core::memory::breakdown::Shared>,
    ) {
        match system::processes() {
            Ok(list) => {
                let mut selected = select(&list, user);
                for process in &mut selected {
                    process.elsewhere = system::elsewhere(process.pid);
                }
                (selected, None)
            }
            Err(error) => {
                eprintln!("memory: cannot list the host's processes: {error}");
                (Vec::new(), None)
            }
        }
    }

    /// The kernel's process numbers Android's processes as Windows does: it starts each itself,
    /// and Windows has one numbering for all.
    fn number_as_host(&self, _: &[HostProcessMemory], _: &mut Vec<GuestProcess>) {}
}

#[cfg(windows)]
mod system {
    use std::io;

    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Security::TOKEN_QUERY;
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };
    use windows_sys::Win32::System::ProcessStatus::{
        K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX,
        PROCESS_MEMORY_COUNTERS_EX2,
    };
    use windows_sys::Win32::System::Threading::{
        OpenProcess, OpenProcessToken, QueryFullProcessImageNameW, PROCESS_NAME_WIN32,
        PROCESS_QUERY_INFORMATION, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_VM_READ,
    };

    use dsa_host_core::memory::Elsewhere;

    use super::{file_name, ProcessInfo};
    use crate::pipe::{token_user_sid, OwnedHandle};

    /// The access a memory query needs. A protected process may grant only the first part,
    /// which is tried next.
    const ACCESS: u32 = PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_VM_READ;

    fn wide_to_string(wide: &[u16]) -> String {
        let len = wide.iter().position(|&c| c == 0).unwrap_or(wide.len());
        String::from_utf16_lossy(&wide[..len])
    }

    /// Whether a process of this file name may be one this module reports: a program (an app's
    /// window host has the app's name). Anything else is passed over without being opened.
    fn interesting(name: &str) -> bool {
        name.to_ascii_lowercase().ends_with(".exe")
    }

    /// `None` for a process that ended meanwhile, which has no memory any more.
    fn measure(pid: u32, exe: &str) -> Option<ProcessInfo> {
        // SAFETY: opening a process by ID for queries only; closed by OwnedHandle.
        let mut handle: HANDLE = unsafe { OpenProcess(ACCESS, 0, pid) };
        if handle.is_null() {
            // SAFETY: as above.
            handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        }
        if handle.is_null() {
            return None;
        }
        let process = OwnedHandle(handle);
        let mut path = [0u16; 1024];
        let mut path_len = path.len() as u32;
        // SAFETY: a valid buffer of the size given.
        let named = unsafe {
            QueryFullProcessImageNameW(
                process.0,
                PROCESS_NAME_WIN32,
                path.as_mut_ptr(),
                &mut path_len,
            )
        };
        let image = if named != 0 {
            String::from_utf16_lossy(&path[..path_len as usize])
        } else {
            exe.to_string()
        };
        let mut token: HANDLE = std::ptr::null_mut();
        // SAFETY: the process's token, opened for query only.
        let opened = unsafe { OpenProcessToken(process.0, TOKEN_QUERY, &mut token) } != 0;
        let account = if opened {
            token_user_sid(&OwnedHandle(token)).unwrap_or_default()
        } else {
            String::new()
        };
        let (working_set, private, private_working_set) = counters(&process)?;
        Some(ProcessInfo {
            pid,
            image,
            account,
            working_set_kb: working_set / 1024,
            private_kb: private / 1024,
            private_working_set_kb: private_working_set.map(|own| own / 1024),
        })
    }

    /// Where the memory of the process is that it has of its own and does not hold. `None` when
    /// Windows does not say, or not to this program.
    pub fn elsewhere(pid: u32) -> Option<Elsewhere> {
        // SAFETY: opening a process by ID for queries only; closed by OwnedHandle.
        let handle: HANDLE =
            unsafe { OpenProcess(PROCESS_QUERY_INFORMATION | PROCESS_VM_READ, 0, pid) };
        if handle.is_null() {
            return None;
        }
        let process = OwnedHandle(handle);
        // SAFETY: the handle is there until the end of this function.
        let borrowed = unsafe { std::os::windows::io::BorrowedHandle::borrow_raw(process.0) };
        let found = dsx_memory::elsewhere::elsewhere(borrowed)?;
        Some(Elsewhere {
            moved_kb: found.moved >> 10,
            unheld_kb: found.unheld >> 10,
        })
    }

    /// The working set, the private commit and, where Windows counts it (Windows 10 1809
    /// and later), the private working set of the process, in bytes.
    fn counters(process: &OwnedHandle) -> Option<(u64, u64, Option<u64>)> {
        let mut counters = PROCESS_MEMORY_COUNTERS_EX2 {
            cb: std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX2>() as u32,
            ..Default::default()
        };
        let counters_ptr = std::ptr::addr_of_mut!(counters).cast::<PROCESS_MEMORY_COUNTERS>();
        // SAFETY: the counters' size is passed with them.
        if unsafe { K32GetProcessMemoryInfo(process.0, counters_ptr, counters.cb) } != 0 {
            return Some((
                counters.WorkingSetSize as u64,
                counters.PrivateUsage as u64,
                Some(counters.PrivateWorkingSetSize as u64),
            ));
        }
        // SAFETY: plain counters, zero until filled.
        let mut counters: PROCESS_MEMORY_COUNTERS_EX = unsafe { std::mem::zeroed() };
        counters.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
        let counters_ptr = std::ptr::addr_of_mut!(counters).cast::<PROCESS_MEMORY_COUNTERS>();
        // SAFETY: the counters' size is passed with them.
        if unsafe { K32GetProcessMemoryInfo(process.0, counters_ptr, counters.cb) } == 0 {
            return None;
        }
        Some((
            counters.WorkingSetSize as u64,
            counters.PrivateUsage as u64,
            None,
        ))
    }

    /// Every process that may be one of a user's Android, measured.
    pub fn processes() -> io::Result<Vec<ProcessInfo>> {
        // SAFETY: a process snapshot, closed below.
        let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
        if snapshot == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        let mut found = Vec::new();
        // SAFETY: plain data, zero until filled; its size is set as the API needs.
        let mut entry: PROCESSENTRY32W = unsafe { std::mem::zeroed() };
        entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        // SAFETY: a valid snapshot and entry.
        let mut more = unsafe { Process32FirstW(snapshot, &mut entry) } != 0;
        while more {
            let exe = wide_to_string(&entry.szExeFile);
            if interesting(file_name(&exe)) {
                if let Some(info) = measure(entry.th32ProcessID, &exe) {
                    found.push(info);
                }
            }
            // SAFETY: as above.
            more = unsafe { Process32NextW(snapshot, &mut entry) } != 0;
        }
        // SAFETY: the snapshot handle, closed once.
        unsafe { CloseHandle(snapshot) };
        Ok(found)
    }
}
