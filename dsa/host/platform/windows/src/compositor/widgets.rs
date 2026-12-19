//! The widgets of the user's Android, as borderless windows on the user's desktop (the shared
//! core's), with DSA's names, Android's display numbers, DSA's settings app and DSA's service
//! behind them.
//!
//! The window manager starts at sign-in, and it starts Android then when it is not running
//! ([`starts_android_at_sign_in`]): the first app opened after the computer starts does not
//! wait for Android to boot, and the widgets the service remembers come back.

use std::sync::Arc;

pub use dsa_host_core::widget_windows::geometry::*;
pub use dsa_host_core::widget_windows::service::{
    placed_report, reconfigure, starts_android_at_sign_in,
};
pub use dsx_window::compositor::widgets::*;

use dsa_host_core::widget_windows;
use dsa_transport::Connector;

use crate::compositor::log::{note, CompositorLogger};

/// What the window manager calls itself to the service.
const BUILD: &str = "dsa-wm widgets";

/// Shows the widgets of the user's Android until `stop`, reconnecting to the service
/// whenever the connection ends, with what it has to say in the window manager's log.
pub fn sync(
    connector: Box<dyn Connector>,
    windows: &mut dyn WidgetWindows,
    stop: dsa_transport::Stop,
    logger: Option<Arc<CompositorLogger>>,
) {
    let log: widget_windows::Log = Arc::new(move |line: &str| note(logger.as_deref(), line));
    widget_windows::sync(
        connector,
        &mut crate::scm::ServiceStartWatch::new(crate::scm::SERVICE_NAME),
        windows,
        &stop,
        BUILD,
        log,
    );
}

/// DSA's widget windows: DSA's window names, Android's display numbers, DSA's accessibility
/// trees and DSA's settings app.
#[cfg(windows)]
pub const DSA_WIDGET_LOOKS: WidgetLooks = WidgetLooks {
    names: &crate::window_names::DSA_WINDOW_NAMES,
    model: &dsa_host_core::DISPLAY_MODEL,
    trees: &crate::ui_automation::DSA_TREE_LOOKS,
    open_widget_picker: crate::compositor::hosts::open_widget_picker,
    open_app_page: crate::compositor::hosts::open_app_page,
};

#[cfg(test)]
mod tests {
    use super::*;
    use std::thread;
    use std::time::{Duration, Instant};

    use dsa_host_core::host_api::HostApiClient;
    use dsa_host_core::session::SessionState;
    use dsa_host_core::widgets::{self, Placement, WidgetProvider};

    #[test]
    fn fr10_the_window_manager_starts_a_stopped_android_at_sign_in() {
        assert!(starts_android_at_sign_in(SessionState::Stopped, true));
        for running in [
            SessionState::Starting,
            SessionState::Active,
            SessionState::Dozing,
            SessionState::Frozen,
        ] {
            assert!(!starts_android_at_sign_in(running, true), "{running:?}");
        }
    }

    #[test]
    fn fr2_sign_in_starts_android_only_when_the_user_wants_it() {
        assert!(starts_android_at_sign_in(SessionState::Stopped, true));
        assert!(!starts_android_at_sign_in(SessionState::Stopped, false));
        for running in [
            SessionState::Starting,
            SessionState::Active,
            SessionState::Dozing,
        ] {
            assert!(!starts_android_at_sign_in(running, false), "{running:?}");
        }
    }

    fn clock() -> WidgetProvider {
        WidgetProvider {
            provider: "com.example.clock/.ClockWidget".into(),
            package_name: "com.example.clock".into(),
            label: "Clock".into(),
            preview_png: Vec::new(),
            min_width_dp: 110,
            min_height_dp: 40,
            default_width_dp: 180,
            default_height_dp: 110,
            max_width_dp: 0,
            max_height_dp: 0,
            resize_mode: 3,
            needs_configuration: false,
            app_label: "Clock App".into(),
            reconfigurable: false,
        }
    }

    /// The 5 by 2 music widget that showed every one of these problems: resized only
    /// sideways, at least 369 dp wide.
    fn music() -> WidgetProvider {
        WidgetProvider {
            provider: "com.example.music/.Widget5x2".into(),
            package_name: "com.example.music".into(),
            label: "Music 5x2".into(),
            min_width_dp: 369,
            min_height_dp: 170,
            default_width_dp: 369,
            default_height_dp: 170,
            resize_mode: widgets::RESIZE_HORIZONTAL,
            ..clock()
        }
    }

    /// Choosing Widget settings in a widget's menu: the window's report goes through the
    /// window manager's watch to the service, which opens the widget's setup in Android for the
    /// same widget.
    #[test]
    fn fr12_a_widgets_settings_reach_android_through_the_service() {
        let settable = WidgetProvider {
            provider: "com.example.weather/.WeatherWidget".into(),
            reconfigurable: true,
            needs_configuration: true,
            ..clock()
        };
        // Choosing it: the window's report goes through the window manager's watch to the
        // service, which opens the widget's setup in Android for the same widget.
        use dsa_host_core::android_api::conformance::{FakeAndroids, RunningService};
        let wait = Duration::from_secs(10);
        let (listener, connector) = dsa_transport::local::pair();
        let androids = Arc::new(FakeAndroids::default());
        let _service = RunningService::start(Box::new(listener), androids.clone());
        let mut client =
            HostApiClient::connect(&mut connector.clone(), "test", wait).expect("connecting");
        client.start().expect("starting Android");
        let android = androids
            .androids
            .lock()
            .unwrap()
            .values()
            .next()
            .cloned()
            .expect("the caller's Android");
        android.widget_offer.lock().unwrap().push(settable.clone());
        let weather = client
            .add_widget(&settable.provider, wait)
            .expect("placing the widget");
        let windows = Scripted::default();
        windows
            .pending
            .lock()
            .unwrap()
            .push(WindowReport::Reconfigure {
                widget_id: weather.widget_id,
            });
        let stop = dsa_transport::Stop::new();
        let syncing = {
            let mut windows = windows.clone();
            let stop = stop.clone();
            thread::spawn(move || sync(Box::new(connector), &mut windows, stop, None))
        };
        let deadline = Instant::now() + wait;
        while android.widget_reconfigures.lock().unwrap().is_empty() {
            assert!(
                Instant::now() < deadline,
                "the widget's settings never reached Android"
            );
            thread::sleep(Duration::from_millis(10));
        }
        stop.stop();
        syncing.join().unwrap();
        assert_eq!(
            *android.widget_reconfigures.lock().unwrap(),
            vec![weather.widget_id]
        );
        assert!(
            windows
                .commands
                .lock()
                .unwrap()
                .iter()
                .any(|c| matches!(c, WindowCommand::Place(w) if w.widget_id == weather.widget_id)),
            "the widget's window was opened"
        );
    }

    /// Widget windows that record what the watch asks of them and hand it the reports a
    /// test gives them.
    #[derive(Clone, Default)]
    struct Scripted {
        commands: Arc<std::sync::Mutex<Vec<WindowCommand>>>,
        pending: Arc<std::sync::Mutex<Vec<WindowReport>>>,
        bell: Arc<std::sync::Mutex<Option<dsa_host_core::queue::Bell>>>,
    }

    impl WidgetWindows for Scripted {
        fn ring_on_reports(&mut self, bell: &dsa_host_core::queue::Bell) {
            *self.bell.lock().unwrap() = Some(bell.clone());
            if !self.pending.lock().unwrap().is_empty() {
                bell.ring();
            }
        }

        fn command(&mut self, command: WindowCommand) {
            self.commands.lock().unwrap().push(command);
        }

        fn reports(&mut self) -> Vec<WindowReport> {
            std::mem::take(&mut *self.pending.lock().unwrap())
        }
    }

    /// An edge resize reaches Android as the widget's new size: the window reports its new
    /// pixels and dp at the monitor's density, and the service hands that size to Android,
    /// which draws the widget at it. At 200% for the 5 by 2 music widget.
    #[test]
    fn fr12_an_edge_resize_reaches_android_as_the_widgets_new_size() {
        use dsa_host_core::android_api::conformance::{FakeAndroids, RunningService};
        use dsa_host_core::widgets::{WidgetSize, WidgetSizeOf as _};
        let dpi = 192;
        let provider = music();
        let (width, height) = window_size(
            &Placement {
                x: 0,
                y: 0,
                width_dp: 369,
                height_dp: 170,
                resized: false,
                stack: None,
            },
            dpi,
        );
        let window = (500, 300, 500 + width, 300 + height);
        let mut gesture = Gesture::Idle;
        let press = Press {
            hit: Hit::Right,
            editing: false,
            window,
            min: min_window_size(&provider, dpi),
            max: max_window_size(&provider, dpi),
        };
        let down = (window.2 - 2, window.1 + 50);
        gesture.press(press, down, Instant::now());
        let Step::ResizeTo(resized) = gesture.moved((down.0 + 160, down.1), (500, 300), (8, 8))
        else {
            panic!("the edge did not resize the window");
        };
        let report = placed_report(7, resized, dpi);
        let new_width = (resized.2 - resized.0) as u32;
        assert_eq!(new_width, width as u32 + 160);
        match &report {
            WindowReport::Placed {
                placement,
                width,
                height: h,
                density_dpi,
                ..
            } => {
                assert_eq!((*width, *h), (new_width, height as u32));
                assert_eq!(*density_dpi, android_density(dpi));
                assert_eq!((placement.x, placement.y), (500, 300));
                assert_eq!(placement.width_dp, dp_of_px(new_width as i32, dpi));
            }
            other => panic!("{other:?}"),
        }

        // Through the window manager's watch and the service, to Android.
        let wait = Duration::from_secs(10);
        let (listener, connector) = dsa_transport::local::pair();
        let androids = Arc::new(FakeAndroids::default());
        let _service = RunningService::start(Box::new(listener), androids.clone());
        let mut client =
            HostApiClient::connect(&mut connector.clone(), "test", wait).expect("connecting");
        client.start().expect("starting Android");
        let android = androids
            .androids
            .lock()
            .unwrap()
            .values()
            .next()
            .cloned()
            .expect("the caller's Android");
        android.widget_offer.lock().unwrap().push(provider.clone());
        let placed = client
            .add_widget(&provider.provider, wait)
            .expect("placing the widget");
        let report = placed_report(placed.widget_id, resized, dpi);
        let windows = Scripted::default();
        windows.pending.lock().unwrap().push(report);
        if let Some(bell) = windows.bell.lock().unwrap().as_ref() {
            bell.ring();
        }
        let stop = dsa_transport::Stop::new();
        let syncing = {
            let mut windows = windows.clone();
            let stop = stop.clone();
            thread::spawn(move || sync(Box::new(connector), &mut windows, stop, None))
        };
        let expected = WidgetSize::of_pixels(new_width, height as u32, android_density(dpi));
        let deadline = Instant::now() + wait;
        loop {
            let sizes = android.widget_sizes.lock().unwrap().clone();
            if sizes.contains(&(placed.widget_id, expected)) {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "Android was never told the new size {expected:?}; it was told {sizes:?}"
            );
            thread::sleep(Duration::from_millis(10));
        }
        stop.stop();
        syncing.join().unwrap();
        assert_eq!(expected.width_dp, dp_of_px(new_width as i32, dpi));
        assert_eq!(expected.height_dp, 170);
    }
}
