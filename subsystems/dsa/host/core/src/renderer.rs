//! The graphics renderer in a process of its own, `dsa-gfx`, and the window manager that
//! starts it: the shared core's ([`dsx_renderer::supervise`]), with DSA's name for the renderer, and
//! running only while Android does ([`spawn_supervisor_for`]).

use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use dsa_protocol::renderer::types::{envelope::Body, GuestStreamKind, Start, Started};
use dsa_transport::{Connection, Stop as StopSignal};
use dsx_renderer::names::{use_names, Names};
use dsx_renderer::supervise;

use crate::android_presence::SharedPresence;
use crate::compositor;
use crate::queue::Bell;

pub use dsx_renderer::supervise::*;
/// What a guest's connection to the renderer is for, of any guest.
pub use dsx_renderer::GraphicsStreamKind;

/// The renderer's program name, without the platform's extension.
pub const RENDERER_PROGRAM: &str = "dsa-gfx";

static NAMES: Names = Names {
    program: RENDERER_PROGRAM,
};

/// Has the shared core call the renderer by its name in this process. What names it does this first.
pub fn use_name() {
    use_names(&NAMES);
}

/// [`supervise::restart_line`], for `dsa-gfx`.
pub fn restart_line(process_id: u32, reason: &str, wait: Duration, restarts: u64) -> String {
    use_name();
    supervise::restart_line(process_id, reason, wait, restarts)
}

/// [`supervise::renderer_line`], for `dsa-gfx`.
pub fn renderer_line(memory: Option<&RendererProcessMemory>) -> String {
    use_name();
    supervise::renderer_line(memory)
}

/// [`supervise::adopted_line`], for `dsa-gfx`.
pub fn adopted_line(process_id: u32) -> String {
    use_name();
    supervise::adopted_line(process_id)
}

/// [`supervise::open_renderer`], for `dsa-gfx`, whose first step this is.
pub fn open_renderer(connection: &mut dyn Connection, build: &str) -> Result<Start, String> {
    use_name();
    supervise::open_renderer(connection, build)
}

/// [`supervise::spawn_supervisor`], for `dsa-gfx`.
pub fn spawn_supervisor(
    launcher: Box<dyn RendererLauncher>,
    handler: Arc<dyn RendererHandler>,
    build: String,
    stop: StopSignal,
) -> std::io::Result<thread::JoinHandle<()>> {
    use_name();
    supervise::spawn_supervisor(launcher, handler, build, stop)
}

impl From<compositor::GraphicsStreamKind> for GraphicsStreamKind {
    fn from(kind: compositor::GraphicsStreamKind) -> Self {
        match kind {
            compositor::GraphicsStreamKind::Command => GraphicsStreamKind::Command,
            compositor::GraphicsStreamKind::ProcessPipe => GraphicsStreamKind::ProcessPipe,
        }
    }
}

/// [`told_kind`], read back by the renderer. `None` for the kinds that Android has none of, which its
/// window manager never tells it.
pub fn kind_told(kind: GuestStreamKind) -> Option<compositor::GraphicsStreamKind> {
    match kind {
        GuestStreamKind::Commands => Some(compositor::GraphicsStreamKind::Command),
        GuestStreamKind::Process => Some(compositor::GraphicsStreamKind::ProcessPipe),
        GuestStreamKind::Memory | GuestStreamKind::App => None,
    }
}

impl RendererWanted for SharedPresence {
    fn wanted(&self) -> bool {
        self.renderer_wanted()
    }
    fn changes_at(&self) -> Option<Instant> {
        self.wanted_changes_at()
    }
    fn ring_on_want_change(&self, bell: &Bell) {
        self.ring_on_change(bell);
    }
    fn settle(&self) {
        SharedPresence::settle(self);
    }
}

/// A handler that tells `presence` of the renderer: that the first one has started, or could
/// not, which ends the probe, and what the guest's processes have in the one that runs.
struct TellsPresence {
    inner: Arc<dyn RendererHandler>,
    presence: Arc<SharedPresence>,
}

impl RendererHandler for TellsPresence {
    fn start(&self) -> Start {
        self.inner.start()
    }
    fn connected(&self, started: &Started, link: &RendererLink) {
        self.inner.connected(started, link);
        self.presence.probe_done();
    }
    fn message(&self, body: Body, link: &RendererLink) {
        match body {
            Body::GraphicsHolders(held) => self.presence.hold(held.holders),
            body => self.inner.message(body, link),
        }
    }
    fn disconnected(&self) {
        // What the guest had in it is gone with it.
        self.presence.hold(Vec::new());
        self.inner.disconnected()
    }
    fn log(&self, line: &str) {
        self.inner.log(line)
    }
    fn start_failed(&self) {
        self.inner.start_failed();
        self.presence.probe_done();
    }
}

/// Runs [`supervise_while`] on a thread of its own, with the renderer running only while
/// `presence` says Android runs; the thread ends after `stop` comes. The first renderer
/// starts at once whatever Android's state (a probe): the window manager learns which GPU
/// and which Vulkan it has, and the service whether Android would have anything to draw on,
/// before anything asks; while Android is stopped it ends as soon as it has started.
pub fn spawn_supervisor_for(
    mut launcher: Box<dyn RendererLauncher>,
    handler: Arc<dyn RendererHandler>,
    build: String,
    stop: StopSignal,
    presence: Arc<SharedPresence>,
) -> std::io::Result<thread::JoinHandle<()>> {
    use_name();
    presence.probe();
    let handler = TellsPresence {
        inner: handler,
        presence: Arc::clone(&presence),
    };
    thread::Builder::new()
        .name("dsa-wm-renderer".into())
        .spawn(move || supervise_while(&mut *launcher, &handler, &build, &stop, &*presence))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nfr5_a_connection_is_what_the_window_manager_told_or_nothing_that_is_served() {
        for kind in [
            compositor::GraphicsStreamKind::Command,
            compositor::GraphicsStreamKind::ProcessPipe,
        ] {
            assert_eq!(kind_told(told_kind(kind.into())), Some(kind));
        }
        for other in [GuestStreamKind::Memory, GuestStreamKind::App] {
            assert_eq!(kind_told(other), None);
        }
    }
}
