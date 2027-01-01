//! The graphics renderer in a process of its own: `dsa-gfx.exe`, which Task Manager shows as
//! "Graphics renderer for Android" ("Android용 그래픽 렌더러" on a Korean desktop, and in the
//! display language in each of DSA's interface languages).
//!
//! The window manager (`dsa-wm.exe`) used to load gfxstream itself, so a crash in the
//! renderer or in the GPU driver under it ended the window manager and every app window with
//! it. Now the window manager starts `dsa-gfx.exe` beside itself ([`dsx_renderer::client`]), and the renderer
//! process ([`dsx_renderer::process`]), which has gfxstream linked into it, runs on the render GPU the
//! window manager asks for, serves the guest's graphics streams the window manager takes on the
//! guest kernel's pipes and hands over, and copies each task's frames on the GPU into the Direct3D 11 textures the window manager
//! makes for the app windows.
//!
//! A texture crosses as an NT handle: the window manager duplicates its handle into the
//! renderer's process (it started the process, so it holds a handle to it) and sends the
//! value. The renderer opens it once and copies every later frame of the display into it,
//! waiting on the GPU for each copy before it says the frame is there; nothing crosses the
//! CPU. When the renderer ends, the window manager and the app windows stay with their last
//! frame, and the window manager starts the renderer again (see
//! [`dsa_host_core::renderer::supervise`]); the guest's streams drop with the old process and
//! the guest connects again to the new one. When the window manager ends without stopping the
//! renderer, the renderer waits for the next window manager, which takes it over
//! ([`adoption_pipe`])..
//!
//! All of that is the shared core's (`dsx_renderer`). Here is what is DSA's: what `dsa-gfx` is ([`run`]), the
//! pipes between it and the window manager ([`installed`]), and Android's connections, which the window
//! manager takes on its kernel's pipes ([`follow_kernel`], [`take_streams`]).

pub use dsx_renderer::words::*;

/// The renderer's program file, installed beside the window manager.
pub const RENDERER_EXE: &str = "dsa-gfx.exe";

#[cfg(windows)]
mod graphics_memory;
#[cfg(windows)]
pub use host::*;

#[cfg(windows)]
mod host {
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use dsa_host_core::accept_wait::accept_until_stopped;
    use dsa_host_core::android_presence::SharedPresence;
    use dsa_host_core::compositor::{GraphicsRenderer, GraphicsStreamKind};
    use dsa_host_core::device_names as device;
    use dsa_host_core::host_api::HostApiClient;
    use dsa_host_core::renderer::{use_name, RENDERER_PROGRAM};
    use dsa_transport::local::PeerIgnoringListener;
    use dsa_transport::{Connector, Listener, Stop, TransportError};
    use dsx_gfx_sys::EntryPoints;
    use dsx_renderer::adapter::GfxstreamAdapter;
    use dsx_renderer::client::{ProgramLauncher, RendererClient, RendererProcess, Ways};
    use dsx_renderer::process::{self, Program};

    use super::{graphics_memory, RENDERER_EXE};
    use crate::compositor::current_session;
    use crate::compositor::log::renderer_log;
    use crate::guest_address::{listening_again, pass_on, GuestAddress};
    use crate::guest_listener::{GuestBoundListener, GuestSlot};
    use crate::pipe::{
        current_user_only_sddl, NamedPipeConnector, NamedPipeListener, SameUserPipeConnector,
    };

    /// The devices of Android's kernel whose connections the window manager takes for the renderer.
    const STREAMS: [(GraphicsStreamKind, &str); 2] = [
        (GraphicsStreamKind::Command, device::GRAPHICS),
        (GraphicsStreamKind::ProcessPipe, device::GRAPHICS_PROCESS),
    ];

    /// The pipe a renderer whose window manager ended without stopping it waits on, for the next
    /// window manager in this session to take it over. One per session: one window manager runs
    /// in each.
    pub fn adoption_pipe() -> String {
        format!("dsa-gfx-adopt-{}", current_session())
    }

    /// Runs `dsa-gfx` for the window manager `args` names, with `renderer` the gfxstream
    /// renderer linked into this program (`dsx_gfx_sys::linked!`); a program built without it passes
    /// `None`, and its task windows show no frames. Never returns: the process ends when its window
    /// manager does.
    pub fn run(args: &[String], renderer: Option<&'static EntryPoints>) -> ! {
        use_name();
        let program = Program {
            build: format!("{RENDERER_PROGRAM} {}", crate::VERSION),
            renderer,
            connect: |pipe| {
                let name = pipe.to_owned();
                (SameUserPipeConnector { name })
                    .connect(Duration::from_secs(10))
                    .map_err(|why| why.to_string())
            },
            adopted: Some(|| listen(&adoption_pipe()).ok()),
            cap: graphics_memory_cap,
            guest: lend_from,
            color_buffers: || {
                crate::paths::UserRoot::current().map(|root| root.renderer_color_buffers())
            },
        };
        process::run(&program, args)
    }

    /// The cap the settings put on graphics memory, as the service says it; 0, no cap, when it
    /// cannot be asked.
    fn graphics_memory_cap() -> u64 {
        let mut api = NamedPipeConnector {
            name: crate::host_config::DEFAULT_PIPE_NAME.into(),
        };
        HostApiClient::connect(&mut api, "dsa-gfx graphics memory", Duration::from_secs(5))
            .and_then(|mut client| client.graphics_memory_cap())
            .unwrap_or_default()
    }

    /// Takes the graphics memory that the kernel of `guest` lends, once for each start of the kernel.
    fn lend_from(guest: &str, adapter: &Arc<GfxstreamAdapter>) {
        static SERVED: Mutex<Option<GuestAddress>> = Mutex::new(None);
        let warn = |line: String| renderer_log(b'W', &line);
        let Ok(guest) = guest.parse::<GuestAddress>() else {
            return warn(format!("{guest:?} is not where a guest runs"));
        };
        let Some(memory) = adapter.lent_memory() else {
            return;
        };
        let mut served = SERVED.lock().unwrap_or_else(|e| e.into_inner());
        if *served == Some(guest) {
            return;
        }
        match graphics_memory::serve(guest, memory) {
            Ok(()) => *served = Some(guest),
            Err(why) => warn(format!(
                "graphics memory: host-visible memory goes through the stream: {why}"
            )),
        }
    }

    /// Listens on the pipe `name`, which only this user opens.
    fn listen(name: &str) -> Result<Box<dyn Listener>, String> {
        let sddl = current_user_only_sddl().map_err(|e| format!("reading this user: {e}"))?;
        NamedPipeListener::bind(name, &sddl)
            .map(|pipe| Box::new(PeerIgnoringListener(pipe)) as _)
            .map_err(|e| format!("the renderer's pipe could not be opened: {e}"))
    }

    /// Listens on a pipe of one start of the renderer alone.
    fn listen_for_start() -> Result<(Box<dyn Listener>, String), String> {
        // The count is the process's, not one launcher's: two launchers in one process (as two
        // tests in one test program have) would otherwise name the same pipe.
        static PIPES: AtomicU64 = AtomicU64::new(0);
        let count = PIPES.fetch_add(1, Ordering::Relaxed) + 1;
        let name = format!(
            "{RENDERER_PROGRAM}-{}-{}-{count}",
            current_session(),
            std::process::id(),
        );
        Ok((listen(&name)?, name))
    }

    /// Starts `program` as the renderer, handing its process to `process`. It takes no renderer over: a
    /// test that starts its own must never take the user's.
    pub fn launcher(program: PathBuf, process: RendererProcess) -> ProgramLauncher {
        let ways = Ways {
            listen: Box::new(listen_for_start),
            adopt: None,
        };
        ProgramLauncher::new(program, process, ways)
    }

    /// The renderer installed beside this program. One that kept running after the window manager before
    /// this one ended is taken over before a new one is started.
    pub fn installed(process: RendererProcess) -> ProgramLauncher {
        let program = std::env::current_exe()
            .ok()
            .and_then(|exe| exe.parent().map(|dir| dir.join(RENDERER_EXE)))
            .unwrap_or_else(|| PathBuf::from(RENDERER_EXE));
        let mut launcher = launcher(program, process);
        launcher.ways.adopt = Some(Box::new(|wait| {
            let name = adoption_pipe();
            (SameUserPipeConnector { name })
                .connect_to_server(wait)
                .ok()
        }));
        launcher
    }

    /// The compositor's stream renderer once the renderer runs in its own process: the
    /// compositor never takes a stream itself (`Compositor::without_graphics_streams`), so this
    /// only closes one that reaches it.
    pub struct ServedByRenderer;

    impl GraphicsRenderer for ServedByRenderer {
        fn serve_stream(
            &self,
            _kind: GraphicsStreamKind,
            mut connection: Box<dyn dsa_transport::Connection>,
        ) -> Result<(), String> {
            connection.close();
            Err(format!(
                "the guest's graphics streams are served by {RENDERER_EXE}, not the window manager"
            ))
        }
    }

    /// Tells each renderer which kernel's streams it draws, from `vm` (the compositor's kernel slot): the
    /// one running now at once, a renderer that starts later as it connects, and every renderer
    /// again when the kernel changes. Nothing looks at the slot in between: the slot's change and
    /// the renderer's connection are what tell. When a renderer ends, the guest hears that it can connect
    /// again: its connections went with the renderer, and its pipes stay.
    pub fn follow_kernel(client: &Arc<RendererClient>, vm: &GuestSlot) {
        let tell = {
            let (client, slot) = (Arc::downgrade(client), vm.clone());
            // Of two changes told at once the newer one is told last.
            let telling = Mutex::new(());
            move || {
                if let Some(client) = client.upgrade() {
                    let _one = telling.lock().unwrap_or_else(|e| e.into_inner());
                    client.follow_guest(slot.get().map(|guest| guest.to_string()));
                }
            }
        };
        tell();
        vm.watch(tell);
        let (this, slot) = (Arc::downgrade(client), vm.clone());
        client.on_end(Box::new(move || {
            let Some(GuestAddress::Kernel(kernel, session)) = slot.get() else {
                return;
            };
            for (_, device) in STREAMS {
                if let (Err(why), Some(client)) =
                    (listening_again(kernel, session, device), this.upgrade())
                {
                    client.log_line(&format!(
                        "the guest is not told that its device {device} can be connected to \
                         again: {why}"
                    ));
                }
            }
        }));
    }

    /// Takes the guest's graphics connections in this process, where the guest's kernel is a
    /// program of this host, and gives each to the renderer. They wait here while no renderer
    /// runs, so `presence` has none run before Android's first one comes or while Android rests,
    /// and hears of each one that comes.
    /// Call it once, after [`follow_kernel`] with the same `vm`.
    pub fn take_streams(
        client: &Arc<RendererClient>,
        vm: &GuestSlot,
        presence: Arc<SharedPresence>,
    ) {
        presence.connections_wait(true);
        for (kind, device) in STREAMS {
            let (to, presence) = (Arc::downgrade(client), Arc::clone(&presence));
            let mut listener = GuestBoundListener::new(
                vm.clone(),
                Box::new(move |guest| {
                    let GuestAddress::Kernel(kernel, session) = guest;
                    let (client, presence) = (to.clone(), Arc::clone(&presence));
                    pass_on(kernel, session, device, move |handle| {
                        if let Some(client) = client.upgrade() {
                            client.stream_came(kind.into(), super::owned(handle));
                            presence.guest_asked();
                        }
                    })
                }),
            );
            let client = Arc::downgrade(client);
            let said = client.clone();
            let listening = std::thread::Builder::new()
                .name(format!("dsa-wm-{device}"))
                .spawn(move || {
                    let failed = |error: &TransportError| {
                        if let Some(client) = client.upgrade() {
                            client.log_line(&format!(
                                "the guest's connections to its device {device} cannot be \
                                 taken: {error}"
                            ));
                        }
                    };
                    // Nothing stops it before the process ends.
                    let _ = accept_until_stopped(&mut listener, &Stop::new(), failed, |_, _| {});
                });
            if let (Err(why), Some(client)) = (listening, said.upgrade()) {
                client.log_line(&format!(
                    "the guest's connections to its device {device} have no thread: {why}"
                ));
            }
        }
    }
}

/// `handle` as the standard library has it.
#[cfg(windows)]
fn owned(handle: crate::pipe::OwnedHandle) -> std::os::windows::io::OwnedHandle {
    use std::os::windows::io::FromRawHandle;
    let handle = std::mem::ManuallyDrop::new(handle);
    // SAFETY: an open handle, whose owner does not close it any more.
    unsafe { std::os::windows::io::OwnedHandle::from_raw_handle(handle.0 as _) }
}
