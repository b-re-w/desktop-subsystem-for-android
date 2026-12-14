//! A guest's own numbers for the windows of its tasks: how it measures a length, the density
//! it draws at on a monitor of a given scale, the smallest task its windows allow, what it
//! shows behind a splash, and how high the title bar of an app that draws its own is.
//!
//! They are facts about one guest's display and look, not rules of the window system, so the
//! window layer never holds them as constants. A subsystem fills a [`DisplayModel`] once, as a
//! `const`, and hands it to the code that sizes and dresses a task window
//! ([`window_sizing`](super::window_sizing), [`splash`](super::splash),
//! [`caption`](super::caption)). It is a few numbers and `Copy`, so a window keeps its own copy
//! and nothing is looked up or allocated for it.

/// The numbers one guest gives the window layer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DisplayModel {
    /// The density at which an app draws one pixel per density-independent pixel (the guest's
    /// default density): a length in dp is `dp x density / base_density` pixels.
    pub base_density: u32,
    /// The guest's density per unit of monitor scale, before rounding: the density a task
    /// draws at on a monitor is this times the monitor's scale
    /// ([`density_for_dpi`](super::window_sizing::density_for_dpi)).
    pub density_per_scale: u32,
    /// The guest's density on a monitor at a scale of 100%:
    /// [`density_for_dpi`](super::window_sizing::density_for_dpi) of
    /// [`BASE_DPI`](super::window_sizing::BASE_DPI). A density of 0 counts as this one.
    pub density_at_base_dpi: u32,
    /// The smallest a task window's client area gets, in density-independent pixels in each
    /// direction: the smallest task the guest's own windows let a user make.
    pub min_client_dp: u32,
    /// The splash background of a day theme that sets none, as `0xAARRGGBB`.
    pub day_background: u32,
    /// The splash background of a night theme that sets none, as `0xAARRGGBB`.
    pub night_background: u32,
    /// The splash icon's size in density-independent pixels: the size the guest's own splash
    /// screen shows an app's icon at, so the icon keeps its size when the guest's splash
    /// replaces the window's.
    pub icon_dp: u32,
    /// The least height of the title bar band of an app that draws its own title bar, as parts
    /// in density-independent pixels that are each turned into pixels as the guest turns a
    /// dimension: the parts of the tab strip of the guest's browsers, so their tabs fill the
    /// band and the window's icon and buttons stand in the middle of the tabs' row.
    pub app_drawn_band_dp: [u32; 2],
}

/// A guest with the numbers the tests' traces were taken with.
#[cfg(test)]
pub(crate) const TRACED: DisplayModel = DisplayModel {
    base_density: 160,
    density_per_scale: 131,
    density_at_base_dpi: 130,
    min_client_dp: 220,
    day_background: 0xFFFF_FFFF,
    night_background: 0xFF20_2124,
    icon_dp: 160,
    app_drawn_band_dp: [40, 2],
};
