//! The Text Services Framework of a task window (the shared core's).

pub use dsx_window::app_window::tsf::*;

#[cfg(test)]
mod tests {
    use super::*;
    use dsa_host_core::compositor::task_windows::TaskWindows;
    use dsa_host_core::compositor::task_windows::WindowChange;
    use dsa_host_core::ime::ImeCursor;
    use dsa_host_core::tasks::{Task, TaskEvent};
    use windows::Win32::Foundation::RECT;

    /// The candidate list of a task kept at the density of a main monitor at 100% (130 dpi),
    /// whose window is on a monitor at 125% (164 dpi) left of and above the main one.
    #[test]
    fn fr6_on_a_monitor_of_another_scale_the_candidate_list_stands_beside_the_cursor_shown() {
        let mut windows = TaskWindows::new();
        windows.apply(&TaskEvent::Updated(Task {
            task_id: 4,
            package_name: "com.example.notes".into(),
            label: "Notes".into(),
            density_dpi: 130,
            bounds: dsa_host_core::tasks::Bounds {
                left: 0,
                top: 0,
                right: 810,
                bottom: 1661,
            },
            ..Task::default()
        }));
        windows.window_dpi(4, 96);
        // The editor's cursor, 650 by 1300 task pixels in.
        let cursor = ImeCursor {
            left: 650,
            top: 1300,
            right: 652,
            bottom: 1365,
        };
        windows.apply(&TaskEvent::ImeCursor { task_id: 4, cursor });
        // The window moves to the 125% monitor and shows the task at 164 per 130: the window
        // hears the cursor where it now shows it.
        let (changes, _) = windows.window_dpi(4, 120);
        let shown = changes
            .iter()
            .find_map(|change| match change {
                WindowChange::ImeCursor { cursor, .. } => Some(*cursor),
                _ => None,
            })
            .expect("the cursor again at the new scale");
        assert_eq!((shown.left, shown.top), (820, 1640));
        // The client area's top left is at (-2900, -880) on the screen.
        let client = RECT {
            left: -2900,
            top: -880,
            right: -2900 + 1022,
            bottom: -880 + 2095,
        };
        let rect = cursor_on_screen(client, shown);
        assert_eq!((rect.left, rect.top), (-2080, 760));
        assert_eq!(rect.bottom - rect.top, 82);
        assert!(rect.right > rect.left);
        // At 1:1 it would have stood 170 pixels left of and 340 above the cursor shown.
        let unscaled = cursor_on_screen(client, cursor);
        assert_eq!((unscaled.left, unscaled.top), (-2250, 420));
    }
}
