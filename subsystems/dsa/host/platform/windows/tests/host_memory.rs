//! Which host processes belong to a user's Android, for `dsa memory` and the service's log.

use dsa_host_core::memory::HostRole;
use dsa_host_windows::host_memory::{role_of, select, ProcessInfo};

const USER: &str = "S-1-5-21-1000-2000-3000-1001";
const OTHER_USER: &str = "S-1-5-21-1000-2000-3000-1002";
const KERNEL: &str = r"C:\Program Files\DSA\dsa-kernel.exe";
const GUEST_PROCESS: &str = r"C:\Program Files\DSA\dsa-process.exe";
const WINDOW_MANAGER: &str = r"C:\Program Files\DSA\dsa-wm.exe";
const TEMPLATE: &str = r"C:\Program Files\DSA\dsa-app-window.exe";
const CLOCK: &str = r"D:\Desktop\apps\S-1-5-21-1000-2000-3000-1001\com.example.clock\Clock.exe";
const CLOCK_PROCESS: &str =
    r"D:\Desktop\apps\S-1-5-21-1000-2000-3000-1001\com.example.clock\process\Clock.exe";
const CLOCK_GROUP: &str =
    r"D:\Desktop\apps\S-1-5-21-1000-2000-3000-1001\com.example.clock\group\Clock.exe";
const SETTINGS: &str =
    r"D:\Desktop\apps\S-1-5-21-1000-2000-3000-1001\com.example.settings\Settings.exe";
const EXPLORER: &str = r"C:\Windows\explorer.exe";

fn process(pid: u32, image: &str, account: &str, mib: u64) -> ProcessInfo {
    ProcessInfo {
        pid,
        image: image.into(),
        account: account.into(),
        working_set_kb: mib * 1024,
        private_kb: mib * 512,
        private_working_set_kb: Some(mib * 256),
    }
}

#[test]
fn nfr1_the_window_processes_are_the_users_own() {
    assert_eq!(
        role_of(&process(10, WINDOW_MANAGER, USER, 508), USER),
        Some(HostRole::WindowManager)
    );
    assert_eq!(
        role_of(&process(11, TEMPLATE, USER, 53), USER),
        Some(HostRole::AppWindow)
    );
    assert_eq!(
        role_of(&process(12, SETTINGS, USER, 53), USER),
        Some(HostRole::AppWindow)
    );
    assert_eq!(
        role_of(&process(13, WINDOW_MANAGER, OTHER_USER, 508), USER),
        None
    );
    assert_eq!(role_of(&process(14, EXPLORER, USER, 100), USER), None);
}

#[test]
fn fr37_an_apps_window_and_its_processes_are_told_apart_under_their_one_name() {
    let role = |image| role_of(&process(12, image, USER, 53), USER);
    assert_eq!(role(CLOCK), Some(HostRole::AppWindow));
    assert_eq!(role(CLOCK_PROCESS), Some(HostRole::GuestProcess));
    assert_eq!(role(CLOCK_GROUP), Some(HostRole::AppGroup));
    // An app whose own package is named as the folder of its processes is.
    let odd = r"C:\DSA\apps\S-1-5-21-1000-2000-3000-1001\process\Process.exe";
    assert_eq!(role(odd), None);
    // A program of somebody else's in a folder of such a name.
    assert_eq!(role(r"C:\Games\apps\chess\Chess.exe"), None);
    assert_eq!(role("Clock.exe"), None);
    assert_eq!(
        role_of(&process(12, CLOCK_PROCESS, OTHER_USER, 53), USER),
        None
    );
}

#[test]
fn nfr1_the_processes_are_listed_guest_first_then_window_manager_then_app_windows() {
    let processes = [
        process(30, CLOCK, USER, 53),
        process(20, WINDOW_MANAGER, USER, 508),
        process(12, SETTINGS, USER, 53),
        process(4, KERNEL, USER, 2444),
        process(9, EXPLORER, USER, 100),
    ];
    let found = select(&processes, USER);
    let order: Vec<(HostRole, u32)> = found.iter().map(|p| (p.role, p.pid)).collect();
    assert_eq!(
        order,
        [
            (HostRole::Kernel, 4),
            (HostRole::WindowManager, 20),
            (HostRole::AppWindow, 12),
            (HostRole::AppWindow, 30),
        ]
    );
    assert_eq!(found[0].working_set_kb, 2444 * 1024);
}

#[test]
fn nfr5_the_renderers_memory_shows_under_its_own_process() {
    const RENDERER: &str = r"C:\Program Files\DSA\dsa-gfx.exe";
    assert_eq!(
        role_of(&process(21, RENDERER, USER, 310), USER),
        Some(HostRole::Renderer)
    );
    // Another user's renderer is not this user's.
    assert_eq!(role_of(&process(22, RENDERER, OTHER_USER, 310), USER), None);
    let processes = [
        process(30, CLOCK, USER, 53),
        process(21, RENDERER, USER, 310),
        process(20, WINDOW_MANAGER, USER, 40),
    ];
    let order: Vec<(HostRole, u32)> = select(&processes, USER)
        .iter()
        .map(|p| (p.role, p.pid))
        .collect();
    assert_eq!(
        order,
        [
            (HostRole::WindowManager, 20),
            (HostRole::Renderer, 21),
            (HostRole::AppWindow, 30),
        ]
    );
}

#[test]
fn nfr1_dsa_memory_lists_the_settings_app_and_the_service() {
    const SETTINGS_APP: &str = r"C:\Program Files\DSA\settings\DsaSettings.exe";
    const SERVICE: &str = r"C:\Program Files\DSA\dsa-hostd.exe";
    // The service runs as SYSTEM, once for the machine, and is listed for every user.
    let service = process(2, SERVICE, "S-1-5-18", 31);
    assert_eq!(role_of(&service, USER), Some(HostRole::Service));
    assert_eq!(role_of(&service, OTHER_USER), Some(HostRole::Service));
    // The settings app is the user's own.
    assert_eq!(
        role_of(&process(40, SETTINGS_APP, USER, 324), USER),
        Some(HostRole::Settings)
    );
    assert_eq!(
        role_of(&process(41, SETTINGS_APP, OTHER_USER, 324), USER),
        None
    );
    let processes = [
        service,
        process(40, SETTINGS_APP, USER, 324),
        process(30, CLOCK, USER, 53),
        process(4, KERNEL, USER, 2278),
    ];
    let order: Vec<HostRole> = select(&processes, USER).iter().map(|p| p.role).collect();
    assert_eq!(
        order,
        [
            HostRole::Kernel,
            HostRole::AppWindow,
            HostRole::Settings,
            HostRole::Service
        ]
    );
}

#[test]
fn nfr1_each_process_reports_its_private_working_set() {
    let mut settings = process(40, r"C:\Program Files\DSA\DsaSettings.exe", USER, 324);
    settings.private_working_set_kb = Some(250 * 1024);
    let mut older = process(41, WINDOW_MANAGER, USER, 111);
    older.private_working_set_kb = None;
    let found = select(&[settings, older], USER);
    assert_eq!(found[0].role, HostRole::WindowManager);
    assert_eq!(found[0].private_working_set_kb, None);
    assert_eq!(found[1].private_working_set_kb, Some(250 * 1024));
}

#[test]
fn nfr1_the_guests_memory_is_its_kernels_process_and_each_of_its_processes() {
    assert_eq!(
        role_of(&process(4, KERNEL, USER, 60), USER),
        Some(HostRole::Kernel)
    );
    assert_eq!(
        role_of(&process(5, GUEST_PROCESS, USER, 45), USER),
        Some(HostRole::GuestProcess)
    );
    // Another user's Android is not this user's.
    assert_eq!(role_of(&process(6, KERNEL, OTHER_USER, 60), USER), None);
    assert_eq!(
        role_of(&process(7, GUEST_PROCESS, OTHER_USER, 45), USER),
        None
    );
    let found = select(
        &[
            process(20, WINDOW_MANAGER, USER, 40),
            process(5, GUEST_PROCESS, USER, 45),
            process(4, KERNEL, USER, 60),
        ],
        USER,
    );
    let order: Vec<(HostRole, u32)> = found.iter().map(|p| (p.role, p.pid)).collect();
    assert_eq!(
        order,
        [
            (HostRole::Kernel, 4),
            (HostRole::GuestProcess, 5),
            (HostRole::WindowManager, 20),
        ]
    );
}

#[cfg(windows)]
#[test]
fn nfr1_windows_says_what_each_process_has_alone_and_leaves_what_is_shared_to_the_kernel() {
    use dsa_host_core::memory::HostMemory;
    use dsa_host_windows::host_memory::WindowsHostMemory;
    // No account has this name, so only the service is there, if one runs.
    let (processes, shared) = WindowsHostMemory.measure(OTHER_USER, None);
    assert!(processes.iter().all(|p| p.role == HostRole::Service));
    assert!(processes.iter().all(|p| p.alone_kb() <= p.working_set_kb));
    assert_eq!(shared, None, "the kernel says what is shared");
}
