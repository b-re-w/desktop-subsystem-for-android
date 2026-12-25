//! `dsa-gfx`: the graphics renderer process on Linux.
//!
//! It takes its end of the compositor's socket pair (`--window-manager <descriptor>`), starts
//! the gfxstream linked into it on the GPU the user's render GPU setting asks for, and serves
//! the guest's graphics streams. Each GPU image it exports crosses to the compositor as a
//! dmabuf with a [`GpuImage`] message, each frame in one as a [`GpuFrame`]; a frame read back
//! crosses in a memfd with a [`PixelFrame`]. It ends when the compositor's connection closes.

use std::io::Write;
use std::os::fd::{AsFd, FromRawFd, OwnedFd, RawFd};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use dsa_host_core::memory::HostRole;
use dsa_host_core::renderer::{
    address_from, follow_device_state, open_renderer, RendererProcessMemory, WindowManagerLink,
};
use dsa_host_core::vsock_ports::device;
use dsa_host_unix::fd_frames::{stream_at, FdConnection, FdSender};
use dsa_host_unix::kernel_link::place;
use dsa_host_unix::kernel_process::GRAPHICS_DEVICES;
use dsa_host_unix::process::end_now;
use dsa_host_unix::user_link::UserLink;
use dsa_protocol::renderer::encode_body;
use dsa_protocol::renderer::types::{
    envelope::Body, FramePath as WireFramePath, GpuFrame as WireGpuFrame, GpuImage as WireGpuImage,
    PixelFrame, Started,
};
use dsa_transport::{Connection, TransportError};

use super::gpu_choice;
use crate::compositor::frames::{GpuFrame, GpuImage};
use crate::compositor::gfxstream::{self, FramePath, Listen, Renderer, RendererFrames};
use dsx_gfx_sys::EntryPoints;

/// What the renderer calls itself in its handshake.
pub fn build() -> String {
    format!("dsa-gfx {}", crate::VERSION)
}

/// The frames' way to the compositor.
struct RemoteFrames {
    link: Arc<WindowManagerLink>,
    sender: FdSender,
    on_gpu: bool,
}

/// A memfd holding `bytes`, to hand over with a message.
fn memfd_with(bytes: &[u8]) -> Option<OwnedFd> {
    // SAFETY: a new descriptor, owned from here on.
    let fd = unsafe { libc::memfd_create(c"dsa-frame".as_ptr(), libc::MFD_CLOEXEC) };
    if fd < 0 {
        return None;
    }
    // SAFETY: a descriptor nothing else owns.
    let fd = unsafe { OwnedFd::from_raw_fd(fd) };
    let mut file = std::fs::File::from(fd);
    file.write_all(bytes).ok()?;
    Some(OwnedFd::from(file))
}

impl RendererFrames for RemoteFrames {
    fn takes_dmabufs(&self) -> bool {
        self.on_gpu
    }

    fn dmabuf(&self, image: GpuImage, fd: OwnedFd) -> bool {
        let message = encode_body(Body::GpuImage(WireGpuImage {
            display_id: image.display_id,
            slot: image.slot,
            width: image.width,
            height: image.height,
            stride: image.stride,
            offset: image.offset,
            fourcc: image.fourcc,
            modifier: image.modifier,
        }));
        // The compositor gets a descriptor of its own; this one closes when it goes.
        self.sender.send_with_fds(&message, &[fd.as_fd()]).is_ok()
    }

    fn dmabuf_frame(&self, display_id: u32, frame: GpuFrame) {
        self.link.send(Body::GpuFrame(WireGpuFrame {
            display_id,
            slot: frame.slot,
            width: frame.width,
            height: frame.height,
            has_damage: frame.damage.is_some(),
            damage_left: frame.damage.map_or(0, |d| d[0]),
            damage_top: frame.damage.map_or(0, |d| d[1]),
            damage_right: frame.damage.map_or(0, |d| d[2]),
            damage_bottom: frame.damage.map_or(0, |d| d[3]),
        }));
    }

    fn pixels(&self, display_id: u32, width: u32, height: u32, rgba: &[u8]) {
        let Some(memfd) = memfd_with(rgba) else {
            return;
        };
        let message = encode_body(Body::PixelFrame(PixelFrame {
            display_id,
            width,
            height,
        }));
        let _ = self.sender.send_with_fds(&message, &[memfd.as_fd()]);
    }
}

/// What this process holds, with gfxstream's own count.
fn memory(renderer: Option<&Renderer>) -> RendererProcessMemory {
    let own = crate::memory::process(std::process::id(), HostRole::Renderer);
    RendererProcessMemory::of_this_process(
        own.as_ref().map(|p| p.working_set_kb),
        own.as_ref().map(|p| p.private_kb),
        renderer.and_then(Renderer::memory),
    )
}

/// Serves the graphics streams of the guest whose kernel is a program of this host, at their
/// places in `folder`, for as long as the process runs. `log` hears what was not served.
pub fn serve_streams(
    renderer: &Arc<Renderer>,
    folder: &Path,
    log: &Arc<dyn Fn(&str) + Send + Sync>,
) {
    for (name, port) in GRAPHICS_DEVICES {
        let (renderer, failed) = (Arc::clone(renderer), Arc::clone(log));
        let served = UserLink::bind(&place(folder, name)).and_then(|link| {
            link.serve(
                "dsa-gfx-stream",
                move |stream| {
                    renderer.serve(port, OwnedFd::from(stream));
                    Ok(())
                },
                move |why| failed(&format!("graphics: {why}")),
            )
            .map_err(|why| why.to_string())
        });
        if let Err(why) = served {
            log(&format!(
                "graphics: the guest's {name} is not served: {why}"
            ));
        }
    }
}

/// Serves that guest in `folder`: its graphics streams, and the graphics memory it lends the
/// renderer whose way to take it is `set`.
fn serve_kernel(
    renderer: &Arc<Renderer>,
    folder: &Path,
    set: dsx_hal::lent_graphics::SetSharedMemory,
    log: &Arc<dyn Fn(&str) + Send + Sync>,
) {
    serve_streams(renderer, folder, log);
    let memory = place(folder, device::GRAPHICS_MEMORY);
    if let Err(why) = dsa_host_unix::graphics_memory_link::serve(&memory, set, 0, Arc::clone(log)) {
        log(&format!(
            "graphics memory: host-visible memory goes through the stream: {why}"
        ));
    }
}

/// Runs the renderer for the compositor `args` names, with `renderer` the gfxstream renderer
/// linked into this program (`dsx_gfx_sys::linked!`); a program built without it passes `None`,
/// and its task windows show no frames. Never returns: the process ends with its compositor.
pub fn run(args: &[String], renderer: Option<&'static EntryPoints>) -> ! {
    run_in(args, renderer, crate::kernel_android::own_links())
}

/// [`run`], serving the guest in the folder `links`, or no guest's kernel for the reason there is
/// no such folder.
pub fn run_in(
    args: &[String],
    renderer: Option<&'static EntryPoints>,
    links: Result<PathBuf, String>,
) -> ! {
    let Some(fd) = address_from(args).and_then(|address| address.parse::<RawFd>().ok()) else {
        eprintln!(
            "dsa-gfx is the graphics renderer of Desktop Subsystem for Android; the compositor \
             starts it"
        );
        end_now(2);
    };
    // A compositor gone mid-write must not end the renderer with a signal; it ends by itself.
    // SAFETY: ignoring a signal.
    unsafe {
        libc::signal(libc::SIGPIPE, libc::SIG_IGN);
    }
    // SAFETY: the compositor started this process with its end of the socket pair at `fd`.
    let stream = unsafe { stream_at(fd) };
    let Ok(mut connection) = FdConnection::new(stream) else {
        end_now(3);
    };
    let start = match open_renderer(&mut connection, &build()) {
        Ok(start) => start,
        Err(why) => {
            eprintln!("dsa-gfx: {why}");
            end_now(4);
        }
    };
    let sender = connection.sender();
    let link = WindowManagerLink::new(Box::new(sender.clone()));
    let panics = Arc::clone(&link);
    std::panic::set_hook(Box::new(move |info| {
        let location = info
            .location()
            .map(|at| format!(" at {}:{}", at.file(), at.line()))
            .unwrap_or_default();
        panics.note(&format!("panic{location}: {info}"));
    }));

    let frames: Arc<dyn RendererFrames> = Arc::new(RemoteFrames {
        link: Arc::clone(&link),
        sender: sender.clone(),
        on_gpu: start.frames_on_gpu,
    });
    let gpu = gpu_choice(&start);
    let mut started = Started {
        process_id: std::process::id(),
        ..Started::default()
    };
    let set_shared_memory = renderer.map(|entry| entry.set_shared_graphics_memory);
    let started_renderer = match renderer {
        Some(entry) => Renderer::start(entry, gpu.as_ref(), frames),
        None => Err("this dsa-gfx was built without the gfxstream renderer".to_string()),
    };
    let renderer = match started_renderer {
        Ok(renderer) => {
            started.notes.extend(renderer.notes().iter().cloned());
            started.frame_path = match renderer.frame_path() {
                FramePath::Gpu => WireFramePath::Gpu,
                FramePath::ReadBack => WireFramePath::ReadBack,
            } as i32;
            Some(Arc::new(renderer))
        }
        Err(why) => {
            started
                .notes
                .push(format!("{why}; task windows open but show no frames"));
            started.frame_path = WireFramePath::Nowhere as i32;
            None
        }
    };
    if dsa_protocol::renderer::send(&mut connection, Body::Started(started)).is_err() {
        end_now(5);
    }
    if let Some(renderer) = &renderer {
        // A lost device reaches the compositor the moment the renderer finds it, so it is
        // followed as a GPU reset (and the windows watched for frames that do not come back)
        // while the renderer makes its device again.
        let watched = Arc::clone(renderer);
        let holding = Arc::clone(renderer);
        if let Err(why) = follow_device_state(
            Arc::clone(&link),
            Box::new(move || (watched.device_losses(), watched.device_generation())),
            Box::new(move || holding.guest_holders()),
            |changed| renderer.on_device_state(changed),
        ) {
            link.note(&format!(
                "the renderer's device state cannot be followed, so the compositor does not \
                 learn of a GPU reset: {why}"
            ));
        }
        let listen = Listen::from_env();
        let note = Arc::clone(&link);
        let log: Arc<dyn Fn(&str) + Send + Sync> = Arc::new(move |line: &str| note.note(line));
        for port in [start.command_port, start.process_pipe_port] {
            gfxstream::serve_port(Arc::clone(renderer), listen.clone(), port, log.clone());
        }
        if let Some(set) = set_shared_memory {
            match &links {
                Ok(folder) => serve_kernel(renderer, folder, set, &log),
                Err(why) => log(&format!("graphics: no guest's kernel is served: {why}")),
            }
        }
    }

    loop {
        let frame = match connection.recv(None) {
            Ok(frame) => frame,
            Err(TransportError::Timeout) => continue,
            Err(_) => break,
        };
        let Ok(body) = dsa_protocol::renderer::decode_body(&frame) else {
            link.note("the compositor sent something that is not a message; ending");
            break;
        };
        match link.take(body) {
            Some(Body::ForgetDisplay(forget)) => {
                if let Some(renderer) = &renderer {
                    renderer.forget_display(forget.display_id);
                }
            }
            Some(Body::MemoryRequest(asked)) => {
                let report = memory(renderer.as_deref()).to_report(asked.request);
                link.send(Body::MemoryReport(report));
            }
            Some(Body::Stop(_)) => break,
            _ => {}
        }
    }
    link.close();
    end_now(0)
}
