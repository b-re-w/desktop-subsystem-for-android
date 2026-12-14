//! The panel indicator's icon: a symbolic status icon that the packages install.
#![cfg(target_os = "linux")]

use dsa_host_linux::shell::status_item::{TRAY_ICON_NAME, TRAY_ICON_PATH};

#[test]
fn fr17_the_panel_icon_is_a_symbolic_status_icon_that_is_installed() {
    assert!(TRAY_ICON_NAME.ends_with("-symbolic"), "{TRAY_ICON_NAME}");
    assert_eq!(
        TRAY_ICON_PATH,
        format!("icons/hicolor/scalable/status/{TRAY_ICON_NAME}.svg")
    );
    let here = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let svg = std::fs::read_to_string(here.join("settings/data").join(TRAY_ICON_PATH))
        .unwrap_or_else(|e| panic!("{TRAY_ICON_PATH}: {e}"));
    assert!(svg.contains("<svg") && svg.contains("viewBox=\"0 0 16 16\""));
    // The panel recolours a symbolic icon by its fill: one fill colour, no strokes.
    assert!(svg.contains("fill=\"#bebebe\"") && !svg.contains("stroke"));
    let packaging = std::fs::read_to_string(here.join("packaging/build-packages.sh")).unwrap();
    assert!(
        packaging.contains("data/icons/hicolor/scalable/status/\"*.svg")
            && packaging.contains("/usr/share/icons/hicolor/scalable/status/\""),
        "the packages do not install the panel icon"
    );
}
