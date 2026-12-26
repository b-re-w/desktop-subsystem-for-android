//! The guest display's refresh rate on macOS: the Mac's fastest display, capped at 60 Hz in
//! Low Power Mode.
//!
//! The device lender (`dsa-devices`), which runs AppKit in the user's login session, hears each
//! change of the displays from Core Graphics and records the fastest one's rate in the user's
//! folder ([`record`]). The kernel tells the service, which runs no AppKit, of each new record,
//! and the user's session takes it. The reading is the shared device layer's
//! (`dsx_hal::display_refresh::host`). Low Power Mode comes with the Mac's power
//! ([`crate::power`]), and with it the session's rule
//! ([`dsa_host_core::guest_refresh::refresh_rate`]) sets the rate the guest's display
//! refreshes at.

pub use dsx_hal::display_refresh::{dpi_from_mode, hz_from_mode_rate};

#[cfg(target_os = "macos")]
pub use dsx_hal::display_refresh::host::{fastest_display_hz, main_display_dpi};

/// Records the fastest display's rate in `tmp` now and each time the displays changed, for as
/// long as the program runs. Call it on the main thread of a program that runs AppKit there.
#[cfg(target_os = "macos")]
pub fn record(
    tmp: std::path::PathBuf,
    log: impl Fn(&str) + Send + Sync + 'static,
) -> Result<(), String> {
    let recorder = std::sync::Mutex::new(dsa_host_core::guest_refresh::Recorder::new(Some(tmp)));
    dsx_hal::display_refresh::host::follow(move |hz| {
        let mut recorder = recorder.lock().unwrap_or_else(|e| e.into_inner());
        if let Err(why) = recorder.record(hz) {
            log(&format!("display: {why}"));
        }
    })
}

/// The displays connected to the Mac, for the size Android's own display has, or `None` when
/// macOS does not list them.
pub fn connected_monitors() -> Option<Vec<dsa_host_core::guest_display::Monitor>> {
    #[cfg(target_os = "macos")]
    {
        let displays = dsx_hal::display_refresh::host::connected_displays()?;
        Some(
            displays
                .into_iter()
                .map(|display| dsa_host_core::guest_display::Monitor {
                    width: display.width,
                    height: display.height,
                    dpi: display.dpi,
                    main: display.main,
                })
                .collect(),
        )
    }
    #[cfg(not(target_os = "macos"))]
    {
        None
    }
}

/// The DPI of the Mac's main display; not a Mac, a 100% one.
#[cfg(not(target_os = "macos"))]
pub fn main_display_dpi() -> Option<u32> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fr4_android_starts_at_the_main_monitors_density() {
        use dsa_host_core::guest_display::{boot_density, with_display_density};
        // A Retina display at 2x, a display at 1x, and one whose mode names no size.
        assert_eq!(dpi_from_mode(2880, 1440), Some(192));
        assert_eq!(dpi_from_mode(1920, 1920), Some(96));
        assert_eq!(dpi_from_mode(0, 0), None);
        assert_eq!(boot_density(dpi_from_mode(2880, 1440)), 262);
        assert_eq!(boot_density(dpi_from_mode(1920, 1920)), 130);
        assert_eq!(boot_density(dpi_from_mode(0, 0)), 130);
        assert_eq!(
            with_display_density("androidboot.dsa.display_dpi=130", 262),
            "androidboot.dsa.display_dpi=262 androidboot.lcd_density=262"
        );
    }

    // The Mac's power sources are read in the shared device layer, which only macOS builds.
    #[cfg(target_os = "macos")]
    #[test]
    fn fr10_battery_saver_caps_the_guest_refresh_rate_in_low_power_mode() {
        use crate::power::from_power_sources;
        use dsa_host_core::guest_refresh::refresh_rate;
        let promotion = hz_from_mode_rate(120.0);
        let low_power = from_power_sources(None, &[], true).power_saver;
        assert_eq!(refresh_rate(promotion, low_power), 60);
        let normal = from_power_sources(None, &[], false).power_saver;
        assert_eq!(refresh_rate(promotion, normal), 120);
        assert_eq!(refresh_rate(hz_from_mode_rate(60.0), low_power), 60);
    }
}
