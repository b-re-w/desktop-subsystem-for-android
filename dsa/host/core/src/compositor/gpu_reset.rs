//! Keeping an app's window through a GPU reset (the shared core's), tested with Android's apps.

pub use dsx_window::compositor::gpu_reset::*;

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    use crate::compositor::task_windows::WindowChange;
    use crate::compositor::window_hosts::{FromHost, HostAction, HostId, ToHost, WindowHosts};
    use crate::tasks::AppInfo;

    const PLAY: &str = "com.android.vending";

    fn open(task_id: i32, package: &str) -> WindowChange {
        WindowChange::Open {
            task_id,
            package_name: package.into(),
            title: "Google Play Store".into(),
            width: 513,
            height: 914,
            focused: true,
        }
    }

    /// Window hosts with Play's window 9 open and its window program attached.
    fn attached(now: Instant) -> (WindowHosts, GpuResetWindows) {
        let mut hosts = WindowHosts::new();
        hosts.app(
            &AppInfo {
                package_name: PLAY.into(),
                label: "Google Play Store".into(),
                ..Default::default()
            },
            now,
        );
        let mut resets = GpuResetWindows::new();
        for change in resets.changes(vec![open(9, PLAY)]) {
            hosts.change(&change, now);
        }
        hosts.attached(HostId(1), PLAY, false, now);
        (hosts, resets)
    }

    fn carry_out(
        hosts: &mut WindowHosts,
        changes: &[WindowChange],
        now: Instant,
    ) -> Vec<HostAction> {
        changes
            .iter()
            .flat_map(|change| hosts.change(change, now))
            .collect()
    }

    #[test]
    fn nfr5_a_task_that_ends_after_a_gpu_reset_keeps_its_window_and_its_program() {
        let now = Instant::now();
        let (mut hosts, mut resets) = attached(now);
        resets.gpu_reset(now);
        let later = now + Duration::from_secs(16);
        let outcome = resets.guest_changes(vec![WindowChange::Close { task_id: 9 }], later);
        assert!(outcome.changes.is_empty());
        assert_eq!(outcome.relaunch, vec![PLAY.to_string()]);
        assert_eq!(outcome.kept, vec![9]);
        // Nothing reaches the window program: no close, and no end of its connection.
        assert!(carry_out(&mut hosts, &outcome.changes, later).is_empty());
        assert_eq!(hosts.tasks_of(HostId(1)), vec![9]);
        assert!(resets.is_kept(9));
    }

    #[test]
    fn nfr5_the_apps_new_task_takes_the_kept_window_over() {
        let now = Instant::now();
        let (mut hosts, mut resets) = attached(now);
        resets.report(FromHost::Resized {
            task_id: 9,
            width: 1166,
            height: 1033,
        });
        resets.gpu_reset(now);
        resets.guest_changes(vec![WindowChange::Close { task_id: 9 }], now);
        let outcome = resets.guest_changes(
            vec![
                open(14, PLAY),
                WindowChange::Retitle {
                    task_id: 14,
                    title: "Play".into(),
                },
            ],
            now + Duration::from_secs(3),
        );
        assert_eq!(outcome.adopted, vec![(14, Some((1166, 1033)))]);
        // No second window: the kept one shows the new task and takes its title.
        assert_eq!(
            outcome.changes,
            vec![
                WindowChange::ShownTask {
                    task_id: 9,
                    shown_task_id: 14
                },
                WindowChange::Retitle {
                    task_id: 9,
                    title: "Google Play Store".into()
                },
                WindowChange::Retitle {
                    task_id: 9,
                    title: "Play".into()
                },
            ]
        );
        let actions = carry_out(&mut hosts, &outcome.changes, now);
        assert!(actions
            .iter()
            .all(|action| !matches!(action, HostAction::Disconnect { .. })));
        assert_eq!(hosts.tasks_of(HostId(1)), vec![9]);
        // The window program is told which task its window shows now.
        assert!(actions.contains(&HostAction::Send {
            host: HostId(1),
            message: ToHost::ShownTask {
                task_id: 9,
                shown_task_id: 14
            }
        }));
        // The window's reports reach the new task, and the task's changes the window.
        assert_eq!(
            resets.report(FromHost::Focus {
                task_id: 9,
                focused: true
            }),
            Report::Task(FromHost::Focus {
                task_id: 14,
                focused: true
            })
        );
        assert_eq!(resets.window_of(14), 9);
        assert_eq!(
            resets.changes(vec![WindowChange::Close { task_id: 14 }]),
            vec![WindowChange::Close { task_id: 9 }]
        );
    }

    #[test]
    fn nfr5_a_task_that_ends_long_after_a_reset_closes_its_window() {
        let now = Instant::now();
        let (_, mut resets) = attached(now);
        let outcome = resets.guest_changes(vec![WindowChange::Close { task_id: 9 }], now);
        assert_eq!(outcome.changes, vec![WindowChange::Close { task_id: 9 }]);
        let (_, mut resets) = attached(now);
        resets.gpu_reset(now);
        let outcome = resets.guest_changes(
            vec![WindowChange::Close { task_id: 9 }],
            now + RESET_GRACE + Duration::from_secs(1),
        );
        assert_eq!(outcome.changes, vec![WindowChange::Close { task_id: 9 }]);
        assert!(outcome.relaunch.is_empty());
    }

    #[test]
    fn nfr5_a_kept_window_closes_when_its_app_does_not_come_back() {
        let now = Instant::now();
        let (_, mut resets) = attached(now);
        resets.gpu_reset(now);
        resets.guest_changes(vec![WindowChange::Close { task_id: 9 }], now);
        assert!(resets.tick(now + RELAUNCH_WAIT / 2).is_empty());
        assert_eq!(
            resets.tick(now + RELAUNCH_WAIT),
            vec![WindowChange::Close { task_id: 9 }]
        );
        assert!(!resets.is_kept(9));
    }

    #[test]
    fn nfr3_a_kept_window_is_due_once_when_its_app_had_its_time() {
        let now = Instant::now();
        let (_, mut resets) = attached(now);
        assert_eq!(resets.next_due(), None, "nothing is kept");
        resets.gpu_reset(now);
        resets.guest_changes(vec![WindowChange::Close { task_id: 9 }], now);
        assert_eq!(resets.next_due(), Some(now + RELAUNCH_WAIT));
        resets.tick(now + RELAUNCH_WAIT);
        assert_eq!(resets.next_due(), None, "closed, nothing waits");
    }

    #[test]
    fn nfr5_the_user_can_close_a_kept_window() {
        let now = Instant::now();
        let (_, mut resets) = attached(now);
        resets.gpu_reset(now);
        resets.guest_changes(vec![WindowChange::Close { task_id: 9 }], now);
        assert_eq!(
            resets.report(FromHost::Dragging {
                task_id: 9,
                dragging: true
            }),
            Report::Dropped
        );
        assert_eq!(
            resets.report(FromHost::Closed { task_id: 9 }),
            Report::CloseKept(WindowChange::Close { task_id: 9 })
        );
        assert!(resets.tick(now + RELAUNCH_WAIT).is_empty());
    }

    #[test]
    fn nfr5_losing_the_guest_closes_the_kept_windows_too() {
        let now = Instant::now();
        let (_, mut resets) = attached(now);
        resets.gpu_reset(now);
        resets.guest_changes(vec![WindowChange::Close { task_id: 9 }], now);
        assert_eq!(resets.close_all(), vec![WindowChange::Close { task_id: 9 }]);
        assert!(!resets.is_kept(9));
    }
}
