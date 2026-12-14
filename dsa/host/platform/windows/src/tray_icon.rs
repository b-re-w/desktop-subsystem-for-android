//! DSA's own notification area icon: which drawing goes on the taskbar, and at which size.
//!
//! The icon is a one colour line glyph, like the system's own tray glyphs, drawn twice: near
//! black for a light taskbar and white for a dark one. Which taskbar the user has is the
//! `SystemUsesLightTheme` value under `HKCU\Software\Microsoft\Windows\CurrentVersion\Themes\
//! Personalize`; the icon's window reads it again when Windows sends `WM_SETTINGCHANGE` with
//! `ImmersiveColorSet`, so the icon changes with the theme without being polled.
//!
//! The `.ico` files are rendered by `dsa/brand/generate.py` from the glyph's SVG masters, one
//! image per small icon size from 100 % to 300 % scale, so no size is scaled from another.

/// The icon for a light taskbar.
pub const FOR_LIGHT_TASKBAR: &[u8] = include_bytes!("../resources/icons/tray-light.ico");
/// The icon for a dark taskbar.
pub const FOR_DARK_TASKBAR: &[u8] = include_bytes!("../resources/icons/tray-dark.ico");

/// The sizes each icon holds: the small icon size at 100, 125, 150, 175, 200, 225, 250 and
/// 300 % scale, and the 64 and 256 px images every DSA icon holds.
pub const SIZES: [u32; 10] = [16, 20, 24, 28, 32, 36, 40, 48, 64, 256];

/// The colour of the taskbar the icon sits on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskbarTheme {
    Light,
    Dark,
}

impl TaskbarTheme {
    /// The theme from the `SystemUsesLightTheme` value: 1 is a light taskbar. A value that is
    /// missing or anything else is the dark taskbar, Windows 11's default.
    pub fn from_system_uses_light_theme(value: Option<u32>) -> TaskbarTheme {
        match value {
            Some(1) => TaskbarTheme::Light,
            _ => TaskbarTheme::Dark,
        }
    }

    /// The `.ico` drawn for this taskbar.
    pub fn icon_file(self) -> &'static [u8] {
        match self {
            TaskbarTheme::Light => FOR_LIGHT_TASKBAR,
            TaskbarTheme::Dark => FOR_DARK_TASKBAR,
        }
    }
}

/// The PNG image of the icon for `theme` that the notification area shows at `size` pixels:
/// the image of that size, else the smallest larger one, else the largest. `None` when the
/// file cannot be read.
pub fn png_for(theme: TaskbarTheme, size: u32) -> Option<Vec<u8>> {
    let images = dsa_exe_resources::parse_ico(theme.icon_file()).ok()?;
    let side = |image: &dsa_exe_resources::IconImage| match image.width {
        0 => 256,
        width => u32::from(width),
    };
    images
        .iter()
        .filter(|image| side(image) >= size)
        .min_by_key(|image| side(image))
        .or_else(|| images.iter().max_by_key(|image| side(image)))
        .map(|image| image.data.clone())
}
