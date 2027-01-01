//! The graphics renderer in a process of its own on macOS: `dsa-gfx`.
//!
//! The window manager (`dsa-wm`) used to load gfxstream itself, so a crash in the renderer or
//! in MoltenVK under it ended the window manager and every app window with it. Now the window
//! manager starts `dsa-gfx` from beside itself ([`client`]); the renderer process ([`process`]),
//! which has gfxstream linked into it, serves the guest's graphics streams that the agent relays to
//! its Unix sockets, and copies each task's frames on the GPU into the window manager's
//! `IOSurface`s. Both sides are the shared core's; here is what `dsa-gfx` is ([`run`]).
//!
//! A surface crosses once: as a Mach port through the window manager's Mach service (the
//! renderer says hello to it, as the window hosts do), or, where there is no service, as a
//! global surface found by its ID. Every later frame names it by its ID; nothing crosses the
//! CPU. When the renderer ends, the window manager and the app windows stay with their last
//! frame, and the window manager starts it again (see
//! [`dsa_host_core::renderer::supervise`]); the guest's streams drop with the old process and
//! the guest connects again.

use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use dsa_host_core::compositor::GraphicsStreamKind;
use dsa_host_core::device_names as device;
use dsa_host_core::renderer::{use_name, WindowManagerLink};
use dsa_protocol::renderer::types::Start;
use dsx_gfx_sys::EntryPoints;
pub use dsx_renderer::{adapter, client, process};

use self::adapter::Renderer;
use crate::launchd::WM_LABEL;
use crate::wm::run::{bundled_frameworks, bundled_vulkan_driver};

/// Runs `dsa-gfx` for the window manager `args` names, with `renderer` the gfxstream renderer
/// linked into this program (`dsx_gfx_sys::linked!`); a program built without it passes `None`,
/// and its task windows show no frames. Never returns.
pub fn run(args: &[String], renderer: Option<&'static EntryPoints>) -> ! {
    use_name();
    let program = process::Program {
        build: format!("dsa-gfx {}", crate::VERSION),
        renderer,
        surfaces: WM_LABEL.to_owned(),
        frameworks: bundled_frameworks(),
        vulkan_driver: bundled_vulkan_driver(),
        serve,
    };
    process::run(program, args)
}

/// Serves Android's streams on the relay sockets `start` names, and the graphics memory its kernel
/// lends, on a socket beside them.
fn serve(start: &Start, renderer: Option<&Arc<Renderer>>, link: &Arc<WindowManagerLink>) {
    let stop = Arc::new(AtomicBool::new(false));
    for (kind, socket) in [
        (GraphicsStreamKind::Command, &start.command_socket),
        (GraphicsStreamKind::ProcessPipe, &start.process_pipe_socket),
    ] {
        if socket.is_empty() {
            continue;
        }
        let served = crate::wm::graphics::serve(
            PathBuf::from(socket),
            kind,
            renderer.cloned(),
            Arc::clone(&stop),
        );
        if let Err(why) = served {
            link.note(&why);
        }
    }
    // A guest whose kernel is a program of this Mac lends the renderer its graphics memory, on a
    // socket beside the streams'.
    if let (Some(renderer), Some(folder)) = (renderer, Path::new(&start.command_socket).parent()) {
        let place = dsa_host_unix::kernel_link::place(folder, device::GRAPHICS_MEMORY);
        let notes = Arc::clone(link);
        let log = Arc::new(move |line: &str| notes.note(line));
        let set = renderer.set_shared_memory();
        if let Err(why) = dsa_host_unix::graphics_memory_link::serve(&place, set, 0, log) {
            link.note(&format!(
                "graphics memory: host-visible memory goes through the stream: {why}"
            ));
        }
    }
}
