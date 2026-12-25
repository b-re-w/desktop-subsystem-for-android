//! The desktop's outputs: what each says of itself, the scale a window has on it, and, for a
//! guest whose apps are told of the monitors, each one's place among the others.

use wayland_client::globals::GlobalListContents;
use wayland_client::protocol::wl_output::{self, Transform, WlOutput};
use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::{delegate_noop, Connection, Dispatch, Proxy, QueueHandle, WEnum};
use wayland_protocols::xdg::xdg_output::zv1::client::{
    zxdg_output_manager_v1::ZxdgOutputManagerV1,
    zxdg_output_v1::{self, ZxdgOutputV1},
};

use super::{Event, Output, State};
use crate::compositor::window_monitor::{DesktopMonitor, MonitorScreen};
use crate::compositor::window_sizing::BASE_DPI;
use crate::program_names::names;

/// An output, as the desktop says it.
pub(crate) struct Known {
    /// It said something: until then nothing is known of it.
    said: bool,
    /// How many pixels one of the desktop's units has, in whole numbers.
    scale: i32,
    /// The size of its mode, in pixels.
    mode: (i32, i32),
    /// Its current refresh rate, in millihertz.
    refresh: Option<i32>,
    /// It is seen turned by a quarter, so its mode's width is its height.
    turned: bool,
    /// The connector's name, which stays the output's.
    connector: String,
    /// Where it is among the outputs, and how large, in the desktop's units.
    place: (i32, i32),
    units: (i32, i32),
    output: WlOutput,
    /// What says its place; only for a guest that is told of it.
    about: Option<ZxdgOutputV1>,
}

impl Known {
    fn new(name: u32, output: WlOutput, about: Option<ZxdgOutputV1>) -> Known {
        Known {
            said: false,
            scale: 1,
            mode: (0, 0),
            refresh: None,
            turned: false,
            connector: format!("monitor-{name}"),
            place: (0, 0),
            units: (0, 0),
            output,
            about,
        }
    }

    fn whole_scale(&self) -> u32 {
        self.scale.max(1) as u32
    }

    fn look(&self) -> Look {
        Look {
            scale: self.whole_scale(),
            mode: self.mode,
            refresh: self.refresh.unwrap_or(0).max(0) as u32,
            turned: self.turned,
            place: self.place,
            units: self.units,
        }
    }
}

/// What an output's place among the others is worked out from.
#[derive(Debug, Clone, Copy, Default)]
struct Look {
    scale: u32,
    mode: (i32, i32),
    refresh: u32,
    turned: bool,
    place: (i32, i32),
    units: (i32, i32),
}

impl Look {
    /// The output called `id` as the core describes a monitor. The desktop has one plane of
    /// units for all its outputs; each output's place is given in its own pixels, as its size is.
    fn screen(self, id: &str) -> MonitorScreen {
        let (width, height) = if self.turned {
            (self.mode.1, self.mode.0)
        } else {
            self.mode
        };
        // The desktop's own scale of the output is its pixels over its units: a fraction, where
        // the desktop has those.
        let scale = if self.units.0 > 0 {
            f64::from(width) / f64::from(self.units.0)
        } else {
            f64::from(self.scale)
        };
        let at = |units: i32| (f64::from(units) * scale).round() as i32;
        let (left, top) = (at(self.place.0), at(self.place.1));
        let area = (left, top, left + width, top + height);
        MonitorScreen {
            monitor: DesktopMonitor {
                id: id.to_owned(),
                dpi: (f64::from(BASE_DPI) * scale).round() as u32,
                // A client is not told which one is the main output.
                main: false,
                // Nor where the desktop's own panels are.
                work: area,
            },
            area,
            refresh_mhz: self.refresh,
        }
    }
}

impl State {
    pub(crate) fn add_output(&mut self, registry: &WlRegistry, name: u32, version: u32) {
        let output = registry.bind::<WlOutput, _, _>(name, version.min(4), &self.qh, name);
        let about = (self.output_places.as_ref())
            .map(|manager| manager.get_xdg_output(&output, &self.qh, name));
        self.outputs.insert(name, Known::new(name, output, about));
    }

    /// The outputs that said what they are, each with its global name.
    fn known_outputs(&self) -> impl Iterator<Item = (u32, &Known)> + '_ {
        (self.outputs.iter())
            .filter(|(_, output)| output.said)
            .map(|(name, output)| (*name, output))
    }

    /// Each output, at the DPI of its scale: of the one its windows have there.
    pub(crate) fn output_monitors(&self) -> Vec<DesktopMonitor> {
        let whole = self.fractional_scales.is_none();
        self.known_outputs()
            .map(|(name, output)| DesktopMonitor {
                id: name.to_string(),
                dpi: if whole {
                    BASE_DPI * output.whole_scale()
                } else {
                    output.look().screen("").monitor.dpi
                },
                main: false,
                work: (0, 0, output.mode.0, output.mode.1),
            })
            .collect()
    }

    /// The scale of the output with global name `name`.
    pub(crate) fn output_scale(&self, name: u32) -> u32 {
        (self.outputs.get(&name)).map_or(1, Known::whole_scale)
    }

    /// The scale and the size in pixels of the first output, where what a client cannot place
    /// by an output is measured.
    pub(crate) fn first_output(&self) -> Option<(u32, (i32, i32))> {
        let (_, output) = self.known_outputs().next()?;
        Some((output.whole_scale(), output.mode))
    }

    /// The size of the first output, in logical units: the area a picture-in-picture
    /// window is placed against.
    pub(crate) fn work_area(&self) -> (i32, i32) {
        let Some((_, output)) = self.known_outputs().next() else {
            return (1920, 1080);
        };
        if output.units.0 > 0 {
            return output.units;
        }
        let scale = output.whole_scale() as i32;
        (output.mode.0 / scale, output.mode.1 / scale)
    }

    /// Records the fastest output's refresh rate for the service.
    fn record_refresh(&mut self) {
        let rates: Vec<i32> = (self.outputs.values())
            .filter_map(|output| output.refresh)
            .collect();
        if let Err(why) = self.output_records.refresh(rates) {
            names().log(&why);
        }
    }

    /// Records the outputs' scales and sizes for the service, and tells the session the scale
    /// of each, for the title bar band at each.
    fn record_outputs(&mut self) {
        let scales = (self.known_outputs())
            .map(|(_, output)| output.whole_scale())
            .collect();
        self.events.send(Event::Outputs(scales));
        let outputs = (self.known_outputs())
            .map(|(name, output)| Output {
                name,
                scale: output.scale,
                size: output.mode,
            })
            .collect();
        if let Err(why) = self.output_records.outputs(outputs) {
            names().log(&why);
        }
    }

    /// Tells the session where the outputs are, for a guest whose apps are told: once an output
    /// said all that changed of it.
    fn tell_screens(&self) {
        if self.output_places.is_none() {
            return;
        }
        let screens: Vec<_> = (self.outputs.values())
            .filter(|output| output.mode.0 > 0)
            .map(|output| output.look().screen(&output.connector))
            .collect();
        if !screens.is_empty() {
            self.events.send(Event::Screens(screens));
        }
    }
}

impl Dispatch<WlRegistry, GlobalListContents> for State {
    fn event(
        state: &mut Self,
        registry: &WlRegistry,
        event: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_registry::Event::Global {
                name,
                interface,
                version,
            } if interface == WlOutput::interface().name => {
                state.add_output(registry, name, version);
            }
            wl_registry::Event::GlobalRemove { name } => {
                let Some(gone) = state.outputs.remove(&name) else {
                    return;
                };
                if let Some(about) = &gone.about {
                    about.destroy();
                }
                if gone.output.version() >= 3 {
                    gone.output.release();
                }
                if gone.said {
                    state.record_outputs();
                }
                if gone.refresh.is_some() {
                    state.record_refresh();
                }
                state.tell_screens();
            }
            _ => {}
        }
    }
}

impl Dispatch<WlOutput, u32> for State {
    fn event(
        state: &mut Self,
        _: &WlOutput,
        event: wl_output::Event,
        name: &u32,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let Some(output) = state.outputs.get_mut(name) else {
            return;
        };
        output.said = true;
        match event {
            wl_output::Event::Geometry { transform, .. } => {
                output.turned = matches!(
                    transform,
                    WEnum::Value(
                        Transform::_90
                            | Transform::_270
                            | Transform::Flipped90
                            | Transform::Flipped270
                    )
                );
            }
            wl_output::Event::Scale { factor } => {
                output.scale = factor;
                state.record_outputs();
            }
            wl_output::Event::Mode {
                flags: WEnum::Value(flags),
                width,
                height,
                refresh,
            } if flags.contains(wl_output::Mode::Current) => {
                output.mode = (width, height);
                let news = output.refresh.replace(refresh) != Some(refresh);
                // An output that sends no scale has a scale of 1, known once it has a mode.
                state.record_outputs();
                if news {
                    state.record_refresh();
                }
            }
            wl_output::Event::Name { name } => output.connector = name,
            wl_output::Event::Done => state.tell_screens(),
            _ => {}
        }
    }
}

impl Dispatch<ZxdgOutputV1, u32> for State {
    fn event(
        state: &mut Self,
        about: &ZxdgOutputV1,
        event: zxdg_output_v1::Event,
        name: &u32,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let Some(output) = state.outputs.get_mut(name) else {
            return;
        };
        match event {
            zxdg_output_v1::Event::LogicalPosition { x, y } => output.place = (x, y),
            zxdg_output_v1::Event::LogicalSize { width, height } => output.units = (width, height),
            // From version 3 on the output's own `done` says it.
            zxdg_output_v1::Event::Done if about.version() < 3 => state.tell_screens(),
            _ => {}
        }
    }
}

delegate_noop!(State: ignore ZxdgOutputManagerV1);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lfr4_a_monitors_scale_is_its_pixels_over_the_desktops_units() {
        let look = Look {
            scale: 2,
            mode: (2880, 1800),
            units: (1920, 1200),
            place: (1920, 0),
            ..Look::default()
        };
        let screen = look.screen("DP-1");
        assert_eq!(
            (screen.monitor.id.as_str(), screen.monitor.dpi),
            ("DP-1", 144)
        );
        assert_eq!(screen.area, (2880, 0, 2880 + 2880, 1800));
        let turned = Look {
            turned: true,
            units: (1200, 1920),
            ..look
        };
        let (left, _, right, bottom) = turned.screen("DP-1").area;
        assert_eq!((right - left, bottom), (1800, 2880));
        // A desktop that does not say its units has whole scales.
        let whole = Look {
            units: (0, 0),
            ..look
        };
        assert_eq!(whole.screen("DP-1").monitor.dpi, 192);
    }
}
