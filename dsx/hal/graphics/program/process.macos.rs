//! The graphics renderer process on macOS.
//!
//! It takes its end of the window manager's socket pair (`--window-manager <descriptor>`),
//! starts the gfxstream linked into it on MoltenVK, and serves the guest's graphics streams where
//! the subsystem has them come ([`Program::serve`]). For each frame it asks the window manager for the display's surface, which
//! arrives once by the window manager's Mach service (or is looked up by its global ID), and
//! has gfxstream copy the frame into it on the GPU. A frame gfxstream reads back is written
//! into the surface here. It ends when the window manager's connection closes.

use std::collections::HashMap;
use std::ffi::c_void;
use std::os::fd::RawFd;
use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use dsx_gfx_sys::EntryPoints;
use dsx_protocol::renderer::types::{
    envelope::Body, FrameDone, FramePath as Wire, Start, Started, Target,
};
use dsx_transport::fd_frames::{stream_at, FdConnection};
use dsx_transport::{Connection, TransportError};
use dsx_window::compositor::frame_display::task_display;
use dsx_window::compositor::surface::Surface;
use dsx_window::compositor::surface_port::receive_surfaces;

use crate::adapter::{FramePath, FrameSink, Renderer};
use crate::names::names;
use crate::supervise::{
    address_from, follow_device_state, open_renderer, RendererProcessMemory, WindowManagerLink,
    TEXTURES_PER_DISPLAY,
};

/// How long a surface handed over by Mach port may take to arrive after its `Target`.
const SURFACE_WAIT: Duration = Duration::from_millis(500);

/// What a subsystem's renderer program is.
pub struct Program {
    /// What it calls itself in its handshake.
    pub build: String,
    /// The gfxstream linked into it. Without one its windows show no frames.
    pub renderer: Option<&'static EntryPoints>,
    /// The window manager's Mach service, which hands the surfaces over.
    pub surfaces: String,
    /// The folder with the Vulkan loader, where the app has one.
    pub frameworks: Option<PathBuf>,
    /// The description of the Vulkan driver (MoltenVK's) for that loader, where the app has one.
    pub vulkan_driver: Option<PathBuf>,
    /// Serves the guest at places of its own, for a guest whose connections the window manager does
    /// not take.
    pub serve: fn(&Start, Option<&Arc<Renderer>>, &Arc<WindowManagerLink>),
}

/// Ends this process at once, without the libraries' teardown: a driver that hangs in it must
/// not keep a process whose peer is gone.
fn end_now(code: i32) -> ! {
    // SAFETY: ends this process.
    unsafe { libc::_exit(code) }
}

/// The surfaces the window manager sent over Mach, by texture ID, until a frame takes them.
#[derive(Default)]
struct Arrived {
    surfaces: Mutex<HashMap<u64, Surface>>,
    came: Condvar,
}

impl Arrived {
    fn take(&self, texture_id: u64) -> Option<Surface> {
        let deadline = Instant::now() + SURFACE_WAIT;
        let mut surfaces = self.surfaces.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if let Some(surface) = surfaces.remove(&texture_id) {
                return Some(surface);
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return None;
            }
            surfaces = self
                .came
                .wait_timeout(surfaces, left)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
    }
}

/// The surfaces one display's frames go into, newest last, and the one its last frame went
/// into.
#[derive(Default)]
struct Held {
    surfaces: Vec<(u64, Surface)>,
    last: Option<u64>,
}

/// Where each display's frames go: the window manager's surfaces.
struct RemoteSink {
    link: Arc<WindowManagerLink>,
    arrived: Arc<Arrived>,
    held: Mutex<HashMap<u32, Held>>,
}

impl RemoteSink {
    /// The surface for display `display_id`'s next frame, asked of the window manager.
    fn surface(&self, display_id: u32, width: u32, height: u32, exact: bool) -> *mut c_void {
        let display = task_display(display_id);
        let held: Vec<u64> = self
            .held
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&display)
            .map(|held| held.surfaces.iter().map(|(id, _)| *id).collect())
            .unwrap_or_default();
        // No answer in time: this frame is dropped, and the surfaces held stay for the next.
        let Some(target) = self.link.target(display_id, width, height, exact, held) else {
            return std::ptr::null_mut();
        };
        self.take(display, &target)
    }

    fn take(&self, display_id: u32, target: &Target) -> *mut c_void {
        let mut all = self.held.lock().unwrap_or_else(|e| e.into_inner());
        if target.drop {
            all.remove(&display_id);
            return std::ptr::null_mut();
        }
        let held = all.entry(display_id).or_default();
        if let Some((_, surface)) = held
            .surfaces
            .iter()
            .find(|(id, _)| *id == target.texture_id)
        {
            held.last = Some(target.texture_id);
            return surface.as_raw();
        }
        let opened = if target.handle != 0 {
            Surface::lookup(target.handle as u32).ok()
        } else {
            self.arrived.take(target.texture_id)
        };
        let Some(surface) = opened else {
            return std::ptr::null_mut();
        };
        let raw = surface.as_raw();
        held.surfaces.push((target.texture_id, surface));
        while held.surfaces.len() > TEXTURES_PER_DISPLAY {
            held.surfaces.remove(0);
        }
        held.last = Some(target.texture_id);
        raw
    }

    /// The display's last frame is in its surface: the window manager is told.
    fn done(&self, display_id: u32, width: u32, height: u32) {
        let display_id = task_display(display_id);
        let texture_id = self
            .held
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&display_id)
            .and_then(|held| held.last);
        if let Some(texture_id) = texture_id {
            self.link.send(Body::FrameDone(FrameDone {
                display_id,
                texture_id,
                width,
                height,
            }));
        }
    }

    fn forget(&self, display_id: u32) {
        self.held
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&display_id);
    }
}

impl FrameSink for RemoteSink {
    fn pixels(&self, display_id: u32, width: u32, height: u32, rgba: &[u8]) {
        let raw = self.surface(display_id, width, height, false);
        if raw.is_null() {
            return;
        }
        let written = {
            let all = self.held.lock().unwrap_or_else(|e| e.into_inner());
            all.get(&task_display(display_id)).and_then(|held| {
                let last = held.last?;
                held.surfaces
                    .iter()
                    .find(|(id, _)| *id == last)
                    .map(|(_, surface)| surface.write_rgba(width, height, rgba))
            })
        };
        if let Some(Ok(())) = written {
            self.done(display_id, width, height);
        }
    }

    fn target(&self, display_id: u32, width: u32, height: u32) -> *mut c_void {
        self.surface(display_id, width, height, true)
    }

    fn copied(&self, display_id: u32, width: u32, height: u32) {
        self.done(display_id, width, height);
    }
}

fn memory() -> RendererProcessMemory {
    // SAFETY: zero is a valid rusage_info_v2, and the flavour matches the structure passed.
    let own = unsafe {
        let mut own: libc::rusage_info_v2 = std::mem::zeroed();
        let info = (&mut own as *mut libc::rusage_info_v2).cast();
        let process = std::process::id() as i32;
        (libc::proc_pid_rusage(process, libc::RUSAGE_INFO_V2, info) == 0).then_some(own)
    };
    RendererProcessMemory::of_this_process(
        own.map(|own| own.ri_resident_size / 1024),
        own.map(|own| own.ri_phys_footprint / 1024),
        None,
    )
}

/// Runs the renderer `program` for the window manager `args` names. Never returns.
pub fn run(program: Program, args: &[String]) -> ! {
    let own = names().program;
    let Some(fd) = address_from(args).and_then(|address| address.parse::<RawFd>().ok()) else {
        eprintln!("{own} draws the graphics of the guest's apps; the window manager starts it");
        end_now(2);
    };
    // SAFETY: ignoring a signal; a window manager gone mid-write ends this process by itself.
    unsafe {
        libc::signal(libc::SIGPIPE, libc::SIG_IGN);
    }
    // SAFETY: the window manager started this process with its end of the pair at `fd`.
    let stream = unsafe { stream_at(fd) };
    let Ok(mut connection) = FdConnection::new(stream) else {
        end_now(3);
    };
    let start = match open_renderer(&mut connection, &program.build) {
        Ok(start) => start,
        Err(why) => {
            eprintln!("{own}: {why}");
            end_now(4);
        }
    };
    let link = WindowManagerLink::new(Box::new(connection.sender()));
    let panics = Arc::clone(&link);
    std::panic::set_hook(Box::new(move |info| {
        panics.note(&format!("panic: {info}"));
    }));
    // The Vulkan loader finds MoltenVK through the bundle's driver description, unless the
    // environment names another.
    if std::env::var_os("VK_ICD_FILENAMES").is_none() {
        if let Some(driver) = &program.vulkan_driver {
            std::env::set_var("VK_ICD_FILENAMES", driver);
        }
    }

    let mut started = Started {
        process_id: std::process::id(),
        ..Started::default()
    };
    let arrived = Arc::new(Arrived::default());
    let filed = Arc::clone(&arrived);
    if let Err(why) = receive_surfaces(&program.surfaces, own, move |texture_id, surface| {
        filed
            .surfaces
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(texture_id, surface);
        filed.came.notify_all();
    }) {
        started.notes.push(format!(
            "{why}; the frame surfaces are found by their global IDs"
        ));
    }
    let sink = Arc::new(RemoteSink {
        link: Arc::clone(&link),
        arrived,
        held: Mutex::new(HashMap::new()),
    });
    let display = (start.display_width.max(1), start.display_height.max(1));
    let started_renderer = match program.renderer {
        Some(entry) => Renderer::start(
            entry,
            program.frameworks.as_deref(),
            display,
            Arc::clone(&sink) as Arc<dyn FrameSink>,
        ),
        None => Err("this renderer was built without gfxstream".to_string()),
    };
    let renderer = match started_renderer {
        Ok(renderer) => {
            started.frame_path = match renderer.frame_path() {
                FramePath::Gpu => Wire::Gpu,
                FramePath::ReadBack => Wire::ReadBack,
            } as i32;
            Some(Arc::new(renderer))
        }
        Err(why) => {
            started
                .notes
                .push(format!("{why}; task windows open but show no frames"));
            started.frame_path = Wire::Nowhere as i32;
            None
        }
    };
    if dsx_protocol::renderer::send(&mut connection, Body::Started(started)).is_err() {
        end_now(5);
    }
    // A lost device reaches the window manager the moment the renderer finds it, so it is
    // followed as a GPU reset (and the windows watched for frames that do not come back)
    // while the renderer makes its device again.
    if let Some(renderer) = &renderer {
        let watched = Arc::clone(renderer);
        let holding = Arc::clone(renderer);
        if let Err(why) = follow_device_state(
            Arc::clone(&link),
            Box::new(move || (watched.device_losses(), watched.device_generation())),
            Box::new(move || holding.guest_holders()),
            |changed| renderer.on_device_state(changed),
        ) {
            link.note(&format!(
                "the renderer's device state cannot be followed, so the window manager does \
                 not learn of a GPU reset: {why}"
            ));
        }
    }
    (program.serve)(&start, renderer.as_ref(), &link);

    loop {
        let frame = match connection.recv(None) {
            Ok(frame) => frame,
            Err(TransportError::Timeout) => continue,
            Err(_) => break,
        };
        let Ok(body) = dsx_protocol::renderer::decode_body(&frame) else {
            break;
        };
        match link.take(body) {
            Some(Body::ForgetDisplay(forget)) => {
                if let Some(renderer) = &renderer {
                    renderer.forget_display(forget.display_id);
                }
                sink.forget(forget.display_id);
            }
            Some(Body::MemoryRequest(asked)) => {
                link.send(Body::MemoryReport(memory().to_report(asked.request)));
            }
            Some(Body::Stop(_)) => break,
            _ => {}
        }
    }
    link.close();
    end_now(0)
}
