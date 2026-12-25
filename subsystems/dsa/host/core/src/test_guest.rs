//! The guests the tests start: each says what its test is about, and the rest is that of a guest
//! that has nothing to tell.
//!
//! A real launcher never is one ([`GuestLauncher`] says why), so this is built for the tests
//! alone.

use std::sync::Arc;
use std::time::Duration;

use dsa_protocol::auth::BootSecret;
use dsa_protocol::control;

use crate::session::{GuestExit, GuestLauncher, GuestStall, MemoryResizer, PrerequisiteChange};

/// A [`GuestLauncher`] for a test, which only has to start and stop.
pub trait TestGuest: Send + 'static {
    fn start(&mut self, secret: &BootSecret) -> Result<(), String>;

    fn stop(&mut self, timeout: Duration) -> Result<(), String>;

    fn can_power_off(&self) -> bool {
        false
    }

    fn ask_power_off(&mut self, within: Duration) -> Result<(), String> {
        let _ = within;
        Err("this kind of guest cannot be asked to power off".into())
    }

    fn ask_kernel_to_end(&mut self) -> Result<(), String> {
        Err("this kind of guest has no kernel to ask".into())
    }

    fn awake_time(&self) -> Duration {
        crate::awake::now()
    }

    fn exited(&mut self) -> Option<String> {
        None
    }

    fn notify_exit(&mut self, exit: GuestExit) -> bool {
        let _ = exit;
        false
    }

    fn diagnostics(&mut self) -> Option<String> {
        None
    }

    fn failure_side(&mut self) -> crate::start_failure::FailureSide {
        crate::start_failure::FailureSide::Guest
    }

    fn host_virtualization(&mut self) -> crate::host_virtualization::HostVirtualization {
        crate::host_virtualization::HostVirtualization::unknown()
    }

    fn crash_console(&mut self) -> Option<String> {
        None
    }

    fn vm_id(&self) -> Option<String> {
        None
    }

    fn shared_memory(&self) -> Vec<control::GuestSharedMemory> {
        Vec::new()
    }

    fn print_region(&self) -> Option<Arc<dyn crate::video_slots::SharedRegion>> {
        None
    }

    fn prints_through_links(&self) -> bool {
        false
    }

    fn graphics_memory(&self) -> Option<Arc<dyn crate::graphics_memory::GraphicsMemoryHost>> {
        None
    }

    fn graphics_memory_unavailable(&self) -> Option<String> {
        None
    }

    fn fixed_graphics_memory(&self) -> Option<crate::graphics_memory::DataWindow> {
        None
    }

    fn left_out(&self) -> Option<String> {
        None
    }

    fn prerequisite(&mut self) -> Option<String> {
        None
    }

    fn notify_prerequisite(&mut self, change: PrerequisiteChange) -> bool {
        let _ = change;
        false
    }

    fn keeps_window_manager(&self) -> bool {
        false
    }

    fn explain_stall(&mut self, stall: GuestStall) -> Option<String> {
        let _ = stall;
        None
    }

    fn agent_refused_for_keys(&mut self) -> bool {
        false
    }

    fn freeze(&mut self) -> Result<(), String> {
        Err("this kind of guest cannot be frozen".into())
    }

    fn thaw(&mut self) -> Result<(), String> {
        Ok(())
    }

    fn memory_growth(&self) -> Option<Box<dyn crate::memory::GuestMemoryGrowth>> {
        None
    }

    fn set_memory_mb(&mut self, mb: u64) -> Result<(), String> {
        Err(format!("this kind of guest cannot be resized to {mb} MiB"))
    }

    fn memory_resizer(&mut self) -> Option<Box<dyn MemoryResizer>> {
        None
    }

    fn memory_growth_failed(&mut self, why: &str) {
        let _ = why;
    }

    fn watch_disk_volume(&mut self, changed: crate::host_volume::VolumeChanged) {
        let _ = changed;
    }

    fn let_go_of_unused(&mut self) {}

    fn app_opens(&mut self, _package: &str) {}
}

impl<T: TestGuest> GuestLauncher for T {
    fn start(&mut self, secret: &BootSecret) -> Result<(), String> {
        TestGuest::start(self, secret)
    }

    fn stop(&mut self, timeout: Duration) -> Result<(), String> {
        TestGuest::stop(self, timeout)
    }

    fn can_power_off(&self) -> bool {
        TestGuest::can_power_off(self)
    }

    fn ask_power_off(&mut self, within: Duration) -> Result<(), String> {
        TestGuest::ask_power_off(self, within)
    }

    fn ask_kernel_to_end(&mut self) -> Result<(), String> {
        TestGuest::ask_kernel_to_end(self)
    }

    fn awake_time(&self) -> Duration {
        TestGuest::awake_time(self)
    }

    fn exited(&mut self) -> Option<String> {
        TestGuest::exited(self)
    }

    fn notify_exit(&mut self, exit: GuestExit) -> bool {
        TestGuest::notify_exit(self, exit)
    }

    fn diagnostics(&mut self) -> Option<String> {
        TestGuest::diagnostics(self)
    }

    fn failure_side(&mut self) -> crate::start_failure::FailureSide {
        TestGuest::failure_side(self)
    }

    fn host_virtualization(&mut self) -> crate::host_virtualization::HostVirtualization {
        TestGuest::host_virtualization(self)
    }

    fn crash_console(&mut self) -> Option<String> {
        TestGuest::crash_console(self)
    }

    fn vm_id(&self) -> Option<String> {
        TestGuest::vm_id(self)
    }

    fn shared_memory(&self) -> Vec<control::GuestSharedMemory> {
        TestGuest::shared_memory(self)
    }

    fn print_region(&self) -> Option<Arc<dyn crate::video_slots::SharedRegion>> {
        TestGuest::print_region(self)
    }

    fn prints_through_links(&self) -> bool {
        TestGuest::prints_through_links(self)
    }

    fn graphics_memory(&self) -> Option<Arc<dyn crate::graphics_memory::GraphicsMemoryHost>> {
        TestGuest::graphics_memory(self)
    }

    fn graphics_memory_unavailable(&self) -> Option<String> {
        TestGuest::graphics_memory_unavailable(self)
    }

    fn fixed_graphics_memory(&self) -> Option<crate::graphics_memory::DataWindow> {
        TestGuest::fixed_graphics_memory(self)
    }

    fn left_out(&self) -> Option<String> {
        TestGuest::left_out(self)
    }

    fn prerequisite(&mut self) -> Option<String> {
        TestGuest::prerequisite(self)
    }

    fn notify_prerequisite(&mut self, change: PrerequisiteChange) -> bool {
        TestGuest::notify_prerequisite(self, change)
    }

    fn keeps_window_manager(&self) -> bool {
        TestGuest::keeps_window_manager(self)
    }

    fn explain_stall(&mut self, stall: GuestStall) -> Option<String> {
        TestGuest::explain_stall(self, stall)
    }

    fn agent_refused_for_keys(&mut self) -> bool {
        TestGuest::agent_refused_for_keys(self)
    }

    fn freeze(&mut self) -> Result<(), String> {
        TestGuest::freeze(self)
    }

    fn thaw(&mut self) -> Result<(), String> {
        TestGuest::thaw(self)
    }

    fn memory_growth(&self) -> Option<Box<dyn crate::memory::GuestMemoryGrowth>> {
        TestGuest::memory_growth(self)
    }

    fn set_memory_mb(&mut self, mb: u64) -> Result<(), String> {
        TestGuest::set_memory_mb(self, mb)
    }

    fn memory_resizer(&mut self) -> Option<Box<dyn MemoryResizer>> {
        TestGuest::memory_resizer(self)
    }

    fn memory_growth_failed(&mut self, why: &str) {
        TestGuest::memory_growth_failed(self, why)
    }

    fn watch_disk_volume(&mut self, changed: crate::host_volume::VolumeChanged) {
        TestGuest::watch_disk_volume(self, changed)
    }

    fn let_go_of_unused(&mut self) {
        TestGuest::let_go_of_unused(self)
    }

    fn app_opens(&mut self, package: &str) {
        TestGuest::app_opens(self, package)
    }
}
