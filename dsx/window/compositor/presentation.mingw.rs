//! Showing a task's frame texture in its window as it is, through the Composition Swapchain
//! API, with no copy into a swapchain of the window's own.
//!
//! The window manager makes a DirectComposition surface handle for the window's frame, which
//! the window host shows in its visual tree as it shows a swapchain's. A presentation manager
//! on the window manager's device presents to that surface: each of the task's frame textures
//! is added once as a presentation buffer (`AddBufferFromResource`), and a frame is shown by
//! setting its texture as the surface's buffer, cut to the frame's region, and presenting. The
//! host's compositor then reads the texture itself. It holds a texture until a later present
//! replaces it on the screen; the buffer's available event says when it lets go, and the
//! renderer writes only textures it has let go of ([`super::gpu::SharedTexture::is_free`]).
//!
//! The device must support it (`IsPresentationSupported`, on drivers that offer it), and so must
//! the Windows version. Where they do not, or a texture cannot be added, the window manager
//! copies the frame into a swapchain as before. A Windows version without the API has no such
//! functions in its DirectComposition library, so they are looked up when they are needed: a
//! program that names them in its own imports does not start there at all.

use std::collections::HashMap;
use std::ffi::{c_void, CStr};
use std::sync::{Arc, OnceLock, Weak};

use windows::core::{Interface, GUID, HRESULT};
use windows::Win32::Foundation::{CloseHandle, HANDLE, RECT};
use windows::Win32::Graphics::CompositionSwapchain::{
    ICompositionFramePresentStatistics, IPresentationBuffer, IPresentationFactory,
    IPresentationManager, IPresentationSurface, PresentStatisticsKind_CompositionFrame,
};
use windows::Win32::Graphics::DirectComposition::{
    DCompositionCreateSurfaceHandle, COMPOSITIONOBJECT_READ, COMPOSITIONOBJECT_WRITE,
    COMPOSITION_FRAME_STATS,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_ALPHA_MODE;

use super::gpu::{Devices, SharedTexture};

type CreateFactory =
    unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> HRESULT;
type GetStatistics = unsafe extern "system" fn(
    frame: u64,
    statistics: *mut COMPOSITION_FRAME_STATS,
    targets: u32,
    ids: *mut c_void,
    actual: *mut u32,
) -> HRESULT;

/// The function `name` of the DirectComposition library, or `None` on a Windows version whose
/// library has none.
fn composition_function(name: &CStr) -> Option<unsafe extern "system" fn() -> isize> {
    use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
    // SAFETY: null-terminated names. The library is there as long as the process: the program
    // imports other functions of it.
    unsafe {
        let library = GetModuleHandleW(windows_sys::w!("dcomp.dll"));
        if library.is_null() {
            return None;
        }
        GetProcAddress(library, name.as_ptr().cast())
    }
}

/// The Composition Swapchain API's factory on `device`.
///
/// # Safety
///
/// A plain COM call on `device`, which the caller keeps alive.
unsafe fn factory(device: &impl Interface) -> Result<IPresentationFactory, String> {
    let create = composition_function(c"CreatePresentationFactory")
        .ok_or("this Windows version has no Composition Swapchain API")?;
    // SAFETY: the function Windows documents under that name has this signature.
    let create: CreateFactory = unsafe { std::mem::transmute(create) };
    let mut made = std::ptr::null_mut();
    // SAFETY: the device lives through the call, and `made` takes an interface of the ID named.
    unsafe {
        create(device.as_raw(), &IPresentationFactory::IID, &mut made)
            .ok()
            .map_err(|e| failed("reaching the Composition Swapchain API", e))?;
        Ok(IPresentationFactory::from_raw(made))
    }
}

/// What the host's compositor says of its frame `frame`, if it says anything of it.
fn frame_statistics(frame: u64) -> Option<COMPOSITION_FRAME_STATS> {
    static FOUND: OnceLock<Option<GetStatistics>> = OnceLock::new();
    let read = (*FOUND.get_or_init(|| {
        composition_function(c"DCompositionGetStatistics")
            // SAFETY: the function Windows documents under that name has this signature.
            .map(|found| unsafe { std::mem::transmute::<_, GetStatistics>(found) })
    }))?;
    let mut statistics = COMPOSITION_FRAME_STATS::default();
    let none = std::ptr::null_mut();
    // SAFETY: the structure takes the answer, and no target is asked for.
    let done = unsafe { read(frame, &mut statistics, 0, none, std::ptr::null_mut()) };
    done.is_ok().then_some(statistics)
}

fn failed(what: &str, error: windows::core::Error) -> String {
    format!("{what}: {error}")
}

/// When the host's compositor showed one of the surface's presents: the present's ID and the
/// performance counter at the vertical blank its composition frame was made for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ShownAt {
    pub present_id: u64,
    pub target_qpc: i64,
}

/// A task window's frame surface and the presentation manager that presents the task's
/// textures to it.
pub struct FrameSurface {
    manager: IPresentationManager,
    surface: IPresentationSurface,
    /// The surface handle, closed after the surface is let go of.
    handle: HANDLE,
    /// Each texture added as a buffer, by its address, with the texture it was added for. A
    /// texture that is gone has its buffer let go of at the next present.
    buffers: HashMap<usize, (Weak<SharedTexture>, IPresentationBuffer)>,
    /// The region and alpha mode last set on the surface.
    region: Option<(u32, u32)>,
    alpha: Option<DXGI_ALPHA_MODE>,
    /// The texture now on the surface.
    current: Option<Weak<SharedTexture>>,
}

// SAFETY: the presentation objects are used only by the thread that holds the window's entry
// in its link's map, under that map's lock.
unsafe impl Send for FrameSurface {}

impl Drop for FrameSurface {
    fn drop(&mut self) {
        for (texture, _) in self.buffers.values() {
            if let Some(texture) = texture.upgrade() {
                texture.set_shown_buffer(None);
            }
        }
        self.buffers.clear();
        // SAFETY: a handle this surface created, closed once, after its objects.
        unsafe {
            let _ = CloseHandle(self.handle);
        }
    }
}

impl FrameSurface {
    /// A presentation manager on `devices` and a surface for a new surface handle, or why
    /// there is none (the device does not support the API).
    ///
    /// # Safety
    ///
    /// Plain COM calls on `devices`, which the caller keeps alive.
    pub unsafe fn new(devices: &Devices) -> Result<FrameSurface, String> {
        let factory = factory(&devices.device)?;
        if factory.IsPresentationSupported() == 0 {
            return Err("the GPU's driver does not support the Composition Swapchain API".into());
        }
        let manager = factory
            .CreatePresentationManager()
            .map_err(|e| failed("creating a presentation manager", e))?;
        let handle = DCompositionCreateSurfaceHandle(
            (COMPOSITIONOBJECT_READ | COMPOSITIONOBJECT_WRITE) as u32,
            None,
        )
        .map_err(|e| failed("creating a task window's surface handle", e))?;
        let surface = match manager.CreatePresentationSurface(handle) {
            Ok(surface) => surface,
            Err(error) => {
                let _ = CloseHandle(handle);
                return Err(failed("creating a presentation surface", error));
            }
        };
        // Which composition frame showed each present, read with the frame's answer
        // ([`FrameSurface::shown`]). Without it the window has no frame statistics, as a
        // swapchain that gives none.
        let _ = manager.EnablePresentStatisticsKind(PresentStatisticsKind_CompositionFrame, 1);
        Ok(FrameSurface {
            manager,
            surface,
            handle,
            buffers: HashMap::new(),
            region: None,
            alpha: None,
            current: None,
        })
    }

    /// The surface handle the window host shows.
    pub fn handle(&self) -> HANDLE {
        self.handle
    }

    /// The buffer of `texture`, added now if it was not.
    unsafe fn buffer(
        &mut self,
        texture: &Arc<SharedTexture>,
    ) -> Result<IPresentationBuffer, String> {
        let key = Arc::as_ptr(texture) as usize;
        if let Some((weak, buffer)) = self.buffers.get(&key) {
            if weak
                .upgrade()
                .is_some_and(|live| Arc::ptr_eq(&live, texture))
            {
                return Ok(buffer.clone());
            }
        }
        let buffer = self
            .manager
            .AddBufferFromResource(texture.texture())
            .map_err(|e| failed("adding a task's texture as a presentation buffer", e))?;
        self.buffers
            .insert(key, (Arc::downgrade(texture), buffer.clone()));
        Ok(buffer)
    }

    /// Shows the frame in the top-left `region` pixels of `texture`. `alpha` is how the
    /// texture's alpha is read. Returns the present's ID.
    ///
    /// # Safety
    ///
    /// `texture` was made on the devices this surface's manager was made on.
    pub unsafe fn present(
        &mut self,
        texture: &Arc<SharedTexture>,
        region: (u32, u32),
        alpha: DXGI_ALPHA_MODE,
    ) -> Result<u64, String> {
        // Buffers of textures that are gone (a new size, a closed window) go now, so their
        // memory is not kept.
        self.buffers.retain(|_, (weak, _)| weak.strong_count() > 0);
        let buffer = self.buffer(texture)?;
        self.surface
            .SetBuffer(&buffer)
            .map_err(|e| failed("setting a task window's frame", e))?;
        if self.region != Some(region) {
            let rect = RECT {
                left: 0,
                top: 0,
                right: region.0.max(1) as i32,
                bottom: region.1.max(1) as i32,
            };
            self.surface
                .SetSourceRect(&rect)
                .map_err(|e| failed("setting the region a task window shows", e))?;
            self.region = Some(region);
        }
        if self.alpha != Some(alpha) {
            self.surface
                .SetAlphaMode(alpha)
                .map_err(|e| failed("setting how a task window's frame is blended", e))?;
            self.alpha = Some(alpha);
        }
        let id = self.manager.GetNextPresentId();
        self.manager
            .Present()
            .map_err(|e| failed("presenting a task window's frame", e))?;
        // From now on the texture is not written until the compositor lets it go.
        texture.set_shown_buffer(Some(buffer));
        self.current = Some(Arc::downgrade(texture));
        Ok(id)
    }

    /// The newest present the host's compositor has shown, among the statistics that came
    /// since the last call, or `None` when none came. Reads only what the compositor already
    /// queued; it never waits.
    ///
    /// # Safety
    ///
    /// Plain COM calls on this surface's manager.
    pub unsafe fn shown(&mut self) -> Option<ShownAt> {
        let mut newest = None;
        while let Ok(statistics) = self.manager.GetNextPresentStatistics() {
            let Ok(frame) = statistics.cast::<ICompositionFramePresentStatistics>() else {
                continue;
            };
            let Some(stats) = frame_statistics(frame.GetCompositionFrameId()) else {
                continue;
            };
            newest = Some(ShownAt {
                present_id: frame.GetPresentId(),
                target_qpc: stats.targetTime as i64,
            });
        }
        newest
    }

    /// The texture on the surface now, while it is there.
    pub fn current(&self) -> Option<Arc<SharedTexture>> {
        self.current.as_ref().and_then(Weak::upgrade)
    }

    /// The region last shown.
    pub fn region(&self) -> Option<(u32, u32)> {
        self.region
    }
}

#[cfg(test)]
mod tests {
    use super::composition_function;

    /// On a Windows version without a function, a task's frames are copied and the program runs.
    #[test]
    fn fr58_a_function_this_windows_version_does_not_have_is_said_to_be_missing() {
        assert!(composition_function(c"DCompositionCreateSurfaceHandle").is_some());
        assert!(composition_function(c"NoWindowsVersionHasThis").is_none());
    }
}
