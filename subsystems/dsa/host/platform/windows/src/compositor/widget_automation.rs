//! A widget window's UI Automation tree (the shared core's), with DSA's service behind it.

use std::sync::Mutex;
use std::time::{Duration, Instant};

pub use dsx_window::compositor::widget_automation::*;

use dsa_host_core::accessibility::ActionRequest;
use dsa_host_core::follower::ServiceStarts;
use dsa_host_core::queue::Bell;
use dsa_transport::Stop;
use dsx_window::ui_automation::{TreeSender, TreeTurn, TreeTurnFn, TreeWatch};

/// DSA's service, as the widget windows' accessibility watches reach it: the local API, dialled
/// one connection at a time, and the service's starts, which the service manager says.
pub struct ServiceTrees {
    connect: Mutex<Box<dyn dsa_transport::Connector>>,
}

impl ServiceTrees {
    /// The build a widget window names itself by when it watches a tree.
    const BUILD: &'static str = "dsa-wm widget accessibility";

    /// How long the watch waits for the service.
    const CONNECT: Duration = Duration::from_secs(5);

    /// Watches trees through the local API that `connect` dials.
    pub fn new(connect: Box<dyn dsa_transport::Connector>) -> ServiceTrees {
        ServiceTrees {
            connect: Mutex::new(connect),
        }
    }
}

impl WidgetTrees for ServiceTrees {
    fn starts(&self) -> Box<dyn ServiceStarts> {
        Box::new(crate::scm::ServiceStartWatch::new(crate::scm::SERVICE_NAME))
    }

    fn watch(&self, widget_id: i32) -> Result<Box<dyn TreeWatch>, String> {
        let client = {
            let mut connector = self.connect.lock().unwrap_or_else(|e| e.into_inner());
            dsa_host_core::host_api::HostApiClient::connect(
                &mut **connector,
                Self::BUILD,
                Self::CONNECT,
            )
        };
        let stream = client
            .and_then(|client| client.watch_widget_accessibility(widget_id))
            .map_err(|why| why.to_string())?;
        Ok(Box::new(ServiceWatch(stream)))
    }
}

/// A watch of a tree over DSA's local API.
pub struct ServiceWatch(pub dsa_host_core::host_api::AccessibilityStream);

/// Sends on a watch over DSA's local API.
pub struct ServiceSender<'a>(pub &'a mut dsa_host_core::host_api::AccessibilitySender);

impl TreeSender for ServiceSender<'_> {
    fn perform(&mut self, action: &ActionRequest) -> Result<(), String> {
        self.0.perform(action).map_err(|why| why.to_string())
    }

    fn set_listening(&mut self, listening: bool) -> Result<(), String> {
        self.0
            .set_listening(listening)
            .map_err(|why| why.to_string())
    }
}

impl TreeWatch for ServiceWatch {
    fn follow(
        self: Box<Self>,
        stop: &Stop,
        bell: &Bell,
        deadline: &mut dyn FnMut() -> Option<Instant>,
        turn: &mut TreeTurnFn<'_>,
    ) -> Result<TreeTurn, String> {
        use dsa_host_core::host_api::TreeTurn as ServiceTurn;
        self.0
            .follow(stop, bell, deadline, |sender, event| {
                let event = event.map(|event| event.map_err(|why| why.to_string()));
                match turn(&mut ServiceSender(sender), event) {
                    TreeTurn::Wait => ServiceTurn::Wait,
                    TreeTurn::Again => ServiceTurn::Again,
                    TreeTurn::End => ServiceTurn::End,
                }
            })
            .map(|turned| match turned {
                ServiceTurn::Wait => TreeTurn::Wait,
                ServiceTurn::Again => TreeTurn::Again,
                ServiceTurn::End => TreeTurn::End,
            })
            .map_err(|why| why.to_string())
    }
}
