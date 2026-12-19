//! Files and text an app drags out of its task window (the shared core's), with DSA's service
//! behind it.

use std::time::Duration;

pub use dsx_window::app_window::drag_source::*;

use dsa_host_core::drag::{
    DragChunk, DragConnection, DragOut, DragOutError, DragOutService, DragRead, OfferedDrag,
};
use dsa_host_core::host_api::HostApiClient;

use super::accessibility::ApiConnect;

/// DSA's service, as a task window asks it about drags out: the local API, dialled once for
/// each question.
pub struct ServiceDrags {
    connect: ApiConnect,
}

impl ServiceDrags {
    /// The build the window host names itself by when it drags out of a window.
    const BUILD: &'static str = "dsa-app-window drag";

    /// Asks through the local API that `connect` dials.
    pub fn new(connect: ApiConnect) -> ServiceDrags {
        ServiceDrags { connect }
    }
}

impl DragOutService for ServiceDrags {
    fn drag_out(&self, out: DragOut) -> Result<Option<OfferedDrag>, DragOutError> {
        let mut connector = (self.connect)();
        let mut client =
            HostApiClient::connect(&mut *connector, Self::BUILD, Duration::from_secs(5)).map_err(
                |error| {
                    DragOutError::Unreached(format!("the DSA service cannot be reached: {error}"))
                },
            )?;
        match client.drag_out(out) {
            Ok(Some(offer)) => Ok(Some((offer, Box::new(ServiceDrag(client))))),
            Ok(None) => Ok(None),
            Err(error) => Err(DragOutError::Failed(error.to_string())),
        }
    }
}

/// A drag on its connection to DSA's local API.
struct ServiceDrag(HostApiClient);

impl DragConnection for ServiceDrag {
    fn read_drag(&mut self, read: DragRead) -> Result<DragChunk, String> {
        self.0.read_drag(read).map_err(|why| why.to_string())
    }

    fn end_drag(&mut self, drag_id: u32, dropped: bool) -> Result<(), String> {
        self.0
            .end_drag(drag_id, dropped)
            .map_err(|why| why.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dsa_host_core::compositor::window_tasks::WindowTasks;
    use std::sync::{Arc, Mutex};

    /// Connects to the in-memory local API as one user.
    struct AsUser(dsa_transport::local::MemoryLocalConnector);

    impl dsa_transport::Connector for AsUser {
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

    #[test]
    fn nfr5_a_drag_out_of_a_window_taken_over_after_a_gpu_reset_asks_the_new_task() {
        use dsa_host_core::android_api::conformance::{FakeAndroids, RunningService};
        use dsa_host_core::compositor::window_hosts::ToHost;
        use dsa_host_core::host_api::{UserAndroids, UserGuest};
        // The task the fake Android has something to drag out of.
        const DRAGGING: i32 = 7;
        let (listener, connector) = dsa_transport::local::pair();
        let androids = Arc::new(FakeAndroids::default());
        let android = {
            let _ = androids.android("test-user");
            androids.of("test-user").expect("the user's Android")
        };
        android.start();
        let _service = RunningService::start(Box::new(listener), androids.clone());
        let api: ApiConnect = Arc::new(move || {
            Box::new(AsUser(connector.clone())) as Box<dyn dsa_transport::Connector>
        });
        let notes: Arc<Mutex<Vec<String>>> = Arc::default();
        let said = Arc::clone(&notes);
        let tasks = WindowTasks::new();
        let start = starter(
            Arc::new(ServiceDrags::new(api)),
            tasks.clone(),
            Arc::new(move |line: &str| said.lock().unwrap().push(line.to_string())),
            &crate::window_names::DSA_WINDOW_NAMES,
        );

        // Window 3 opened for a task that ended after a GPU reset; task 7 took it over.
        tasks.follow(&ToHost::ShownTask {
            task_id: 3,
            shown_task_id: DRAGGING,
        });
        // A handle no window has: the offer cannot reach a window, so the drag ends at once.
        let no_window = 0x7ff0_fff0_isize;
        start(
            no_window,
            DragOut {
                task_id: 3,
                x: 10.0,
                y: 20.0,
                tool: dsa_protocol::control::PointerTool::Mouse as i32,
                pointer_id: 0,
            },
        );
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        loop {
            let dragged =
                notes.lock().unwrap().iter().any(|line| {
                    line.starts_with(&format!("task {DRAGGING}: 2 item(s) dragged out"))
                });
            if dragged {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "the drag never asked task {DRAGGING}: {:?}",
                notes.lock().unwrap()
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}
