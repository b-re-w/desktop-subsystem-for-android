//! The user's monitors, for the size of Android's display.
//!
//! A task cannot be larger than Android's display, so the display has to hold the largest window
//! the user can make on any monitor. The service runs as root outside the user's graphical
//! session and cannot ask the desktop about its monitors. The window manager, which runs in that
//! session, hears each output's size and scale from the Wayland compositor and records them in
//! the user's `tmp` folder whenever they change ([`MonitorsRecorder`]). The service reads the
//! record when it starts Android ([`with_boot_display`]) and each time a task's window opens,
//! when the display grows if the monitors need more of it. Without a record Android starts at the
//! smallest display.

use std::io::Read;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use dsa_host_core::guest_display::{
    display_or_smallest, parse_record, record_text, with_display_size, Monitor,
};

use crate::monitor_density::{dpi_of_scale, with_boot_density};
use dsx_window::compositor::wayland::Output;

/// The record's name in the user's `tmp` folder.
const RECORD_NAME: &str = "monitors.txt";

/// More than any real record.
const MAX_RECORD_BYTES: u64 = 4096;

/// Where the record is, in the user's `tmp` folder `tmp`.
pub fn record_path(tmp: &Path) -> PathBuf {
    tmp.join(RECORD_NAME)
}

/// The monitors recorded in `tmp`, when there is a record.
pub fn read_record(tmp: &Path) -> Option<Vec<Monitor>> {
    // What is there may be anything the user put there: a link is not followed, and opening a
    // pipe would wait for its other end.
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW)
        .open(record_path(tmp))
        .ok()?;
    if !file.metadata().ok()?.is_file() {
        return None;
    }
    let mut text = String::new();
    file.take(MAX_RECORD_BYTES).read_to_string(&mut text).ok()?;
    Some(parse_record(&text))
}

/// Writes the record whole, so the service never reads half of one.
pub fn write_record(tmp: &Path, monitors: &[Monitor]) -> std::io::Result<()> {
    dsa_host_core::file_write::replace_in_new_folder(
        &record_path(tmp),
        record_text(monitors).as_bytes(),
        "txt.new",
    )
}

/// `cmdline` with the display's size and density set for the monitors recorded in `tmp`.
pub fn with_boot_display(cmdline: &str, tmp: &Path) -> String {
    let monitors = read_record(tmp);
    let cmdline = with_display_size(cmdline, display_or_smallest(monitors.as_deref()));
    with_boot_density(&cmdline, tmp)
}

/// The monitors behind `outputs`. The main one is the output announced first, which has the
/// lowest name, as for the density. An output that has not said its size yet is none.
pub fn monitors_of(outputs: &[Output]) -> Vec<Monitor> {
    let main = outputs.iter().map(|output| output.name).min();
    (outputs.iter())
        .filter_map(|output| {
            let (width, height) = output.size;
            let monitor = Monitor::at_dpi(
                u32::try_from(width).ok().filter(|&width| width > 0)?,
                u32::try_from(height).ok().filter(|&height| height > 0)?,
                dpi_of_scale(output.scale),
            );
            Some(match Some(output.name) == main {
                true => monitor.as_main(),
                false => monitor,
            })
        })
        .collect()
}

/// Keeps the record up to date from the window manager's outputs.
pub struct MonitorsRecorder {
    tmp: Option<PathBuf>,
    last: Vec<Monitor>,
}

impl MonitorsRecorder {
    /// Records in `tmp`, the user's `tmp` folder; with none, records nothing.
    pub fn new(tmp: Option<PathBuf>) -> MonitorsRecorder {
        MonitorsRecorder {
            tmp,
            last: Vec::new(),
        }
    }

    /// Records `outputs` if they changed. No monitors leave the last record. A failure is
    /// returned once, not on every call.
    pub fn record(&mut self, outputs: &[Output]) -> Result<(), String> {
        let mut monitors = monitors_of(outputs);
        monitors.sort_by_key(|it| (!it.main, it.width, it.height, it.dpi));
        if monitors.is_empty() || self.last == monitors {
            return Ok(());
        }
        self.last = monitors;
        match &self.tmp {
            Some(tmp) => write_record(tmp, &self.last)
                .map_err(|e| format!("recording the monitors' sizes: {e}")),
            None => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dsa_host_core::guest_display::grown_for_window;

    fn empty_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("dsa-monitors-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    fn output(name: u32, scale: i32, size: (i32, i32)) -> Output {
        Output { name, scale, size }
    }

    fn word<'a>(cmdline: &'a str, key: &str) -> Option<&'a str> {
        (cmdline.split_whitespace()).find_map(|word| word.strip_prefix(key)?.strip_prefix('='))
    }

    #[test]
    fn fr4_androids_display_holds_a_window_on_every_monitor_of_the_desktop() {
        let dir = empty_dir("record");
        let image = "androidboot.dsa.display_width=1920 androidboot.dsa.display_height=1080";
        let side = |cmdline: &str| -> u32 {
            let width = word(cmdline, "androidboot.dsa.display_width").unwrap();
            assert_eq!(word(cmdline, "androidboot.dsa.display_height"), Some(width));
            width.parse().unwrap()
        };
        let smallest = side(&with_boot_display(image, &dir));
        assert!(smallest >= 1920, "no record is the smallest display");

        let mut recorder = MonitorsRecorder::new(Some(dir.clone()));
        // A 4K monitor at 200% is the main one, beside one at 100% that has said no size yet.
        let main = output(7, 2, (3840, 2160));
        recorder.record(&[output(12, 1, (0, 0)), main]).unwrap();
        assert_eq!(
            read_record(&dir),
            Some(vec![Monitor::at_dpi(3840, 2160, 192).as_main()])
        );
        let cmdline = with_boot_display(image, &dir);
        assert!(side(&cmdline) >= 3840);
        let density = crate::monitor_density::boot_density(&dir).to_string();
        assert_eq!(
            word(&cmdline, "androidboot.lcd_density"),
            Some(density.as_str())
        );

        // Then the other says its size, on which an app of the main one's density needs twice
        // the pixels: the display grows as a window opens.
        recorder
            .record(&[output(12, 1, (2560, 1440)), main])
            .unwrap();
        let monitors = read_record(&dir).unwrap();
        assert_eq!(
            grown_for_window(Some((3840, 3840)), &monitors),
            Some((5120, 5120))
        );
        // No outputs leave the record as it was.
        recorder.record(&[]).unwrap();
        assert_eq!(read_record(&dir), Some(monitors));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn fr4_only_a_plain_file_is_read_as_the_users_monitors() {
        let dir = empty_dir("link");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("other"), "1920x1080@96 main\n").unwrap();
        std::os::unix::fs::symlink(dir.join("other"), record_path(&dir)).unwrap();
        assert_eq!(read_record(&dir), None);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
