//! DSA's own notification area icon: the drawing for each taskbar theme, at every size.

use dsa_host_windows::tray_icon::{
    png_for, TaskbarTheme, FOR_DARK_TASKBAR, FOR_LIGHT_TASKBAR, SIZES,
};

fn png_side(png: &[u8]) -> u32 {
    assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n", "not a PNG image");
    u32::from_be_bytes(png[16..20].try_into().unwrap())
}

#[test]
fn fr17_the_tray_icon_follows_the_taskbar_theme_value() {
    assert_eq!(
        TaskbarTheme::from_system_uses_light_theme(Some(1)),
        TaskbarTheme::Light
    );
    assert_eq!(
        TaskbarTheme::from_system_uses_light_theme(Some(0)),
        TaskbarTheme::Dark
    );
    // No value is Windows 11's default, the dark taskbar.
    assert_eq!(
        TaskbarTheme::from_system_uses_light_theme(None),
        TaskbarTheme::Dark
    );
    assert_eq!(TaskbarTheme::Light.icon_file(), FOR_LIGHT_TASKBAR);
    assert_eq!(TaskbarTheme::Dark.icon_file(), FOR_DARK_TASKBAR);
    assert_ne!(FOR_LIGHT_TASKBAR, FOR_DARK_TASKBAR);
}

#[test]
fn fr17_the_tray_icon_holds_every_scale_size() {
    for theme in [TaskbarTheme::Light, TaskbarTheme::Dark] {
        let images = dsa_exe_resources::parse_ico(theme.icon_file()).expect("a readable .ico");
        let mut sides: Vec<u32> = images
            .iter()
            .map(|image| match image.width {
                0 => 256,
                width => u32::from(width),
            })
            .collect();
        sides.sort_unstable();
        assert_eq!(sides, SIZES.to_vec(), "{theme:?}");
        // Each scale's small icon size gets its own image, not a scaled one.
        for size in SIZES {
            let png = png_for(theme, size).expect("an image");
            assert_eq!(png_side(&png), size, "{theme:?} at {size} px");
        }
        // A size between two images takes the next larger one.
        assert_eq!(png_side(&png_for(theme, 17).unwrap()), 20);
    }
}
