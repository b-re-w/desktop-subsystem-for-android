//! Shared memory buffers (`wl_shm`) that a window's frames are copied into.

use std::io;
use std::os::fd::{AsFd, FromRawFd, OwnedFd};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use wayland_client::protocol::wl_surface::WlSurface;
use wayland_client::protocol::{wl_buffer::WlBuffer, wl_shm, wl_shm_pool::WlShmPool};
use wayland_client::QueueHandle;
use wayland_protocols::wp::viewporter::client::{
    wp_viewport::WpViewport, wp_viewporter::WpViewporter,
};

use super::State;
use crate::compositor::toplevel::Toplevel;

/// Says at which scale the buffer of `size` pixels is that `surface` shows next, one drawn at
/// the scale of the window `model`. A buffer names a whole scale itself; one between two whole
/// ones is said by the size it has on the desktop (`viewport`).
pub(crate) fn set_scale(
    surface: &WlSurface,
    viewport: &mut Option<WpViewport>,
    viewporter: Option<&WpViewporter>,
    qh: &QueueHandle<State>,
    model: &Toplevel,
    size: (u32, u32),
) {
    if model.has_whole_scale() {
        surface.set_buffer_scale(model.whole_scale() as i32);
        if let Some(viewport) = viewport {
            viewport.set_source(-1.0, -1.0, -1.0, -1.0);
            viewport.set_destination(-1, -1);
        }
        return;
    }
    // A window has such a scale only where the desktop has this too ([`State::open_window`]).
    let Some(viewporter) = viewporter else {
        return;
    };
    surface.set_buffer_scale(1);
    let viewport = viewport.get_or_insert_with(|| viewporter.get_viewport(surface, qh, ()));
    let (width, height) = model.to_logical(size);
    viewport.set_source(-1.0, -1.0, -1.0, -1.0);
    viewport.set_destination(width.max(1), height.max(1));
}

/// One `XRGB8888` buffer, mapped into this process.
pub struct ShmBuffer {
    pub buffer: WlBuffer,
    pool: WlShmPool,
    map: *mut u8,
    len: usize,
    pub size: (u32, u32),
    /// Whether the compositor still reads the buffer (between attach and `release`).
    pub busy: Arc<AtomicBool>,
    _fd: OwnedFd,
}

impl ShmBuffer {
    pub fn new(
        shm: &wl_shm::WlShm,
        qh: &QueueHandle<State>,
        size: (u32, u32),
    ) -> io::Result<ShmBuffer> {
        ShmBuffer::with_format(shm, qh, size, wl_shm::Format::Xrgb8888)
    }

    /// A buffer of `format`: `Argb8888` for one with transparent pixels, as a cursor.
    pub fn with_format(
        shm: &wl_shm::WlShm,
        qh: &QueueHandle<State>,
        size: (u32, u32),
        format: wl_shm::Format,
    ) -> io::Result<ShmBuffer> {
        let (width, height) = (size.0.max(1), size.1.max(1));
        let stride = width as usize * 4;
        let len = stride * height as usize;
        // SAFETY: a new anonymous file, owned from here on.
        let fd = unsafe {
            let name =
                std::ffi::CString::new(format!("{}-frame", super::desktop_names().namespace))
                    .unwrap_or_default();
            let raw = libc::memfd_create(name.as_ptr(), libc::MFD_CLOEXEC);
            if raw < 0 {
                return Err(io::Error::last_os_error());
            }
            OwnedFd::from_raw_fd(raw)
        };
        // SAFETY: sizes the file just made, then maps all of it.
        let map = unsafe {
            use std::os::fd::AsRawFd;
            if libc::ftruncate(fd.as_raw_fd(), len as libc::off_t) < 0 {
                return Err(io::Error::last_os_error());
            }
            let map = libc::mmap(
                std::ptr::null_mut(),
                len,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_SHARED,
                fd.as_raw_fd(),
                0,
            );
            if map == libc::MAP_FAILED {
                return Err(io::Error::last_os_error());
            }
            map.cast::<u8>()
        };
        let pool = shm.create_pool(fd.as_fd(), len as i32, qh, ());
        let busy = Arc::new(AtomicBool::new(false));
        let buffer = pool.create_buffer(
            0,
            width as i32,
            height as i32,
            stride as i32,
            format,
            qh,
            busy.clone(),
        );
        Ok(ShmBuffer {
            buffer,
            pool,
            map,
            len,
            size: (width, height),
            busy,
            _fd: fd,
        })
    }

    /// Copies `pixels` (`XRGB8888`, as large as the buffer) in.
    pub fn write(&mut self, pixels: &[u8]) {
        let len = pixels.len().min(self.len);
        // SAFETY: the map is `self.len` bytes and stays mapped while `self` lives; the
        // compositor does not read the buffer while it is not busy.
        unsafe { std::ptr::copy_nonoverlapping(pixels.as_ptr(), self.map, len) };
    }

    pub fn is_busy(&self) -> bool {
        self.busy.load(Ordering::Acquire)
    }

    pub fn set_busy(&self) {
        self.busy.store(true, Ordering::Release);
    }
}

impl Drop for ShmBuffer {
    fn drop(&mut self) {
        self.buffer.destroy();
        self.pool.destroy();
        // SAFETY: unmaps what `new` mapped, once.
        unsafe {
            libc::munmap(self.map.cast(), self.len);
        }
    }
}
