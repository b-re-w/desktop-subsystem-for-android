//! DSA's service, as a task window's accessibility watch reaches it on every host: the local
//! API, dialled once for each watch, and the service's starts, which each host has its own way
//! to hear of.

use std::sync::Arc;
use std::time::{Duration, Instant};

use dsa_protocol::queue::Bell;
use dsa_transport::{Connector, Stop};
use dsx_window::ui_automation::{TaskTrees, TreeSender, TreeTurn, TreeTurnFn, TreeWatch};

use crate::accessibility::ActionRequest;
use crate::follower::ServiceStarts;
use crate::host_api::{AccessibilitySender, AccessibilityStream, HostApiClient};

/// Dials the service's local API, once for each watch.
pub type ApiConnect = Arc<dyn Fn() -> Box<dyn Connector> + Send + Sync>;

/// Makes what tells a watch that the service has begun listening.
pub type StartsFactory = Arc<dyn Fn() -> Box<dyn ServiceStarts> + Send + Sync>;

/// The build a window host names itself by when it watches a tree.
const BUILD: &str = "dsa-app-window accessibility";

/// How long a watch waits for the service.
const CONNECT: Duration = Duration::from_secs(5);

/// The trees of the user's tasks, through DSA's service.
pub struct ServiceTaskTrees {
    connect: ApiConnect,
    starts: StartsFactory,
}

impl ServiceTaskTrees {
    /// Watches trees through the local API that `connect` dials, and waits for the service with
    /// what `starts` makes.
    pub fn new(connect: ApiConnect, starts: StartsFactory) -> ServiceTaskTrees {
        ServiceTaskTrees { connect, starts }
    }
}

impl TaskTrees for ServiceTaskTrees {
    fn starts(&self) -> Box<dyn ServiceStarts> {
        (self.starts)()
    }

    fn watch(&self, task_id: i32) -> Result<Box<dyn TreeWatch>, String> {
        let mut connector = (self.connect)();
        let stream = HostApiClient::connect(&mut *connector, BUILD, CONNECT)
            .and_then(|client| client.watch_accessibility(task_id))
            .map_err(|why| why.to_string())?;
        Ok(Box::new(ServiceWatch(stream)))
    }
}

/// A watch of a tree over DSA's local API.
pub struct ServiceWatch(pub AccessibilityStream);

/// Sends on a watch over DSA's local API.
struct ServiceSender<'a>(&'a mut AccessibilitySender);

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
        use crate::host_api::TreeTurn as ServiceTurn;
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
