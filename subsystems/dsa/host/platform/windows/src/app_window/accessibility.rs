//! A task window's UI Automation tree (the shared core's), with DSA's service behind it.

use std::sync::Arc;

pub use dsx_window::app_window::accessibility::*;

pub use dsa_host_core::service_trees::{ApiConnect, ServiceTaskTrees};

/// The trees of the user's tasks through the local API that `connect` dials; the service
/// manager says when the service starts.
pub fn service_task_trees(connect: ApiConnect) -> ServiceTaskTrees {
    ServiceTaskTrees::new(
        connect,
        Arc::new(|| Box::new(crate::scm::ServiceStartWatch::new(crate::scm::SERVICE_NAME))),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use dsa_host_core::android_api::conformance::{FakeAndroids, RunningService};
    use dsa_host_core::host_api::{UserAndroids, UserGuest};
    use dsa_host_core::queue::Bell;
    use dsa_transport::{Connector, Stop};
    use dsx_window::ui_automation::{TaskTrees, TreeTurn};
    use std::time::{Duration, Instant};

    /// Connects to the in-memory local API as one user.
    struct AsUser(dsa_transport::local::MemoryLocalConnector);

    impl Connector for AsUser {
        fn connect(
            &mut self,
            _: Duration,
        ) -> Result<Box<dyn dsa_transport::Connection>, dsa_transport::TransportError> {
            self.0.connect_as(dsa_transport::local::Peer {
                user: "test-user".into(),
                administrator: false,
            })
        }
    }

    fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !done() {
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn fr18_a_task_windows_watch_reaches_the_users_android() {
        let (listener, connector) = dsa_transport::local::pair();
        let androids = Arc::new(FakeAndroids::default());
        let android = {
            let _ = androids.android("test-user");
            androids.of("test-user").expect("the user's Android")
        };
        android.start();
        let _service = RunningService::start(Box::new(listener), androids.clone());
        let trees = service_task_trees(Arc::new(move || {
            Box::new(AsUser(connector.clone())) as Box<dyn Connector>
        }));

        let watch = trees.watch(9).expect("watching task 9's tree");
        let stop = Stop::new();
        let thread = {
            let stop = stop.clone();
            std::thread::spawn(move || {
                let bell = Bell::new();
                let mut told = false;
                watch.follow(&stop, &bell, &mut || None, &mut |sender, event| {
                    if event.is_none() && !told {
                        told = sender.set_listening(true).is_ok();
                    }
                    TreeTurn::Wait
                })
            })
        };
        let watches = Arc::clone(&android.accessibility_watches);
        wait_until("task 9's tree to be watched", || {
            watches.lock().unwrap().contains(&(9, true))
        });
        let listening = Arc::clone(&android.accessibility_listening);
        wait_until("Android to hear a screen reader listens", || {
            listening.lock().unwrap().contains(&(9, true))
        });
        stop.stop();
        assert_eq!(thread.join().unwrap(), Ok(TreeTurn::End));
    }
}
