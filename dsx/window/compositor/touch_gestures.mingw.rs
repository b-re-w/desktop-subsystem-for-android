//! Windows 11's three- and four-finger touch gestures, turned off while a task window is in
//! front.
//!
//! While those gestures are on (Settings, Bluetooth & devices, Touch), Windows holds every touch
//! contact back until it knows the contact is not one of its gestures, and keeps three or more
//! fingers from every app. No public API turns them off for one app's windows, so, while the
//! user's setting `touch_gestures_off` is on (the default), the window manager turns them off
//! for the user while one of their task windows is the active window, and puts the user's own
//! value back as soon as another window is. Other apps keep the gestures as the user set them.
//!
//! Settings changes them through `SystemParametersInfo` with an action that `winuser.h` does
//! not name: win32k keeps its per-user settings in one table, in the order of their actions,
//! and `TouchGestureSetting` sits where the pair `0x2030` (get) and `0x2031` (set) falls. The
//! Installer test workflow checks that pair on Windows 11 (build 26200 read 1 before and 0
//! after, and ten fingers then reached a task). Because the action is undocumented, a
//! Windows update may change it: a call that fails, or a value that does not read back, stops
//! the window manager from trying again, and the settings app shows why. Windows before build
//! 22000 (Windows 10, Server 2022) has no such gestures, and its actions in that range may mean
//! something else, so it is left alone.
//!
//! While the gestures are off, the user's value is kept in a file the subsystem names
//! ([`TouchGestureSetup::system`]). A window manager that ends without putting it back (a
//! crash, or the process being ended) leaves the file, and the next start puts the value back
//! before anything else.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::touch_gestures::TouchGesturesState;

use super::log::{note, CompositorLogger};

/// The first Windows build with three- and four-finger touch gestures: Windows 11.
pub const FIRST_BUILD: u32 = 22000;

/// How long the gestures stay off after a task window stops being the active window, for
/// another task window to become it. Moving from one task window to another then never turns
/// them on and off again in between.
pub const SETTLE: Duration = Duration::from_millis(150);

/// When the gestures' thread must wake if no task window changes first: the earlier of the
/// moment the gestures go back on (`back_at`) and the next try at a report the service has
/// not taken (`retry_at`). `None` when it waits for neither: the thread then sleeps until a
/// task window changes or the window manager ends.
pub fn wake_at(back_at: Option<Instant>, retry_at: Option<Instant>) -> Option<Instant> {
    match (back_at, retry_at) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    }
}

/// Reads and changes the user's touch gesture setting: 0 is off, anything else is the
/// user's value with the gestures on.
pub trait GestureSetting: Send {
    fn read(&mut self) -> Result<u32, String>;
    /// Sets `value`, and checks that it reads back.
    fn write(&mut self, value: u32) -> Result<(), String>;
}

/// Keeps the user's own value while the gestures are off, so a later start can put it back.
pub trait OriginalValue: Send {
    /// The value an earlier run kept and did not put back, if any.
    fn load(&self) -> Option<u32>;
    fn save(&self, value: u32) -> Result<(), String>;
    fn clear(&self) -> Result<(), String>;
}

/// The user's value kept in a file, as a decimal number.
pub struct OriginalFile(pub PathBuf);

impl OriginalValue for OriginalFile {
    fn load(&self) -> Option<u32> {
        std::fs::read_to_string(&self.0).ok()?.trim().parse().ok()
    }
    fn save(&self, value: u32) -> Result<(), String> {
        if let Some(dir) = self.0.parent() {
            std::fs::create_dir_all(dir).map_err(|e| format!("making {}: {e}", dir.display()))?;
        }
        std::fs::write(&self.0, value.to_string())
            .map_err(|e| format!("writing {}: {e}", self.0.display()))
    }
    fn clear(&self) -> Result<(), String> {
        match std::fs::remove_file(&self.0) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(format!("removing {}: {e}", self.0.display())),
        }
    }
}

/// What the window manager needs to turn the gestures off for the user.
pub struct TouchGestureSetup {
    /// Whether this Windows has the gestures at all.
    pub supported: bool,
    pub setting: Box<dyn GestureSetting>,
    pub original: Box<dyn OriginalValue>,
}

impl TouchGestureSetup {
    /// The user this process runs as, through `SystemParametersInfo`, with their value kept in
    /// `original` while the gestures are off.
    pub fn system(original: PathBuf) -> TouchGestureSetup {
        let build = dsx_base::windows_build::windows_build().map(|(build, _)| build);
        TouchGestureSetup {
            supported: build.is_some_and(|build| build >= FIRST_BUILD),
            setting: Box::new(SystemGestures::default()),
            original: Box::new(OriginalFile(original)),
        }
    }
}

/// The gestures as one user has them, and whether the window manager holds them off.
pub struct TouchGestures {
    setting: Box<dyn GestureSetting>,
    original: Box<dyn OriginalValue>,
    state: TouchGesturesState,
    /// The user's value while the window manager holds the gestures off.
    held: Option<u32>,
}

impl TouchGestures {
    /// Puts back a value an earlier run left off, then finds whether the gestures can be read.
    /// Returns what it did, for the log.
    pub fn start(setup: TouchGestureSetup) -> (TouchGestures, Vec<String>) {
        let TouchGestureSetup {
            supported,
            setting,
            original,
        } = setup;
        let mut gestures = TouchGestures {
            setting,
            original,
            state: TouchGesturesState::Unknown,
            held: None,
        };
        let mut notes = Vec::new();
        let left = gestures.original.load();
        if !supported {
            gestures.state = TouchGesturesState::Unsupported;
            if left.is_some() {
                // This Windows has no such gestures, so the value means nothing here.
                let _ = gestures.original.clear();
            }
            notes.push(
                "touch gestures: this Windows has no three- and four-finger touch gestures"
                    .to_string(),
            );
            return (gestures, notes);
        }
        if let Some(value) = left {
            match gestures.setting.write(value) {
                Ok(()) => {
                    notes.push(format!(
                        "touch gestures: the window manager ended with them off; the user's \
                         value {value} is back"
                    ));
                    if let Err(why) = gestures.original.clear() {
                        notes.push(format!("touch gestures: {why}"));
                    }
                }
                Err(why) => {
                    notes.push(format!(
                        "touch gestures: the window manager ended with them off, and the user's \
                         value {value} could not be put back: {why}"
                    ));
                    gestures.state = TouchGesturesState::Failed(why);
                    return (gestures, notes);
                }
            }
        }
        gestures.state = match gestures.setting.read() {
            Ok(value) => {
                notes.push(format!(
                    "touch gestures: Windows reads {value}; they are turned off while a task \
                     window is in front, when the setting is on"
                ));
                TouchGesturesState::Available
            }
            Err(why) => {
                notes.push(format!("touch gestures: cannot be used: {why}"));
                TouchGesturesState::Failed(why)
            }
        };
        (gestures, notes)
    }

    /// What the window manager can do with the gestures.
    pub fn state(&self) -> &TouchGesturesState {
        &self.state
    }

    /// Whether the window manager holds the gestures off now.
    pub fn holding_off(&self) -> bool {
        self.held.is_some()
    }

    /// A task window is the active window. With `wanted` (the user's setting), the gestures
    /// are turned off unless they already are; without it, the user's value is put back.
    pub fn in_front(&mut self, wanted: bool) -> Vec<String> {
        if !wanted {
            return self.not_in_front();
        }
        if self.state != TouchGesturesState::Available || self.held.is_some() {
            return Vec::new();
        }
        let value = match self.setting.read() {
            Ok(value) => value,
            Err(why) => return self.failed(why),
        };
        if value == 0 {
            // The user has them off already.
            return Vec::new();
        }
        if let Err(why) = self.original.save(value) {
            // Turned off without a record, a crash would leave them off for good.
            return vec![format!(
                "touch gestures: left on, since the user's value cannot be kept: {why}"
            )];
        }
        if let Err(why) = self.setting.write(0) {
            let _ = self.original.clear();
            return self.failed(why);
        }
        self.held = Some(value);
        Vec::new()
    }

    /// No task window is the active window: the user's value is put back.
    pub fn not_in_front(&mut self) -> Vec<String> {
        let Some(value) = self.held.take() else {
            return Vec::new();
        };
        match self.setting.write(value) {
            Ok(()) => match self.original.clear() {
                Ok(()) => Vec::new(),
                Err(why) => vec![format!("touch gestures: {why}")],
            },
            // The record stays, so the next start tries again.
            Err(why) => self.failed(why),
        }
    }

    fn failed(&mut self, why: String) -> Vec<String> {
        let note =
            format!("touch gestures: Windows refused, so they are left alone from now on: {why}");
        self.state = TouchGesturesState::Failed(why);
        vec![note]
    }
}

/// The subsystem's service, as the gestures' thread reads the user's setting from it and tells it
/// what the gestures are.
pub trait GestureService: Send {
    /// Reads the user's setting again: whether the gestures go off while a task window is in
    /// front. The last value stays while the service cannot say; on until it has said.
    fn refresh(&mut self) -> bool;
    /// Tells the service `state` unless it has it already.
    fn tell(&mut self, state: &TouchGesturesState);
    /// When to try again to tell the service `state`, which it has not taken. `None` once it
    /// has `state`.
    fn retry_at(&self, state: &TouchGesturesState) -> Option<Instant>;
}

/// Turns the gestures off while a task window is in front, until the window manager's thread
/// ends (its sender of `fronts` goes, which wakes this one) or, at a wake, `stop` is set.
/// `fronts` says, on each change, whether a task window is the active window. The user's value
/// is back when it returns. Nothing wakes the thread while nothing changes ([`wake_at`]).
pub fn follow(
    mut service: Box<dyn GestureService>,
    fronts: Receiver<bool>,
    mut gestures: TouchGestures,
    stop: Arc<AtomicBool>,
    logger: Option<Arc<CompositorLogger>>,
) {
    let log = |notes: Vec<String>| {
        for line in notes {
            note(logger.as_deref(), &line);
        }
    };
    service.refresh();
    service.tell(gestures.state());
    let mut front = false;
    // When the gestures go back on, once no task window has come to the front since.
    let mut back_at: Option<Instant> = None;
    while !stop.load(Ordering::Relaxed) {
        let received = match wake_at(back_at, service.retry_at(gestures.state())) {
            Some(at) => fronts.recv_timeout(at.saturating_duration_since(Instant::now())),
            None => fronts.recv().map_err(|_| RecvTimeoutError::Disconnected),
        };
        match received {
            Ok(now) if now != front => {
                front = now;
                if front {
                    back_at = None;
                    if gestures.state() == &TouchGesturesState::Available {
                        let wanted = service.refresh();
                        log(gestures.in_front(wanted));
                    }
                } else if gestures.holding_off() {
                    back_at = Some(Instant::now() + SETTLE);
                }
            }
            Ok(_) | Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
        if back_at.is_some_and(|at| Instant::now() >= at) {
            back_at = None;
            log(gestures.not_in_front());
        }
        let state = gestures.state().clone();
        service.tell(&state);
    }
    log(gestures.not_in_front());
    let state = gestures.state().clone();
    service.tell(&state);
}

/// The user's gestures through `SystemParametersInfo`.
#[derive(Default)]
pub struct SystemGestures {
    /// Whether the set action takes a pointer to the value rather than the value itself,
    /// once a set has shown which.
    by_pointer: Option<bool>,
}

/// The undocumented actions Settings reads and changes the gestures with.
const GET_TOUCH_GESTURES: u32 = 0x2030;
const SET_TOUCH_GESTURES: u32 = 0x2031;

impl GestureSetting for SystemGestures {
    fn read(&mut self) -> Result<u32, String> {
        use windows_sys::Win32::UI::WindowsAndMessaging::SystemParametersInfoW;
        let mut value = 0u32;
        // SAFETY: a get action that writes one 32-bit value into a local.
        let read = unsafe {
            SystemParametersInfoW(GET_TOUCH_GESTURES, 0, (&mut value as *mut u32).cast(), 0)
        };
        if read == 0 {
            return Err(format!(
                "Windows would not say whether its three- and four-finger touch gestures are \
                 on (SystemParametersInfo 0x2030): {}",
                std::io::Error::last_os_error()
            ));
        }
        Ok(value)
    }

    fn write(&mut self, value: u32) -> Result<(), String> {
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            SystemParametersInfoW, SPIF_SENDCHANGE, SPIF_UPDATEINIFILE,
        };
        // The newer actions take their value in pvParam itself (as SPI_SETCARETTIMEOUT does);
        // the other form gives a pointer to it, for an action that wants that. The form
        // that worked last goes first.
        let forms = match self.by_pointer {
            Some(true) => [true, false],
            _ => [false, true],
        };
        let mut why = String::new();
        for by_pointer in forms {
            let mut local = value;
            let param = if by_pointer {
                (&mut local as *mut u32).cast()
            } else {
                value as usize as *mut core::ffi::c_void
            };
            // SAFETY: the set action reads at most the 32-bit local, which outlives the call;
            // in the value form Windows takes the number itself and reads no memory. Saved to
            // the profile and announced, as Settings does.
            let set = unsafe {
                SystemParametersInfoW(
                    SET_TOUCH_GESTURES,
                    0,
                    param,
                    SPIF_UPDATEINIFILE | SPIF_SENDCHANGE,
                )
            };
            if set == 0 {
                why = format!(
                    "Windows would not change its three- and four-finger touch gestures \
                     (SystemParametersInfo 0x2031): {}",
                    std::io::Error::last_os_error()
                );
                continue;
            }
            match self.read() {
                Ok(now) if (now == 0) == (value == 0) => {
                    self.by_pointer = Some(by_pointer);
                    return Ok(());
                }
                Ok(now) => {
                    why = format!(
                        "Windows reads {now} after its three- and four-finger touch gestures \
                         were set to {value} (SystemParametersInfo 0x2031)"
                    )
                }
                Err(read) => why = read,
            }
        }
        Err(why)
    }
}
