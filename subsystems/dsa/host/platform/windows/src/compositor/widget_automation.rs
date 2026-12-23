//! A widget window's UI Automation tree (the shared core's), with DSA's service behind it.

use std::sync::Mutex;
use std::time::Duration;

pub use dsx_window::compositor::widget_automation::*;

use dsa_host_core::follower::ServiceStarts;
use dsa_host_core::service_trees::ServiceWatch;
use dsx_window::ui_automation::TreeWatch;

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
