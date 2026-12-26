//! How fast the user's monitors refresh, which the guest's display follows: the fastest
//! monitor's rate, read from the host and handed to the guest's session.
//!
//! The session turns that rate into the one the guest's display runs at, by the guest's own
//! rule (the rates its display offers, the host's battery saver). What is shared is the
//! reading: which monitor counts ([`fastest`]) and how a display mode's rate and scale become
//! whole numbers ([`hz_from_mode_rate`], [`dpi_from_mode`]). The host says when its displays
//! changed; nothing reads them on a timer.
//!
//! Nothing here names a host operating system API. A host that reads its displays in one of the
//! subsystem's programs has its reading in its own adapter (`host`).

// The host's displays, read where a program runs in the user's login session.
#[cfg(target_os = "macos")]
#[path = "display_refresh.macos.rs"]
pub mod host;

/// The fastest of `rates`, in hertz, ignoring the zeros a platform gives for a rate it does
/// not know. `None` when none is known.
pub fn fastest(rates: impl IntoIterator<Item = u32>) -> Option<u32> {
    rates.into_iter().filter(|hz| *hz > 0).max()
}

/// A display mode's refresh rate as the host gives it, in whole hertz. A host gives 0, or no
/// number, for a display whose rate it does not name, which is no known rate.
pub fn hz_from_mode_rate(rate: f64) -> u32 {
    if !rate.is_finite() || rate < 1.0 {
        return 0;
    }
    rate.round().min(f64::from(u32::MAX)) as u32
}

/// The DPI a window on a display whose current mode is `pixel_width` pixels across `width`
/// points reports (96 is 100%): its backing scale factor. `None` when the mode names no size.
pub fn dpi_from_mode(pixel_width: usize, width: usize) -> Option<u32> {
    if pixel_width == 0 || width == 0 {
        return None;
    }
    let scale = pixel_width as f64 / width as f64;
    Some((scale * 96.0).round().clamp(1.0, f64::from(u32::MAX)) as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fr10_the_fastest_known_monitor_counts() {
        assert_eq!(fastest([60, 144, 0]), Some(144));
        assert_eq!(fastest([0, 0]), None);
        assert_eq!(fastest([]), None);
    }

    #[test]
    fn fr10_a_display_mode_rate_is_whole_hertz_and_zero_is_unknown() {
        assert_eq!(hz_from_mode_rate(120.0), 120);
        assert_eq!(hz_from_mode_rate(59.94), 60);
        assert_eq!(hz_from_mode_rate(0.0), 0);
        assert_eq!(hz_from_mode_rate(f64::NAN), 0);
    }

    #[test]
    fn fr4_a_display_modes_scale_is_its_dpi() {
        // A Retina display at 2x, a display at 1x, and one whose mode names no size.
        assert_eq!(dpi_from_mode(2880, 1440), Some(192));
        assert_eq!(dpi_from_mode(1920, 1920), Some(96));
        assert_eq!(dpi_from_mode(0, 0), None);
    }
}
