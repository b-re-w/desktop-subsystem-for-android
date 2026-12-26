//! What the host graphics renderer holds, as it counts it: its live GPU allocations by kind and
//! by owner. The renderer's entry points fill these, and the memory report reads them.

/// What the graphics renderer holds, as it counts it: its live GPU allocations by kind, in
/// KiB, and how many guest processes are connected to it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct RendererMemory {
    /// Memory only the GPU sees: the guest's images and buffers, and the color buffers
    /// behind every gralloc buffer.
    pub device_local_kb: u64,
    pub device_local_count: u32,
    /// Memory the host's CPU maps: what the guest's host-visible memory is copied into.
    pub host_visible_kb: u64,
    pub host_visible_count: u32,
    /// Memory imported from another graphics API: the task windows' textures.
    pub imported_kb: u64,
    pub imported_count: u32,
    pub largest_kb: u64,
    /// Guest processes with an open connection to the renderer. Each keeps its own
    /// allocations until it exits.
    pub guest_processes: i32,
}

/// Some memory of the renderer's, in KiB, and how many allocations it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Allocations {
    pub kb: u64,
    pub count: u32,
}

/// The renderer's live GPU allocations by owner and kind: the same memory as
/// [`RendererMemory`], split by whose device it is on.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RendererOwners {
    /// On the renderer's own device: the color buffer behind every gralloc buffer (task
    /// windows' buffers, hardware bitmaps, decoded video frames) and the task windows'
    /// textures. GPU-only, CPU-mapped and imported, in that order.
    pub renderer: [Allocations; 3],
    /// On the guest processes' own devices: what each allocates through Vulkan itself (its
    /// images, buffers and the copies of its host-visible memory). In the same order.
    pub guests: [Allocations; 3],
    /// How many guest devices hold memory, and what the ones that hold the most hold, in KiB,
    /// largest first.
    pub guest_devices: u32,
    pub largest_guest_devices_kb: Vec<u64>,
    /// The guest devices that hold the most, largest first, each with the guest process it
    /// serves; empty from a renderer that cannot say, and the line then gives only their sizes.
    pub largest_guest_devices: Vec<GuestDevice>,
}

/// One guest process's Vulkan device in the renderer: who the process is and what the device
/// holds, with its imports split into color buffers and grants of the shared graphics memory.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct GuestDevice {
    /// The process's name as it said it (an app's package name); empty when it did not.
    pub name: String,
    /// Its pid in the guest; 0 when it did not say.
    pub pid: u32,
    /// Everything the device holds, in KiB.
    pub kb: u64,
    /// Color buffers it imported (window buffers, hardware bitmaps, video frames).
    pub color_buffers: Allocations,
    /// Grants of the graphics memory shared with the guest (its host-visible memory).
    pub grants: Allocations,
}

/// A guest process that has something in the renderer it goes on with, and would find gone in
/// another one.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct GuestHolder {
    /// The process's name as it said it: an app's package name, unless the app chose another.
    pub name: String,
    /// Its pid in the guest.
    pub pid: u32,
    /// The user it runs as in the guest, as it said; 0 when it did not.
    pub uid: u32,
    /// It has a Vulkan device.
    pub device: bool,
    /// It has a color buffer open: a window's frame, or a picture (a hardware bitmap, a video
    /// frame) whose content may exist nowhere else.
    pub color_buffers: bool,
}
