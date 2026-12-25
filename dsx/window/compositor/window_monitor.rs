//! Which monitor an app's window opens on, and where on it.
//!
//! The window manager and the app's window host both read the answer before the window opens:
//! the window manager to have the task draw at that monitor's density and size first, the
//! window host to put the window there. A window placed only after it opened showed the app at
//! the main monitor's density and size, then shrank on a monitor of a lower scale while the app
//! redrew. Each side asks [`opening_monitor`] with the monitors the desktop has now, so both
//! come to the same one.
//!
//! The monitor an app's last window closed on is remembered for it, in a small file of its own
//! beside the places of its overlay windows ([`remember_monitor`], [`remembered_monitor`]), so
//! the app opens there again the next time, also after the subsystem or the host started again.
//! A monitor that is not connected any more is passed over for the main one. The subsystem says
//! where the record is kept ([`RecordStore`]).
//!
//! The size the window closed at is remembered with it, in its task's pixels and at the
//! density its task drew at then ([`remember_closed_size`], [`remembered_closed_size`]).
//! The guest keeps a closed window's bounds in those pixels too, and gives them to the app's next
//! task, which starts at the main monitor's density. Read at that density, the pixels of a
//! window that closed on a monitor of a lower scale made the window smaller each time it
//! opened again there; read at the density they were taken at, it opens at the size it closed
//! at.

use serde::{Deserialize, Serialize};

use crate::guest_model::AppModel;
use crate::records::RecordStore;

/// A monitor of the desktop, as the platform describes it: an ID that names the same monitor
/// whatever order the desktop lists the monitors in, its DPI (96 is 100%), whether it is the
/// main one, and its work area (left, top, right, bottom), the part a window is placed in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesktopMonitor {
    pub id: String,
    pub dpi: u32,
    pub main: bool,
    pub work: Area,
}

/// A monitor with the whole of its screen, for a guest whose apps are told of the monitors.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MonitorScreen {
    pub monitor: DesktopMonitor,
    pub area: Area,
    /// How often it draws, in thousandths of a hertz; 0 when the desktop does not say.
    pub refresh_mhz: u32,
}

/// A rectangle on the desktop: left, top, right, bottom.
pub type Area = (i32, i32, i32, i32);

/// The monitor an app's window opens on: the one its last window closed on (`last`, by ID)
/// while that one is connected, else the main monitor. `None` only when the desktop has no
/// monitor.
pub fn opening_monitor<'a>(
    last: Option<&str>,
    monitors: &'a [DesktopMonitor],
) -> Option<&'a DesktopMonitor> {
    last.filter(|id| !id.is_empty())
        .and_then(|id| monitors.iter().find(|monitor| monitor.id == id))
        .or_else(|| monitors.iter().find(|monitor| monitor.main))
        .or_else(|| monitors.first())
}

/// The longest monitor ID kept: a device interface path, the longest a host names a monitor by,
/// is under 200 characters.
pub const MAX_MONITOR_ID: usize = 512;

/// What is remembered of an app's last window. A file written before the size was kept has
/// only the monitor, and one written before the monitor was known only the size.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct LastWindow {
    /// The ID of the monitor it closed on.
    #[serde(default)]
    monitor: String,
    /// The size its task had when it closed, in the task's pixels.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    size: Option<(u32, u32)>,
    /// The density its task drew at when it closed, which [`LastWindow::size`] is in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    density: Option<u32>,
}

/// The size an app's last window closed at: its task's size in the task's pixels, at the
/// density the task drew at then.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClosedSize {
    pub size: (u32, u32),
    pub density: u32,
}

impl ClosedSize {
    /// Whether it describes a window at all: a size and a density, none of them zero, and
    /// none larger than a task can be.
    pub fn usable(&self) -> bool {
        let fits = |length: u32| (1..=MAX_CLOSED_LENGTH).contains(&length);
        fits(self.size.0) && fits(self.size.1) && (1..=MAX_CLOSED_DENSITY).contains(&self.density)
    }
}

/// The longest side of a closed window that is kept, in task pixels: larger than any display a
/// guest has.
pub const MAX_CLOSED_LENGTH: u32 = 65_536;

/// The highest density of a closed window that is kept: far above any monitor's.
const MAX_CLOSED_DENSITY: u32 = 4_096;

/// Whether `id` can be a monitor's ID: not empty, not too long, one line of text.
fn usable_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= MAX_MONITOR_ID && !id.chars().any(char::is_control)
}

/// The record the monitor of `package`'s last window is remembered in; `None` for a name that
/// is no package of the guest's (`apps`).
fn record_name(apps: &AppModel, package: &str) -> Option<String> {
    apps.is_valid_package(package)
        .then(|| format!("{package}.monitor.json"))
}

/// What is remembered of `package`'s last window in `store`, if anything is and it can be read.
fn last_window(store: &impl RecordStore, apps: &AppModel, package: &str) -> Option<LastWindow> {
    let name = record_name(apps, package)?;
    store.read::<LastWindow>(&name).ok().flatten()
}

/// The ID of the monitor `package`'s last window closed on, as remembered in `store`, if one was
/// and it can be read.
pub fn remembered_monitor(
    store: &impl RecordStore,
    apps: &AppModel,
    package: &str,
) -> Option<String> {
    let last = last_window(store, apps, package)?;
    usable_id(&last.monitor).then_some(last.monitor)
}

/// The size `package`'s last window closed at, as remembered in `store`, if it was and it can
/// be read.
pub fn remembered_closed_size(
    store: &impl RecordStore,
    apps: &AppModel,
    package: &str,
) -> Option<ClosedSize> {
    let last = last_window(store, apps, package)?;
    let closed = ClosedSize {
        size: last.size?,
        density: last.density?,
    };
    closed.usable().then_some(closed)
}

/// Remembers, in `store`, that `package`'s last window closed at `closed`. The monitor it closed
/// on stays as it was remembered.
pub fn remember_closed_size(
    store: &impl RecordStore,
    apps: &AppModel,
    package: &str,
    closed: ClosedSize,
) -> Result<(), String> {
    if !closed.usable() {
        return Err(format!(
            "{}x{} at {} dpi is not a window's size; it is not remembered",
            closed.size.0, closed.size.1, closed.density
        ));
    }
    let name = record_name(apps, package).ok_or_else(|| {
        format!("{package} is not a package name; its window's size is not remembered")
    })?;
    let mut last = last_window(store, apps, package).unwrap_or_default();
    if last.size == Some(closed.size) && last.density == Some(closed.density) {
        return Ok(());
    }
    last.size = Some(closed.size);
    last.density = Some(closed.density);
    store.write(&name, &last)
}

/// Remembers, in `store`, that `package`'s last window closed on the monitor `id`.
pub fn remember_monitor(
    store: &impl RecordStore,
    apps: &AppModel,
    package: &str,
    id: &str,
) -> Result<(), String> {
    if !usable_id(id) {
        return Err(format!(
            "{id:?} is not a monitor's ID; it is not remembered"
        ));
    }
    let name = record_name(apps, package).ok_or_else(|| {
        format!("{package} is not a package name; its window's monitor is not remembered")
    })?;
    if remembered_monitor(store, apps, package).as_deref() == Some(id) {
        return Ok(());
    }
    // The size the window closed at stays.
    let mut last = last_window(store, apps, package).unwrap_or_default();
    last.monitor = id.to_string();
    store.write(&name, &last)
}

/// Where a window goes on the monitor whose work area is `to`, when the desktop put it at the
/// top left corner `at` on the monitor whose work area is `from`, with an outer size of `size`:
/// as far in from `to`'s top left as it was from `from`'s, moved back in where it would reach
/// past `to`'s right or bottom edge, and at `to`'s top left when it is larger than `to`.
pub fn placed_on(at: (i32, i32), size: (i32, i32), from: Area, to: Area) -> (i32, i32) {
    let along = |at: i32, from_start: i32, to_start: i32, to_end: i32, length: i32| {
        let wanted = to_start + (at - from_start).max(0);
        wanted.min(to_end - length).max(to_start)
    };
    (
        along(at.0, from.0, to.0, to.2, size.0),
        along(at.1, from.1, to.1, to.3, size.1),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn monitor(id: &str, dpi: u32, main: bool, work: Area) -> DesktopMonitor {
        DesktopMonitor {
            id: id.into(),
            dpi,
            main,
            work,
        }
    }

    /// The owner's monitors: a 200% main one and two 125% ones, which have the same size and
    /// scale and differ only by their IDs.
    fn owners() -> Vec<DesktopMonitor> {
        vec![
            monitor("main", 192, true, (0, 0, 2880, 1752)),
            monitor("left", 120, false, (-2560, 0, 0, 1392)),
            monitor("right", 120, false, (2880, 0, 5440, 1392)),
        ]
    }

    /// Records kept in memory, as JSON.
    #[derive(Default)]
    struct Memory(std::cell::RefCell<std::collections::BTreeMap<String, String>>);

    impl RecordStore for Memory {
        fn read<T: serde::de::DeserializeOwned>(&self, name: &str) -> Result<Option<T>, String> {
            self.0
                .borrow()
                .get(name)
                .map(|text| serde_json::from_str(text).map_err(|e| e.to_string()))
                .transpose()
        }

        fn write<T: Serialize>(&self, name: &str, value: &T) -> Result<(), String> {
            let text = serde_json::to_string(value).map_err(|e| e.to_string())?;
            self.0.borrow_mut().insert(name.to_string(), text);
            Ok(())
        }
    }

    const APPS: &AppModel = &crate::guest_model::TEST_GUEST.apps;
    #[test]
    fn fr4_a_window_opens_on_the_main_monitor_when_nothing_else_is_known() {
        let monitors = owners();
        assert_eq!(opening_monitor(None, &monitors).unwrap().id, "main");
        assert_eq!(opening_monitor(Some(""), &monitors).unwrap().id, "main");
        // A desktop that names no main monitor opens on its first.
        let mut unnamed = owners();
        unnamed[0].main = false;
        assert_eq!(opening_monitor(None, &unnamed).unwrap().id, "main");
        assert_eq!(opening_monitor(None, &[]), None);
    }

    #[test]
    fn fr4_an_app_opens_again_on_the_monitor_its_last_window_closed_on() {
        let monitors = owners();
        // The two 125% monitors look alike; only the ID tells them apart.
        assert_eq!(
            opening_monitor(Some("right"), &monitors).unwrap().id,
            "right"
        );
        assert_eq!(opening_monitor(Some("left"), &monitors).unwrap().id, "left");
        // That monitor is not connected any more: the main one.
        let unplugged: Vec<DesktopMonitor> = monitors
            .iter()
            .filter(|monitor| monitor.id != "right")
            .cloned()
            .collect();
        assert_eq!(
            opening_monitor(Some("right"), &unplugged).unwrap().id,
            "main"
        );
        // Whatever order the desktop lists them in.
        let mut reordered = owners();
        reordered.reverse();
        assert_eq!(
            opening_monitor(Some("left"), &reordered).unwrap().id,
            "left"
        );
    }

    #[test]
    fn fr4_the_monitor_an_apps_last_window_closed_on_is_remembered_for_it() {
        let store = Memory::default();
        let flo = "skplanet.musicmate";
        assert_eq!(remembered_monitor(&store, APPS, flo), None);
        let id = "display-gsm5b09-uid4352";
        remember_monitor(&store, APPS, flo, id).unwrap();
        assert_eq!(remembered_monitor(&store, APPS, flo).as_deref(), Some(id));
        // Each app has its own.
        assert_eq!(remembered_monitor(&store, APPS, "com.example.notes"), None);
        remember_monitor(&store, APPS, flo, "display-2").unwrap();
        assert_eq!(
            remembered_monitor(&store, APPS, flo).as_deref(),
            Some("display-2")
        );
        // Nothing is kept for a name that is no package, or an ID that is no ID.
        assert!(remember_monitor(&store, APPS, "../evil", id).is_err());
        assert!(remember_monitor(&store, APPS, flo, "").is_err());
        assert!(remember_monitor(&store, APPS, flo, "two\nlines").is_err());
        assert!(remember_monitor(&store, APPS, flo, &"x".repeat(MAX_MONITOR_ID + 1)).is_err());
    }

    #[test]
    fn fr4_the_size_an_apps_last_window_closed_at_is_remembered_with_its_monitor() {
        let store = Memory::default();
        let flo = "skplanet.musicmate";
        assert_eq!(remembered_closed_size(&store, APPS, flo), None);
        // A file from before the size was kept has only the monitor.
        store.0.borrow_mut().insert(
            format!("{flo}.monitor.json"),
            r#"{ "monitor": "right" }"#.to_string(),
        );
        assert_eq!(
            remembered_monitor(&store, APPS, flo).as_deref(),
            Some("right")
        );
        assert_eq!(remembered_closed_size(&store, APPS, flo), None);
        // FLO closed at 577x815 at 164 dpi, the density of a 125% monitor.
        let closed = ClosedSize {
            size: (577, 815),
            density: 164,
        };
        remember_closed_size(&store, APPS, flo, closed).unwrap();
        assert_eq!(remembered_closed_size(&store, APPS, flo), Some(closed));
        assert_eq!(
            remembered_monitor(&store, APPS, flo).as_deref(),
            Some("right")
        );
        // The monitor it closed on is written after the size; the size stays.
        remember_monitor(&store, APPS, flo, "left").unwrap();
        assert_eq!(
            remembered_monitor(&store, APPS, flo).as_deref(),
            Some("left")
        );
        assert_eq!(remembered_closed_size(&store, APPS, flo), Some(closed));
        // Each app has its own.
        assert_eq!(
            remembered_closed_size(&store, APPS, "com.example.notes"),
            None
        );
        // Nothing is kept for a size that is no size.
        for bad in [
            ClosedSize {
                size: (0, 815),
                density: 164,
            },
            ClosedSize {
                size: (577, 815),
                density: 0,
            },
            ClosedSize {
                size: (577, MAX_CLOSED_LENGTH + 1),
                density: 164,
            },
        ] {
            assert!(remember_closed_size(&store, APPS, flo, bad).is_err());
        }
        assert!(remember_closed_size(&store, APPS, "../evil", closed).is_err());
        assert_eq!(remembered_closed_size(&store, APPS, flo), Some(closed));
    }

    #[test]
    fn fr4_a_window_moved_onto_another_monitor_keeps_its_place_in_it() {
        // Where the desktop put it on the main monitor, at the same offset on the right one.
        assert_eq!(
            placed_on(
                (100, 80),
                (800, 600),
                (0, 0, 2880, 1752),
                (2880, 0, 5440, 1392)
            ),
            (2980, 80)
        );
        // Kept inside, and at the top left when it is larger than the monitor.
        assert_eq!(
            placed_on(
                (2400, 1200),
                (800, 600),
                (0, 0, 2880, 1752),
                (2880, 0, 5440, 1392)
            ),
            (5440 - 800, 1392 - 600)
        );
        assert_eq!(
            placed_on(
                (10, 10),
                (3000, 2000),
                (0, 0, 2880, 1752),
                (-2560, 0, 0, 1392)
            ),
            (-2560, 0)
        );
    }
}
