//! Android's numbers for its task windows, which DSA hands to the shared core's window layer:
//! they are the constants the window code held before the move, so every size, density and
//! colour it works out is what it was.

use dsa_host_core::compositor::{splash, window_sizing};
use dsa_host_core::DISPLAY_MODEL;

#[test]
fn nfr12_androids_display_model_is_the_window_codes_old_constants() {
    assert_eq!(DISPLAY_MODEL.base_density, 160);
    assert_eq!(DISPLAY_MODEL.density_per_scale, 131);
    assert_eq!(DISPLAY_MODEL.density_at_base_dpi, 130);
    assert_eq!(DISPLAY_MODEL.min_client_dp, 220);
    assert_eq!(DISPLAY_MODEL.day_background, 0xFFFF_FFFF);
    assert_eq!(DISPLAY_MODEL.night_background, 0xFF20_2124);
    assert_eq!(DISPLAY_MODEL.icon_dp, 160);
    // The old paths give the same values.
    assert_eq!(window_sizing::BASE_DENSITY, 160);
    assert_eq!(window_sizing::DENSITY_AT_BASE_DPI, 130);
    assert_eq!(window_sizing::MIN_CLIENT_DP, 220);
}

#[test]
fn fr4_androids_densities_and_sizes_are_unchanged() {
    for (dpi, density) in [
        (96, 130),
        (120, 164),
        (144, 196),
        (168, 228),
        (192, 262),
        (240, 328),
        (288, 392),
    ] {
        assert_eq!(window_sizing::density_for_dpi(dpi), density, "{dpi} dpi");
    }
    assert_eq!(
        window_sizing::density_for_dpi(96),
        window_sizing::DENSITY_AT_BASE_DPI
    );
    assert_eq!(window_sizing::min_client_size(96, None, None), (179, 179));
    assert_eq!(window_sizing::min_client_size(192, None, None), (360, 360));
    assert_eq!(splash::background(false), 0xFFFF_FFFF);
    assert_eq!(splash::background(true), 0xFF20_2124);
    assert_eq!(splash::icon_edge((1000, 800), 96, 512), 130);
    assert_eq!(splash::icon_edge((1000, 800), 192, 512), 262);
}
