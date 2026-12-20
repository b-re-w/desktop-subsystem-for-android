//! The host's memory on macOS: its figures from the Mach host's statistics, and its pressure from
//! the event the system sends every program when memory runs short.
//!
//! macOS keeps no record of how long programs stalled for memory, so there is no
//! `/proc/pressure/memory` of its own to show (`stalls` says none, and the guest's kernel keeps
//! its own). What it has is the event: the system says its pressure is "normal", "warn" (programs
//! are to give memory back) or "critical" (it is about to end them) each time the level changes.
//! Which watches a level fires is the core's rule ([`Stall::met_by`]); a watch added while the
//! level already meets it fires at once, and each one fires again when the level comes back
//! after it went down. Nothing is read on a timer.

use super::{Figures, Level, Stall};
use std::collections::HashMap;
use std::ffi::c_void;
use std::io;
use std::sync::atomic::{AtomicPtr, AtomicU8, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

/// The levels of the system's memory pressure (`DISPATCH_MEMORYPRESSURE_*`).
const NORMAL: usize = 0x1;
const WARN: usize = 0x2;
const CRITICAL: usize = 0x4;
/// The Mach host's statistics of its memory (`HOST_VM_INFO64`) and how many words they are.
const HOST_VM_INFO64: libc::c_int = 4;

#[allow(non_camel_case_types)]
type dispatch_object = *mut c_void;

extern "C" {
    static _dispatch_source_type_memorypressure: c_void;
    fn dispatch_get_global_queue(identifier: isize, flags: usize) -> dispatch_object;
    fn dispatch_source_create(
        kind: *const c_void,
        handle: usize,
        mask: usize,
        queue: dispatch_object,
    ) -> dispatch_object;
    fn dispatch_set_context(object: dispatch_object, context: *mut c_void);
    fn dispatch_source_set_event_handler_f(
        source: dispatch_object,
        handler: extern "C" fn(*mut c_void),
    );
    fn dispatch_source_get_data(source: dispatch_object) -> usize;
    fn dispatch_resume(object: dispatch_object);
    fn dispatch_source_cancel(source: dispatch_object);
    fn dispatch_release(object: dispatch_object);
    fn mach_host_self() -> libc::mach_port_t;
    fn host_statistics64(
        host: libc::mach_port_t,
        flavor: libc::c_int,
        info: *mut libc::integer_t,
        count: *mut libc::mach_msg_type_number_t,
    ) -> libc::kern_return_t;
}

/// What the Mach host says of its pages, and how many bytes all of the memory is.
fn statistics() -> Option<(libc::vm_statistics64, u64, u64)> {
    let mut total = 0u64;
    let mut length = size_of::<u64>();
    // SAFETY: a name that ends in zero, and a number of the length given that the call fills.
    let asked = unsafe {
        libc::sysctlbyname(
            c"hw.memsize".as_ptr(),
            std::ptr::from_mut(&mut total).cast(),
            &mut length,
            std::ptr::null_mut(),
            0,
        )
    };
    if asked != 0 {
        return None;
    }
    // SAFETY: zeros are statistics of nothing, which the call fills.
    let mut stats: libc::vm_statistics64 = unsafe { std::mem::zeroed() };
    let mut count = (size_of::<libc::vm_statistics64>() / size_of::<libc::integer_t>())
        as libc::mach_msg_type_number_t;
    // SAFETY: room of as many words as said.
    let done = unsafe {
        host_statistics64(
            mach_host_self(),
            HOST_VM_INFO64,
            std::ptr::from_mut(&mut stats).cast(),
            &mut count,
        )
    };
    if done != 0 {
        return None;
    }
    // SAFETY: no argument.
    let page = unsafe { libc::sysconf(libc::_SC_PAGESIZE) } as u64;
    Some((stats, total, page))
}

/// The figures from the host's statistics: what nothing uses, and what a program could have
/// without the host compressing or swapping (the free pages, and the cache it gives back first:
/// the inactive, speculative and purgeable pages of files). No group of programs is counted, as on
/// a Linux host without one.
fn figures_of(stats: &libc::vm_statistics64, total: u64, page: u64) -> Figures {
    let free = u64::from(stats.free_count).saturating_sub(u64::from(stats.speculative_count));
    let cache = u64::from(stats.external_page_count).min(
        u64::from(stats.inactive_count)
            + u64::from(stats.speculative_count)
            + u64::from(stats.purgeable_count),
    );
    Figures {
        total,
        free: free * page,
        available: ((free + cache) * page).min(total),
        used: 0,
    }
}

pub(super) fn figures() -> Option<Figures> {
    let (stats, total, page) = statistics()?;
    Some(figures_of(&stats, total, page))
}

/// macOS keeps no record of stalls: the guest's kernel keeps its own.
pub(super) fn stalls() -> Option<String> {
    None
}

/// The level the system's event says, as the core takes it.
fn level_of(data: usize) -> Level {
    if data & CRITICAL != 0 {
        Level::Critical
    } else if data & WARN != 0 {
        Level::Warn
    } else {
        Level::Normal
    }
}

fn level_code(level: Level) -> u8 {
    match level {
        Level::Normal => 0,
        Level::Warn => 1,
        Level::Critical => 2,
    }
}

fn level_from(code: u8) -> Level {
    match code {
        2 => Level::Critical,
        1 => Level::Warn,
        _ => Level::Normal,
    }
}

/// What the system's event reaches: the watches and what each waits for, and the level the
/// system said last (normal until it says otherwise).
struct Heard {
    fired: Box<dyn Fn(u64) + Send + Sync>,
    watches: Mutex<HashMap<u64, Stall>>,
    now: AtomicU8,
    /// The source whose handler is given this, once it is made.
    source: AtomicPtr<c_void>,
}

/// The system's event source, while a watch waits.
struct Source(dispatch_object);

// SAFETY: a dispatch object may be used from any thread.
unsafe impl Send for Source {}

impl Drop for Source {
    fn drop(&mut self) {
        // SAFETY: the source made in `Watches::add`; its handler runs no more after it is
        // cancelled, and its context is the `Heard` that the watches keep for as long.
        unsafe {
            dispatch_source_cancel(self.0);
            dispatch_release(self.0);
        }
    }
}

pub(super) struct Watches {
    heard: Arc<Heard>,
    source: Mutex<Option<Source>>,
}

extern "C" fn level(context: *mut c_void) {
    // SAFETY: the context is the `Heard` that lives as long as the source.
    let heard = unsafe { &*context.cast::<Heard>() };
    let source = heard.source.load(Ordering::Acquire);
    // SAFETY: the source that calls this handler.
    let level = level_of(unsafe { dispatch_source_get_data(source) });
    heard.now.store(level_code(level), Ordering::Release);
    let firing: Vec<u64> = (heard.watches.lock().unwrap_or_else(PoisonError::into_inner))
        .iter()
        .filter(|(_, stall)| stall.met_by(level))
        .map(|(watch, _)| *watch)
        .collect();
    for watch in firing {
        (heard.fired)(watch);
    }
}

impl Watches {
    pub(super) fn new(fired: Box<dyn Fn(u64) + Send + Sync>) -> Self {
        Self {
            heard: Arc::new(Heard {
                fired,
                watches: Mutex::default(),
                now: AtomicU8::new(0),
                source: AtomicPtr::new(std::ptr::null_mut()),
            }),
            source: Mutex::new(None),
        }
    }

    pub(super) fn add(&self, watch: u64, stall: Stall) -> io::Result<()> {
        (self
            .heard
            .watches
            .lock()
            .unwrap_or_else(PoisonError::into_inner))
        .insert(watch, stall);
        let mut source = self.source.lock().unwrap_or_else(PoisonError::into_inner);
        if source.is_some() {
            drop(source);
            if stall.met_by(level_from(self.heard.now.load(Ordering::Acquire))) {
                (self.heard.fired)(watch);
            }
            return Ok(());
        }
        // SAFETY: the system's type of source and queue; the source is released when dropped.
        let made = unsafe {
            dispatch_source_create(
                &raw const _dispatch_source_type_memorypressure,
                0,
                NORMAL | WARN | CRITICAL,
                dispatch_get_global_queue(0, 0),
            )
        };
        if made.is_null() {
            return Err(io::ErrorKind::Unsupported.into());
        }
        self.heard.source.store(made, Ordering::Release);
        // SAFETY: the context is the `Heard` the watches keep as long as the source lives.
        unsafe {
            dispatch_set_context(made, Arc::as_ptr(&self.heard).cast_mut().cast());
            dispatch_source_set_event_handler_f(made, level);
            dispatch_resume(made);
        }
        *source = Some(Source(made));
        drop(source);
        // The level is not known until the system first says one; a source made while memory is
        // already short says so at once, and the handler fires the watch then.
        Ok(())
    }

    pub(super) fn remove(&self, watch: u64) {
        let mut watches = self
            .heard
            .watches
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        watches.remove(&watch);
        if watches.is_empty() {
            drop(watches);
            let gone = self
                .source
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .take();
            drop(gone);
        }
    }
}

impl Drop for Watches {
    fn drop(&mut self) {
        let gone = self
            .source
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        drop(gone);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fr49_the_macos_host_says_its_memory_figures() {
        let figures = figures().unwrap();
        assert!(figures.total > 0);
        assert!(figures.free <= figures.available, "{figures:?}");
        assert!(figures.available <= figures.total, "{figures:?}");
    }

    #[test]
    fn fr49_the_macos_pressure_levels_map_to_the_cores() {
        assert_eq!(level_of(NORMAL), Level::Normal);
        assert_eq!(level_of(WARN), Level::Warn);
        assert_eq!(level_of(CRITICAL), Level::Critical);
        for level in [Level::Normal, Level::Warn, Level::Critical] {
            assert_eq!(level_from(level_code(level)), level);
        }
    }

    #[test]
    fn fr49_the_cache_a_program_could_have_counts_only_pages_of_files() {
        // SAFETY: zeros are statistics of nothing.
        let mut stats: libc::vm_statistics64 = unsafe { std::mem::zeroed() };
        stats.free_count = 100;
        stats.speculative_count = 10;
        stats.inactive_count = 300;
        stats.purgeable_count = 5;
        stats.external_page_count = 200;
        let figures = figures_of(&stats, 1 << 30, 16384);
        assert_eq!(figures.free, 90 * 16384);
        assert_eq!(figures.available, (90 + 200) * 16384);
    }
}
