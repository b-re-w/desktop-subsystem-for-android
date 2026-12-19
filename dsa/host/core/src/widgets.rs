//! DSA's widgets (the shared core's), with the sizes Android's density gives a window's pixels
//! ([`dp_of`], [`WidgetSize`]) and where each user's widget windows are kept on disk
//! ([`FileWidgetPlacements`]).

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Mutex;

use dsa_protocol::control;

use crate::compositor::window_sizing::DENSITY_AT_BASE_DPI;
use crate::settings::{read_json, user_file_stem, write_json};

pub use dsx_window::widgets::*;

/// The density at which a dp is one pixel: a dp is 1/160 inch.
pub const BASE_DPI: u32 = 160;

/// The size a widget window asks for: its pixels on its monitor, the monitor's density,
/// and the same size in dp, which the widget's app is told.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WidgetSize {
    pub width: u32,
    pub height: u32,
    pub density_dpi: u32,
    pub width_dp: u32,
    pub height_dp: u32,
}

impl WidgetSize {
    /// The size of a window of `width` by `height` pixels on a monitor of `density_dpi`
    /// (0 is taken as the density at 100%, 130), with each side kept between 1 and
    /// [`MAX_SIDE`].
    pub fn of_pixels(width: u32, height: u32, density_dpi: u32) -> WidgetSize {
        let density_dpi = if density_dpi == 0 {
            DENSITY_AT_BASE_DPI
        } else {
            density_dpi.clamp(40, 1280)
        };
        let width = width.clamp(1, MAX_SIDE);
        let height = height.clamp(1, MAX_SIDE);
        WidgetSize {
            width,
            height,
            density_dpi,
            width_dp: dp_of(width, density_dpi),
            height_dp: dp_of(height, density_dpi),
        }
    }

    pub fn to_control(self, widget_id: i32) -> control::ResizeWidget {
        control::ResizeWidget {
            widget_id,
            width: self.width,
            height: self.height,
            density_dpi: self.density_dpi,
            width_dp: self.width_dp,
            height_dp: self.height_dp,
        }
    }
}

/// `px` pixels at `density_dpi`, in dp, rounded to the nearest; at least 1 for any `px`
/// above 0.
pub fn dp_of(px: u32, density_dpi: u32) -> u32 {
    dp_at(&crate::DISPLAY_MODEL, px, density_dpi)
}

/// `dp` at `density_dpi`, in pixels, rounded to the nearest.
pub fn px_of(dp: u32, density_dpi: u32) -> u32 {
    px_at(&crate::DISPLAY_MODEL, dp, density_dpi)
}

/// The placements in a JSON file per user in the service's own folder, beside the user's
/// settings.
pub struct FileWidgetPlacements {
    dir: PathBuf,
    lock: Mutex<()>,
}

impl FileWidgetPlacements {
    /// Keeps the placements in `dir`, the folder the settings are kept in.
    pub fn new(dir: impl Into<PathBuf>) -> FileWidgetPlacements {
        FileWidgetPlacements {
            dir: dir.into(),
            lock: Mutex::new(()),
        }
    }

    fn file(&self, user: &str) -> Result<PathBuf, String> {
        Ok(self
            .dir
            .join("users")
            .join(format!("{}.widgets.json", user_file_stem(user)?)))
    }

    fn read(&self, user: &str) -> Result<BTreeMap<i32, Placement>, String> {
        let stored: Option<BTreeMap<String, Placement>> = read_json(&self.file(user)?)?;
        Ok(stored
            .unwrap_or_default()
            .into_iter()
            .filter_map(|(id, placement)| id.parse().ok().map(|id| (id, placement)))
            .collect())
    }

    fn write(&self, user: &str, all: &BTreeMap<i32, Placement>) -> Result<(), String> {
        let stored: BTreeMap<String, Placement> = all
            .iter()
            .map(|(id, placement)| (id.to_string(), *placement))
            .collect();
        write_json(&self.file(user)?, &stored)
    }
}

impl WidgetPlacements for FileWidgetPlacements {
    fn all(&self, user: &str) -> Result<BTreeMap<i32, Placement>, String> {
        let _held = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        self.read(user)
    }

    fn set(&self, user: &str, widget_id: i32, placement: Placement) -> Result<(), String> {
        let _held = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        // A broken file is replaced rather than keeping every placement from being saved.
        let mut all = self.read(user).unwrap_or_default();
        if all.get(&widget_id) == Some(&placement) {
            return Ok(());
        }
        if !all.contains_key(&widget_id) && all.len() >= MAX_WIDGETS {
            return Err(format!("{MAX_WIDGETS} widgets are placed already"));
        }
        all.insert(widget_id, placement);
        self.write(user, &all)
    }

    fn remove(&self, user: &str, widget_id: i32) -> Result<(), String> {
        let _held = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut all = self.read(user).unwrap_or_default();
        if all.remove(&widget_id).is_none() {
            return Ok(());
        }
        self.write(user, &all)
    }

    fn set_new(
        &self,
        user: &str,
        widget_id: i32,
        placement: Placement,
    ) -> Result<Placement, String> {
        let _held = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut all = self.read(user).unwrap_or_default();
        if let Some(kept) = all.get(&widget_id) {
            return Ok(*kept);
        }
        if all.len() >= MAX_WIDGETS {
            return Err(format!("{MAX_WIDGETS} widgets are placed already"));
        }
        all.insert(widget_id, placement);
        self.write(user, &all)?;
        Ok(placement)
    }

    fn update(
        &self,
        user: &str,
        change: &mut dyn FnMut(&BTreeMap<i32, Placement>) -> PlacementChanges,
    ) -> Result<BTreeMap<i32, Placement>, String> {
        let _held = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        // A broken file is read as empty. A change replaces it, rather than keeping every
        // placement from being saved; one that changes nothing reports it.
        let (all, broken) = match self.read(user) {
            Ok(all) => (all, None),
            Err(why) => (BTreeMap::new(), Some(why)),
        };
        let changes = change(&all);
        if changes.is_empty() {
            return match broken {
                Some(why) => Err(why),
                None => Ok(all),
            };
        }
        let next = with_changes(&all, changes)?;
        if next != all || broken.is_some() {
            self.write(user, &next)?;
        }
        Ok(next)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fr12_a_window_size_comes_to_dp_at_its_monitors_density() {
        assert_eq!(dp_of(360, 240), 240);
        assert_eq!(dp_of(220, 240), 147);
        assert_eq!(dp_of(180, 160), 180);
        assert_eq!(dp_of(180, 0), 222, "0 is the density at 100%, 130");
        assert_eq!(dp_of(1, 640), 1);
        assert_eq!(dp_of(0, 240), 0);
        assert_eq!(px_of(180, 240), 270);
        let size = WidgetSize::of_pixels(450, 275, 200);
        assert_eq!((size.width_dp, size.height_dp), (360, 220));
        let size = WidgetSize::of_pixels(0, 99_999, 0);
        assert_eq!(
            (size.width, size.height, size.density_dpi),
            (1, MAX_SIDE, 130)
        );
    }

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("dsa-widgets-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn fr12_placements_are_kept_per_user_across_restarts() {
        let dir = scratch("kept");
        let store = FileWidgetPlacements::new(&dir);
        let here = Placement {
            x: -100,
            y: 40,
            width_dp: 200,
            height_dp: 120,
            resized: false,
            stack: None,
        };
        store.set("uid:1000", 12, here).unwrap();
        store.set("uid:1000", 15, Placement::default()).unwrap();
        let again = FileWidgetPlacements::new(&dir);
        assert_eq!(again.all("uid:1000").unwrap().get(&12), Some(&here));
        assert!(again.all("uid:1001").unwrap().is_empty());
        again.remove("uid:1000", 12).unwrap();
        let left = FileWidgetPlacements::new(&dir).all("uid:1000").unwrap();
        assert_eq!(left.keys().copied().collect::<Vec<_>>(), vec![15]);
        assert!(store.all("../x").is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn fr12_placements_saved_by_1_1_0_load_unchanged() {
        // A file as DSA 1.1.0 wrote it: no stacks, one size the user chose.
        let dir = scratch("migrate");
        std::fs::create_dir_all(dir.join("users")).unwrap();
        let saved = r#"{"12":{"x":64,"y":64,"width_dp":180,"height_dp":110},"15":{"x":-40,"y":300,"width_dp":369,"height_dp":168,"resized":true}}"#;
        std::fs::write(dir.join("users").join("uid_1000.widgets.json"), saved).unwrap();
        let store = FileWidgetPlacements::new(&dir);
        let read = store.all("uid:1000").unwrap();
        assert_eq!(
            read.get(&12),
            Some(&Placement {
                x: 64,
                y: 64,
                width_dp: 180,
                height_dp: 110,
                resized: false,
                stack: None,
            })
        );
        assert!(read[&15].resized);
        assert_eq!(read[&15].stack, None);
        assert!(read.values().all(crate::widget_stacks::is_drawn));
        // Written again, a widget in no stack has no stack in the file, as before.
        store.set("uid:1000", 12, read[&12]).unwrap();
        store
            .set("uid:1000", 16, Placement { x: 1, ..read[&12] })
            .unwrap();
        let text =
            std::fs::read_to_string(dir.join("users").join("uid_1000.widgets.json")).unwrap();
        assert!(!text.contains("stack"), "{text}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn fr12_widget_stacks_their_order_and_the_widget_shown_survive_a_restart() {
        use crate::widget_stacks::{arrange, dots, is_drawn, members, StackChange};
        let dir = scratch("stacks");
        let store = FileWidgetPlacements::new(&dir);
        let user = "uid:1000";
        let flexible = WidgetProvider {
            resize_mode: RESIZE_HORIZONTAL | RESIZE_VERTICAL,
            min_width_dp: 60,
            min_height_dp: 60,
            ..WidgetProvider::default()
        };
        let providers: BTreeMap<i32, WidgetProvider> =
            (1..=3).map(|id| (id, flexible.clone())).collect();
        for (id, x) in [(1, 100), (2, 400), (3, 700)] {
            store
                .set(
                    user,
                    id,
                    Placement {
                        x,
                        y: 100,
                        width_dp: 200,
                        height_dp: 120,
                        resized: false,
                        stack: None,
                    },
                )
                .unwrap();
        }
        let save = |change: BTreeMap<i32, Placement>| {
            for (id, placement) in change {
                store.set(user, id, placement).unwrap();
            }
        };
        let all = store.all(user).unwrap();
        save(arrange(&all, &providers, 2, StackChange::Join { onto: 1 }).unwrap());
        let all = store.all(user).unwrap();
        save(arrange(&all, &providers, 3, StackChange::Join { onto: 1 }).unwrap());
        let all = store.all(user).unwrap();
        save(arrange(&all, &providers, 3, StackChange::Move { to: 0 }).unwrap());
        let all = store.all(user).unwrap();
        save(arrange(&all, &providers, 2, StackChange::Show).unwrap());
        // The service starts again and reads the file afresh.
        let again = FileWidgetPlacements::new(&dir).all(user).unwrap();
        let id = again[&1].stack.unwrap().id;
        assert_eq!(members(&again, id), vec![3, 1, 2]);
        assert!(is_drawn(&again[&2]));
        assert!(!is_drawn(&again[&1]) && !is_drawn(&again[&3]));
        assert_eq!(dots(&again, 1), Some((3, 2)));
        assert!(again
            .values()
            .all(|p| (p.x, p.y, p.width_dp, p.height_dp) == (100, 100, 200, 120)));
        // Taken out and broken up, the stack is gone after a restart too.
        save(arrange(&again, &providers, 3, StackChange::TakeOut).unwrap());
        let all = FileWidgetPlacements::new(&dir).all(user).unwrap();
        assert_eq!(all[&3].stack, None);
        save(arrange(&all, &providers, 1, StackChange::Break).unwrap());
        let all = FileWidgetPlacements::new(&dir).all(user).unwrap();
        assert!(all.values().all(|p| p.stack.is_none()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn nfr5_a_broken_placements_file_is_reported_and_then_replaced() {
        let dir = scratch("broken");
        std::fs::create_dir_all(dir.join("users")).unwrap();
        std::fs::write(dir.join("users").join("uid_1000.widgets.json"), "{").unwrap();
        let store = FileWidgetPlacements::new(&dir);
        assert!(store.all("uid:1000").is_err());
        store.set("uid:1000", 3, Placement::default()).unwrap();
        assert_eq!(store.all("uid:1000").unwrap().len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
