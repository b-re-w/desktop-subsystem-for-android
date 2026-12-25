//! The desktop's monitors as the core's [`DesktopMonitor`]s, for choosing the monitor an app's
//! window opens on ([`crate::compositor::window_monitor`]).
//!
//! A monitor is named by its device interface path (`\\?\DISPLAY#GSM5B09#...#{e6f07b5f-...}`),
//! which names the same monitor on the same port whatever order Windows lists the monitors in
//! and across sign-ins. Two monitors of the same model and size have different paths. A
//! monitor whose path cannot be read is named by its display device (`\\.\DISPLAY2`), which
//! stays while the monitors are not plugged in again elsewhere.

use crate::compositor::window_monitor::{opening_monitor, Area, DesktopMonitor};
use std::cell::Cell;
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, TRUE, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    EnumDisplayDevicesW, EnumDisplayMonitors, EnumDisplaySettingsW, GetMonitorInfoW,
    MonitorFromRect, MonitorFromWindow, DEVMODEW, DISPLAY_DEVICEW, ENUM_CURRENT_SETTINGS, HDC,
    HMONITOR, MONITORINFO, MONITORINFOEXW, MONITOR_DEFAULTTONEAREST,
};
use windows_sys::Win32::UI::HiDpi::{
    GetDpiForMonitor, SetThreadDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
    MDT_EFFECTIVE_DPI,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetWindowPlacement, IsIconic, EDD_GET_DEVICE_INTERFACE_NAME, MONITORINFOF_PRIMARY,
    WINDOWPLACEMENT, WM_DISPLAYCHANGE,
};

/// The text of a NUL-terminated UTF-16 buffer.
fn text_of(buffer: &[u16]) -> String {
    let end = buffer.iter().position(|c| *c == 0).unwrap_or(buffer.len());
    String::from_utf16_lossy(&buffer[..end])
}

/// A monitor with the whole of its screen, for a guest whose apps are told of the monitors.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MonitorScreen {
    pub monitor: DesktopMonitor,
    pub area: Area,
    /// How often it draws, in thousandths of a hertz; 0 when Windows does not say.
    pub refresh_mhz: u32,
}

/// `monitor` as the core describes it. Called on a thread that is per-monitor aware, so the
/// work area is in physical pixels and the DPI the monitor's own.
unsafe fn describe(monitor: HMONITOR) -> Option<DesktopMonitor> {
    describe_screen(monitor).map(|screen| screen.monitor)
}

unsafe fn describe_screen(monitor: HMONITOR) -> Option<MonitorScreen> {
    let mut info: MONITORINFOEXW = std::mem::zeroed();
    info.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
    if GetMonitorInfoW(
        monitor,
        &mut info as *mut MONITORINFOEXW as *mut MONITORINFO,
    ) == 0
    {
        return None;
    }
    let device = text_of(&info.szDevice);
    let mut display: DISPLAY_DEVICEW = std::mem::zeroed();
    display.cb = std::mem::size_of::<DISPLAY_DEVICEW>() as u32;
    let path = (EnumDisplayDevicesW(
        info.szDevice.as_ptr(),
        0,
        &mut display,
        EDD_GET_DEVICE_INTERFACE_NAME,
    ) != 0)
        .then(|| text_of(&display.DeviceID))
        .filter(|path| !path.is_empty());
    let (mut x, mut y) = (0u32, 0u32);
    let dpi = if GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut x, &mut y) == 0 && x > 0 {
        x
    } else {
        96
    };
    let mut mode: DEVMODEW = std::mem::zeroed();
    mode.dmSize = std::mem::size_of::<DEVMODEW>() as u16;
    let read = EnumDisplaySettingsW(info.szDevice.as_ptr(), ENUM_CURRENT_SETTINGS, &mut mode) != 0;
    // 1 is the hardware's own rate, whatever that is.
    let refresh_mhz = if read && mode.dmDisplayFrequency > 1 {
        mode.dmDisplayFrequency.saturating_mul(1000)
    } else {
        0
    };
    let area = |at: RECT| (at.left, at.top, at.right, at.bottom);
    Some(MonitorScreen {
        monitor: DesktopMonitor {
            id: path.unwrap_or(device),
            dpi,
            main: info.monitorInfo.dwFlags & MONITORINFOF_PRIMARY != 0,
            work: area(info.monitorInfo.rcWork),
        },
        area: area(info.monitorInfo.rcMonitor),
        refresh_mhz,
    })
}

unsafe extern "system" fn add_monitor(
    monitor: HMONITOR,
    _: HDC,
    _: *mut RECT,
    list: LPARAM,
) -> windows_sys::core::BOOL {
    let list = &mut *(list as *mut Vec<MonitorScreen>);
    if let Some(described) = describe_screen(monitor) {
        list.push(described);
    }
    TRUE
}

/// The monitors of this session, in the order Windows lists them.
pub fn desktop_monitors() -> Vec<DesktopMonitor> {
    let screens = desktop_screens().into_iter();
    screens.map(|screen| screen.monitor).collect()
}

/// [`desktop_monitors`], each with the whole of its screen.
pub fn desktop_screens() -> Vec<MonitorScreen> {
    let mut monitors: Vec<MonitorScreen> = Vec::new();
    // SAFETY: the callback only runs during the call, while `monitors` lives. A thread that is
    // not per-monitor aware would see every monitor at 96 DPI.
    unsafe {
        let previous = SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        EnumDisplayMonitors(
            std::ptr::null_mut(),
            std::ptr::null(),
            Some(add_monitor),
            &mut monitors as *mut Vec<MonitorScreen> as LPARAM,
        );
        SetThreadDpiAwarenessContext(previous);
    }
    monitors
}

/// The monitor the window `window` (its handle) is on: the one with most of it, or for a minimized window the
/// one it is restored onto.
pub fn monitor_of_window(window: isize) -> Option<DesktopMonitor> {
    let hwnd = window as HWND;
    // SAFETY: plain calls on a window handle; a stale one only fails. The placement and the
    // rectangle are locals.
    unsafe {
        let previous = SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let monitor = if IsIconic(hwnd) != 0 {
            let mut placement: WINDOWPLACEMENT = std::mem::zeroed();
            placement.length = std::mem::size_of::<WINDOWPLACEMENT>() as u32;
            if GetWindowPlacement(hwnd, &mut placement) != 0 {
                MonitorFromRect(&placement.rcNormalPosition, MONITOR_DEFAULTTONEAREST)
            } else {
                MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST)
            }
        } else {
            MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST)
        };
        let described = (!monitor.is_null()).then(|| describe(monitor)).flatten();
        SetThreadDpiAwarenessContext(previous);
        described
    }
}

/// The monitor an app's next window opens on, from the monitors the desktop has now: the one
/// the app's last window closed on (`last`, by ID) while it is connected, else the main one.
pub fn opening_monitor_now(last: Option<&str>) -> Option<DesktopMonitor> {
    opening_monitor(last, &desktop_monitors()).cloned()
}

thread_local! {
    /// What the program of this thread's hidden windows does with a message they hear.
    static HEARD: Cell<Option<Heard>> = const { Cell::new(None) };
    /// Set by a display change: the hidden windows are put on the monitors there are now.
    static PLACE_AGAIN: Cell<bool> = const { Cell::new(false) };
}

/// What a program does with a message its hidden windows hear ([`MonitorWindows`]), before the
/// system's own handling: the message and its first parameter.
pub type Heard = fn(u32, WPARAM);

/// Whether a message a hidden window hears says the monitors may have changed, so they are
/// read and recorded again then and never otherwise: `WM_DISPLAYCHANGE` (a monitor came, went,
/// or changed its mode or refresh rate), `WM_DPICHANGED` (the scale of the monitor the window
/// sits on changed: there is one hidden window on each monitor, since Windows sends it only to
/// the windows on the monitor whose scale changed), and `WM_SETTINGCHANGE` for the work area
/// (the taskbar moved or changed size).
pub fn monitors_may_have_changed(message: u32, wparam: WPARAM) -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        SPI_SETWORKAREA, WM_DISPLAYCHANGE, WM_DPICHANGED, WM_SETTINGCHANGE,
    };
    match message {
        WM_DISPLAYCHANGE | WM_DPICHANGED => true,
        WM_SETTINGCHANGE => wparam == SPI_SETWORKAREA as WPARAM,
        _ => false,
    }
}

unsafe extern "system" fn window_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if message == WM_DISPLAYCHANGE {
        // Monitors may have come or gone: one hidden window for each, put in place once the
        // messages are answered.
        PLACE_AGAIN.with(|again| again.set(true));
    }
    if let Some(heard) = HEARD.with(Cell::get) {
        heard(message, wparam);
    }
    windows_sys::Win32::UI::WindowsAndMessaging::DefWindowProcW(hwnd, message, wparam, lparam)
}

/// A hidden top-level window of this thread at (`x`, `y`) on the desktop, which hears the
/// broadcasts every top-level window hears and, being per-monitor aware, the change of scale
/// of the monitor it sits on. Null when it could not be made.
fn hidden_window(class: &str, x: i32, y: i32) -> HWND {
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::HiDpi::{
        SetThreadDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, RegisterClassExW, WNDCLASSEXW, WS_EX_TOOLWINDOW, WS_OVERLAPPED,
    };
    let class: Vec<u16> = class.encode_utf16().chain(std::iter::once(0)).collect();
    // SAFETY: this module's handle, a class whose procedure lives as long as the program, and
    // a hidden window of this thread, destroyed by its owner. The window is made per-monitor
    // aware, the only kind Windows tells of a change of scale (WM_DPICHANGED); a window keeps
    // the awareness it was made with, and the thread goes back to its own after.
    unsafe {
        let previous = SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let instance = GetModuleHandleW(std::ptr::null());
        let mut description: WNDCLASSEXW = std::mem::zeroed();
        description.cbSize = std::mem::size_of::<WNDCLASSEXW>() as u32;
        description.lpfnWndProc = Some(window_proc);
        description.hInstance = instance;
        description.lpszClassName = class.as_ptr();
        // A second registration fails harmlessly: the class is the same.
        RegisterClassExW(&description);
        // A top-level window, never shown: message-only windows hear no broadcasts.
        let window = CreateWindowExW(
            WS_EX_TOOLWINDOW,
            class.as_ptr(),
            class.as_ptr(),
            WS_OVERLAPPED,
            x,
            y,
            0,
            0,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            instance,
            std::ptr::null(),
        );
        if !previous.is_null() {
            SetThreadDpiAwarenessContext(previous);
        }
        window
    }
}

fn destroy(window: HWND) {
    // SAFETY: a window this thread made.
    unsafe { windows_sys::Win32::UI::WindowsAndMessaging::DestroyWindow(window) };
}

/// The hidden windows of a program that follows the monitors: one on each, so a change of any
/// monitor's scale reaches one of them as `WM_DPICHANGED`. They belong to the thread that made
/// them, which answers its messages and calls [`follow_monitors`](MonitorWindows::follow_monitors)
/// after.
pub struct MonitorWindows {
    class: &'static str,
    /// On the main monitor. It stays while the program does.
    main: HWND,
    /// One on each monitor but the main one.
    on_monitors: Vec<HWND>,
}

impl MonitorWindows {
    /// Makes the windows, of the window class `class`. `heard` is called with every message
    /// they hear ([`monitors_may_have_changed`] tells those about the monitors). `None` when
    /// they could not be made.
    pub fn open(class: &'static str, heard: Heard) -> Option<MonitorWindows> {
        HEARD.with(|slot| slot.set(Some(heard)));
        // On the main monitor, whose top left corner is the desktop's origin.
        let main = hidden_window(class, 0, 0);
        if main.is_null() {
            return None;
        }
        let mut windows = MonitorWindows {
            class,
            main,
            on_monitors: Vec::new(),
        };
        windows.place_on_monitors();
        Some(windows)
    }

    /// Once this thread's messages are answered: puts the windows on the monitors there are
    /// now, when a display change came since.
    pub fn follow_monitors(&mut self) {
        if PLACE_AGAIN.with(|again| again.replace(false)) {
            self.place_on_monitors();
        }
    }

    /// Puts one hidden window on each monitor but the main one, in place of those there were:
    /// at the top left corner of its work area, which is on that monitor alone. The main
    /// monitor has `main`.
    fn place_on_monitors(&mut self) {
        for window in self.on_monitors.drain(..) {
            destroy(window);
        }
        for monitor in desktop_monitors() {
            if monitor.main {
                continue;
            }
            let (left, top, _, _) = monitor.work;
            let window = hidden_window(self.class, left, top);
            if !window.is_null() {
                self.on_monitors.push(window);
            }
        }
    }
}

impl Drop for MonitorWindows {
    fn drop(&mut self) {
        for window in self.on_monitors.drain(..) {
            destroy(window);
        }
        destroy(self.main);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn l_fr4_a_monitor_is_the_same_one_with_and_without_its_whole_screen() {
        let screens = desktop_screens();
        let monitors: Vec<_> = screens.iter().map(|screen| &screen.monitor).collect();
        assert_eq!(monitors, desktop_monitors().iter().collect::<Vec<_>>());
        for screen in screens {
            let (area, work) = (screen.area, screen.monitor.work);
            assert!(area.0 <= work.0 && area.1 <= work.1, "{screen:?}");
            assert!(area.2 >= work.2 && area.3 >= work.3, "{screen:?}");
        }
    }

    #[test]
    fn fr4_a_display_change_puts_a_hidden_window_on_each_monitor_again_and_nothing_else_does() {
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            SPI_SETWORKAREA, WM_DISPLAYCHANGE, WM_DPICHANGED, WM_SETTINGCHANGE,
        };
        fn heard(message: u32, wparam: WPARAM) {
            // SAFETY: no window has this handle: the default handling does nothing.
            unsafe { window_proc(std::ptr::null_mut(), message, wparam, 0) };
        }
        PLACE_AGAIN.with(|again| again.set(false));
        // A change of a monitor's scale or of the work area keeps the monitors as they are.
        heard(WM_DPICHANGED, 0x0090_0090);
        heard(WM_SETTINGCHANGE, SPI_SETWORKAREA as WPARAM);
        assert!(!PLACE_AGAIN.with(Cell::get));
        // Monitors come and go only with a display change.
        heard(WM_DISPLAYCHANGE, 32);
        assert!(PLACE_AGAIN.with(|again| again.replace(false)));
    }
}
