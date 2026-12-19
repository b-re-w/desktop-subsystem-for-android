//! A task window's UI Automation tree (the shared core's), with DSA's service behind it.

use std::sync::Arc;
use std::time::Duration;

pub use dsx_window::app_window::accessibility::*;

use dsa_host_core::follower::ServiceStarts;
use dsa_host_core::host_api::HostApiClient;
use dsa_transport::Connector;
use dsx_window::ui_automation::{TaskTrees, TreeWatch};

/// Dials the service's local API, once for each watch.
pub type ApiConnect = Arc<dyn Fn() -> Box<dyn Connector> + Send + Sync>;

/// DSA's service, as a task window's accessibility watch reaches it: the local API, dialled
/// once for each watch, and the service's starts, which the service manager says.
pub struct ServiceTaskTrees {
    connect: ApiConnect,
}

impl ServiceTaskTrees {
    /// The build the window host names itself by when it watches a tree.
    const BUILD: &'static str = "dsa-app-window accessibility";

    /// How long the watch waits for the service.
    const CONNECT: Duration = Duration::from_secs(5);

    /// Watches trees through the local API that `connect` dials.
    pub fn new(connect: ApiConnect) -> ServiceTaskTrees {
        ServiceTaskTrees { connect }
    }
}

impl TaskTrees for ServiceTaskTrees {
    fn starts(&self) -> Box<dyn ServiceStarts> {
        Box::new(crate::scm::ServiceStartWatch::new(crate::scm::SERVICE_NAME))
    }

    fn watch(&self, task_id: i32) -> Result<Box<dyn TreeWatch>, String> {
        let mut connector = (self.connect)();
        let stream = HostApiClient::connect(&mut *connector, Self::BUILD, Self::CONNECT)
            .and_then(|client| client.watch_accessibility(task_id))
            .map_err(|why| why.to_string())?;
        Ok(Box::new(
            crate::compositor::widget_automation::ServiceWatch(stream),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dsa_host_core::android_api::conformance::{FakeAndroids, RunningService};
    use dsa_host_core::host_api::{UserAndroid, UserAndroids};
    use dsa_host_core::queue::Bell;
    use dsa_transport::Stop;
    use dsx_window::ui_automation::TreeTurn;
    use std::time::Instant;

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
        let trees = ServiceTaskTrees::new(Arc::new(move || {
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
