//! How much memory a user's Android VM gets: what it boots with, what it may grow to, the
//! kernel command line that keeps its own memory small, and how it grows and shrinks while it
//! runs ([`MemoryGrowth`]), as the guest's control daemon reports it short or calm.
//!
//! The session reads the guest's reports and asks the launcher to resize; the rules it asks
//! by are these, which a launcher hands it as a [`GuestMemoryGrowth`]. The structure where
//! each Android process is a host process has none of it: an app's memory is the host
//! process's own.

use std::time::{Duration, Instant};

use dsa_host_core::image_files::GuestArch;
use dsa_host_core::memory::{GrowthAction, GuestMemoryGrowth, GuestPressure};

/// The VM's memory when the configuration names none and the user set no limit, in MiB: what
/// it boots with, before it grows. 1.5 GiB rather than 2 or 3: the guest kernel keeps 64 bytes
/// of page records for every 4 KiB page it boots with, resident for as long as the VM runs
/// (48 MiB for 3 GiB, 32 MiB for 2 GiB, 24 MiB for 1.5 GiB), and the first zram device is sized
/// to the boot memory, so its slot table shrinks with it too. Memory added later costs its page
/// records only once it is added. A guest with Google Play grows once or twice after boot
/// instead, and keeps the records of what it added until the VM stops.
pub const DEFAULT_MEMORY_MB: u32 = 1536;

/// Whether "automatic" sizes the VM to the computer (its memory less what the host keeps, see
/// [`automatic_vm_memory_mb`]) rather than [`DEFAULT_MEMORY_MB`]. Off for now: the guest
/// kernel keeps its page records for the VM's whole maximum resident, about 1.6% of it (some
/// 460 MiB for a 29.5 GiB VM), so a large maximum raises idle memory until that cost is
/// measured and accepted.
pub const SIZE_TO_COMPUTER: bool = false;

/// The VM's memory in MiB for a user whose limit is `limit_mb` (0 for automatic), on a
/// computer with `total_mb` of memory when that is known: their limit, never more than the
/// computer has, else [`DEFAULT_MEMORY_MB`] (or the computer's size, with
/// [`SIZE_TO_COMPUTER`]).
pub fn sized_memory_mb(limit_mb: u32, total_mb: Option<u64>) -> u32 {
    if limit_mb == 0 && !SIZE_TO_COMPUTER {
        return DEFAULT_MEMORY_MB;
    }
    match total_mb {
        Some(total_mb) => {
            let sized = vm_memory_mb(total_mb, limit_mb);
            u32::try_from(sized).unwrap_or(u32::MAX)
        }
        None if limit_mb > 0 => limit_mb,
        None => DEFAULT_MEMORY_MB,
    }
}

/// Kernel command line settings that keep what the guest kernel of `arch` sets aside at boot
/// small, the same on every host. Each is memory the guest never gets back while it runs.
/// - The bounce buffer (swiotlb) for devices that cannot reach all of memory, which the kernel
///   makes whenever memory may reach past 4 GiB (a hot-add range makes that true), 64 MiB by
///   default. No device of the VMs bounces: VMBus on Hyper-V and virtio under crosvm and
///   Apple's Virtualization framework reach all of memory. An x86_64 guest makes none
///   (`swiotlb=noforce`, 4 MiB less than before). An arm64 guest keeps 4 MiB
///   (`swiotlb=2048`, 2048 slabs of 2 KiB): its kernel lets small allocations skip the
///   128-byte cache line alignment only while a bounce buffer exists, so without one every
///   kmalloc would round up to 128 bytes, which costs more slab than the buffer.
/// - `kfence.sample_interval=0`: no KFENCE pool (2 MiB and its metadata) when the kernel has
///   KFENCE; nobody reads its reports in a user's VM.
/// - `dhash_entries`, `ihash_entries`, `thash_entries`, `uhash_entries`: the dentry, inode,
///   TCP and UDP hash tables sized for a desktop guest's few files and connections, not
///   scaled to its memory (about 8 MiB for 3 GiB, down to under 1 MiB).
/// - `slab_min_objects=1`: each slab cache gets the smallest slab that wastes at most a
///   sixteenth of itself, instead of one big enough for 16 objects (on 4 processors). A slab
///   is freed only when every object in it is, so caches of large objects kept many partly
///   used 32 KiB slabs: with no app open, task_struct and kmalloc-4k held 4.5 MiB beyond their
///   objects in 8-object slabs. In one-page slabs of one object they hold none.
/// - `loop.hw_queue_depth=32`: each loop device allocates its whole request pool when it is
///   made, used or not, and apexd keeps 64 of them. 32 requests instead of 128 take a 16 KiB
///   block instead of 64 KiB per device, about 3 MiB less in all.
pub fn guest_boot_memory_cmdline(arch: GuestArch) -> String {
    let swiotlb = match arch {
        GuestArch::X86_64 => "swiotlb=noforce",
        GuestArch::Arm64 => "swiotlb=2048",
    };
    format!("{swiotlb} {GUEST_BOOT_MEMORY_WORDS}")
}

/// The settings of [`guest_boot_memory_cmdline`] that are the same for every architecture.
const GUEST_BOOT_MEMORY_WORDS: &str = "kfence.sample_interval=0 \
     dhash_entries=65536 ihash_entries=32768 thash_entries=16384 uhash_entries=1024 \
     slab_min_objects=1 loop.hw_queue_depth=32";

/// The kernel command line word that has the guest compact its memory after each reclaim
/// and in the background (the image's `dsa-memory.rc` and `dsa-channeld.rc` read it as
/// `ro.boot.dsa.memory_compaction`).
pub const GUEST_COMPACTION_CMDLINE: &str = "androidboot.dsa.memory_compaction=on";

/// The command line words for free page reporting at `order` (a page order: 0 is every
/// 4 KiB page) on a host that faults guest memory in clusters of `fault_cluster_order`
/// (0 for a host that backs each page by itself).
///
/// Compaction is asked for only when the order is above 0. Free page reporting hands back
/// only whole free blocks of its order, so at 2 MiB (9) or 128 KiB (5) compaction is what
/// gathers scattered free pages into blocks the host can take. At order 0 every free page is
/// reported as it is, and compaction only moves memory: each page it copies lands in a free
/// page the host had taken back, which the host backs again before the page it left is
/// reported, so after each app closed the VM's memory rose for the length of a pass of the
/// whole guest before it fell.
///
/// With a fault cluster above 0 (Hyper-V's 64 KiB with small backing pages), the guest's
/// kernel takes the reported mark off the free pages that share a cluster with a reported
/// page it hands out, so they are reported again (`page_reporting.fault_cluster_order`, a
/// parameter of DSA's kernel). Without it the host backs them again with their neighbour and
/// the guest never offers them a second time.
///
/// Every pass waits [`PAGE_REPORTING_DELAY_MS`] (`page_reporting.delay_ms`, a parameter of
/// DSA's kernel) after the free that asked for it.
pub fn page_reporting_cmdline(order: u8, fault_cluster_order: u8) -> String {
    let mut words = format!("page_reporting.page_reporting_order={order}");
    if fault_cluster_order > 0 {
        words.push_str(&format!(
            " page_reporting.fault_cluster_order={fault_cluster_order}"
        ));
    }
    if order > 0 {
        words.push(' ');
        words.push_str(GUEST_COMPACTION_CMDLINE);
    }
    words.push_str(&format!(
        " page_reporting.delay_ms={PAGE_REPORTING_DELAY_MS}"
    ));
    words
}

/// How long the guest's free page reporting waits before each pass, in milliseconds.
///
/// With no wait, memory the guest frees and allocates again many times a second was reported
/// every time, taken back by the host and faulted in again: a 4K video frees and allocates its
/// pictures (11 MiB each, 30 a second, about 330 MiB a second) and on the owner's PC the guest
/// reported 20 GiB a minute while one played and 6 GiB a minute after, 197 GB since boot taken
/// back in again with a neighbour. A pass reports only what is free when it runs, so with one a
/// second at most, a picture freed and allocated again between two passes is never reported,
/// and what a pass can catch is bounded by what is free at that moment (a few pictures): some
/// 2 GiB a minute at the most for the same video, a tenth.
///
/// What stays free still goes back: each pass takes a sixteenth of each order's free blocks
/// (the kernel's budget), so a large free (an app closing, the idle reclaim's report of every
/// free page) reaches the host in about 16 passes, 16 s, where it took well under a second
/// without the wait and 32 s with upstream's two seconds. That is within the minute after an
/// app closes in which the VM's memory must fall.
pub const PAGE_REPORTING_DELAY_MS: u32 = 1000;

/// The least memory the host's own system keeps when the VM is sized to the host, in MiB.
pub const HOST_RESERVE_MIN_MB: u64 = 2048;

/// The least memory a VM is given, in MiB: Android does not boot in much less.
pub const VM_MEMORY_MIN_MB: u64 = 2048;

/// The memory the VM may grow to on a host with `host_total_mb` of RAM, in MiB, when the user
/// set no limit: all of it but what the host's own system keeps, a tenth of it and at least
/// [`HOST_RESERVE_MIN_MB`]. The VM holds only what the guest uses (deferred commit, free page
/// reporting), so a large maximum costs nothing while the guest does not use it.
pub fn automatic_vm_memory_mb(host_total_mb: u64) -> u64 {
    let reserve = HOST_RESERVE_MIN_MB.max(host_total_mb / 10);
    host_total_mb.saturating_sub(reserve).max(VM_MEMORY_MIN_MB)
}

/// The VM's memory, in MiB: the user's limit when they set one (`limit_mb` above 0), never
/// more than the host has, else [`automatic_vm_memory_mb`].
pub fn vm_memory_mb(host_total_mb: u64, limit_mb: u32) -> u64 {
    if limit_mb > 0 {
        u64::from(limit_mb)
            .min(host_total_mb.max(VM_MEMORY_MIN_MB))
            .max(VM_MEMORY_MIN_MB)
    } else {
        automatic_vm_memory_mb(host_total_mb)
    }
}

/// How far the VM may grow on a host with `host_total_mb` of RAM, in MiB, for a host whose
/// default is half its memory: the user's limit when they set one (`limit_mb` above 0), never
/// more than the host has, else half the host's memory, with no fixed ceiling. Either way the
/// VM starts small and holds only what [`MemoryGrowth`] gives it, so a large maximum costs
/// the host nothing until the guest needs it.
pub fn half_host_vm_memory_mb(host_total_mb: u64, limit_mb: u32) -> u64 {
    if limit_mb > 0 {
        vm_memory_mb(host_total_mb, limit_mb)
    } else {
        (host_total_mb / 2).max(VM_MEMORY_MIN_MB)
    }
}

/// How far a VM may grow, for a user without a limit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GrowthCeiling {
    /// The computer's memory less what the host keeps ([`automatic_vm_memory_mb`]).
    HostLessReserve,
    /// Half the computer's memory ([`half_host_vm_memory_mb`]), for a host whose memory the
    /// GPU shares.
    HalfHost,
}

/// The memory a VM starts with and may grow to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MemoryPlan {
    /// The size the VM starts with, in MiB.
    pub start_mb: u32,
    /// How far it may grow, in MiB; `None` when it keeps its start size.
    pub max_mb: Option<u64>,
}

/// The memory a VM starts with for a user whose limit is `limit_mb` (0 for automatic):
/// [`DEFAULT_MEMORY_MB`], or the user's limit when it
/// is smaller. A limit is never taken below [`VM_MEMORY_MIN_MB`], which is above the default
/// start, so every VM starts at the default and a limit says only how far it grows.
///
/// The VM starts small because the guest kernel keeps its page records for all the memory
/// it has resident, about 1.6% of it, used or not: a VM made at the computer's size from the
/// start would cost some 460 MiB on a 32 GiB computer while idle. It grows from there while
/// the guest needs more (see [`growth_max_mb`]).
pub fn start_mb(limit_mb: u32) -> u32 {
    let default = DEFAULT_MEMORY_MB;
    match limit_mb {
        0 => default,
        limit => limit.max(VM_MEMORY_MIN_MB as u32).min(default),
    }
}

/// How far a VM may grow while it runs, in MiB, for a user whose limit is `limit_mb` on a
/// computer with `total_mb` of memory: their limit, never more than the computer has, or with
/// no limit what `ceiling` says. `None` when the computer's memory cannot be read.
pub fn growth_max_mb(limit_mb: u32, total_mb: Option<u64>, ceiling: GrowthCeiling) -> Option<u64> {
    total_mb.map(|total_mb| match ceiling {
        GrowthCeiling::HostLessReserve => vm_memory_mb(total_mb, limit_mb),
        GrowthCeiling::HalfHost => half_host_vm_memory_mb(total_mb, limit_mb),
    })
}

/// How a user's VM is sized at one start: the configuration's `fixed_mb` when it names one,
/// which never grows; else a small start that grows as [`growth_max_mb`] says. A maximum that
/// is not above the start is no growth.
pub fn memory_plan(
    fixed_mb: Option<u32>,
    limit_mb: u32,
    total_mb: Option<u64>,
    ceiling: GrowthCeiling,
) -> MemoryPlan {
    if let Some(fixed) = fixed_mb {
        return MemoryPlan {
            start_mb: fixed,
            max_mb: None,
        };
    }
    let start_mb = start_mb(limit_mb);
    let max_mb =
        growth_max_mb(limit_mb, total_mb, ceiling).filter(|max| *max > u64::from(start_mb));
    MemoryPlan { start_mb, max_mb }
}

impl MemoryPlan {
    /// The most the VM may grow to, in MiB: its maximum, or its start size when it does not
    /// grow. Apps are shown this as the device's memory.
    pub fn grows_to_mb(&self) -> u64 {
        self.max_mb.unwrap_or(u64::from(self.start_mb))
    }

    /// The line the host logs when it sizes a VM for `user`, whose limit is `limit_mb`.
    pub fn describe(&self, user: &str, limit_mb: u32) -> String {
        format!(
            "memory: {user}'s Android starts with {} MiB and may grow to {} ({})",
            self.start_mb,
            self.max_mb
                .map_or("its start".to_string(), |mb| format!("{mb} MiB")),
            if limit_mb > 0 {
                format!("their limit {limit_mb} MiB")
            } else {
                "automatic".to_string()
            }
        )
    }
}

/// What the host logs when growing a VM's memory did not work, for the reason `why`, with the
/// size the VM started at when that is known. The VM keeps that size for the rest of its run.
/// The next start tries to grow again: the reason may be gone by then (a host short of memory
/// for a while), and a start that never grew would stay short of memory until the service
/// restarted.
pub fn growth_failed_line(why: &str, start_mb: Option<u64>) -> String {
    let kept = match start_mb {
        Some(mb) => format!("the {mb} MiB it started with"),
        None => "the memory it started with".to_string(),
    };
    format!("memory: the Android VM cannot grow on this computer ({why}); it keeps {kept}")
}

/// Why [`MemoryGrowth`] grew the VM, for the line the host logs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GrowthReason {
    /// The guest's tasks waited on memory for 10% of the last 10 seconds or more.
    Stalled,
    /// The guest had less than `floor_mb` available: it is nearly out.
    NearlyOut { floor_mb: u64 },
    /// The guest was short, with its tasks waiting on memory 5% of the time or more, on every
    /// report for `secs` seconds.
    Sustained { secs: u64 },
}

impl std::fmt::Display for GrowthReason {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            GrowthReason::Stalled => write!(
                f,
                "its tasks waited on memory {GROW_STALL_PERCENT:.0}% of the time or more"
            ),
            GrowthReason::NearlyOut { floor_mb } => {
                write!(
                    f,
                    "it is nearly out of memory, under {floor_mb} MiB available"
                )
            }
            GrowthReason::Sustained { secs } => write!(
                f,
                "it stayed short with its tasks waiting on memory {STRAIN_STALL_PERCENT:.0}% of \
                 the time or more for {secs} s"
            ),
        }
    }
}

/// Grows the VM's memory when the guest runs short and gives it back when the guest no longer
/// needs it, between a small base and a large maximum.
///
/// A VM made at its maximum size from the start costs the host the kernel's page records for
/// all of it, used or not, about 1.6% of the maximum. Starting at the base and adding memory
/// while running costs that only for memory actually added, and the guest still has no fixed
/// ceiling below the maximum.
///
/// - Grow only for a need that reclaim and zram do not absorb. Memory added once costs the
///   guest its page records (16 MiB a GiB) for as long as it runs, even after it has been
///   ballooned back to the host: Hyper-V has no hot-remove, and the balloon takes single pages,
///   not whole blocks the guest could take offline. So the VM grows when the guest's tasks
///   stall on memory for 10% of the time, when it is nearly out (available under a sixteenth
///   of its total, at least 128 MiB), or when it stays short (available under a fifth of its
///   total, at least 512 MiB) with its tasks stalled 5% of the time or more on every report for
///   30 seconds. Short without stalls is not a need: the kernel takes page cache and moves cold
///   app memory to zram, and its tasks do not wait for it. Android's boot is that: the
///   framework raises the kernel's free memory watermarks for its display (192 MiB for a
///   4096x4096 one, twice over for the high watermark the available count leaves out), which
///   alone took about 390 MiB off the available memory of a 1.5 GiB guest at second 30 with
///   nothing stalled, and the VM grew 1536 MiB in its first 45 seconds for an Android that used
///   under 500 MiB ten minutes later.
/// - A growth goes to what the guest uses plus [`headroom_mb`], the same size a shrink would
///   leave, and by at least 512 MiB, up to the maximum, at most every 5 seconds: a step of
///   half the current size took a guest with 2560 MiB and 500 MiB available to 3840 MiB, where
///   3072 MiB was enough.
/// - Shrink on the first report that finds the guest not short, once 5 seconds have passed
///   since the last change: to what it uses plus [`headroom_mb`], never below the base. Memory
///   the guest no longer needs goes back at once; the headroom, and growing and shrinking to
///   the same size, keep it from swinging.
/// - If memory added does not show in the guest's total within 30 seconds, give up growing:
///   the platform or the guest cannot hot-add.
/// - A resize the platform refuses or that times out ([`MemoryGrowth::refused`]) leaves the VM
///   at the size before it and is tried again, in steps half the size of the one that failed
///   (down to 128 MiB), after a wait that doubles with each failure in a row (5 seconds up to
///   5 minutes). A failure never stops later resizes: taking 1.5 GiB back in one request timed
///   out in Hyper-V while the guest still held the pages, and the VM then kept the memory for
///   the rest of the session. Each resize that goes through ([`MemoryGrowth::applied`]) ends
///   the wait and lets the steps double back toward their full size.
#[derive(Debug, Clone)]
pub struct MemoryGrowth {
    base_mb: u64,
    max_mb: u64,
    current_mb: u64,
    last_change: Option<Instant>,
    /// The guest total before the last growth, and when it was asked for.
    awaiting: Option<(u64, Instant)>,
    stopped: bool,
    /// The size before the last resize asked for, while the platform has not answered it.
    previous_mb: Option<u64>,
    /// The most one growth or one shrink may change, after a resize of that kind failed.
    grow_limit_mb: Option<u64>,
    shrink_limit_mb: Option<u64>,
    /// Where a shrink that goes back in steps is headed.
    shrink_goal_mb: Option<u64>,
    /// Resizes that failed in a row, and when the next may be tried.
    failures: u32,
    retry_at: Option<Instant>,
    /// Since when every report has found the guest short with its tasks stalled
    /// [`STRAIN_STALL_PERCENT`] or more, and when the last report came.
    strained_since: Option<Instant>,
    last_report: Option<Instant>,
    /// Why the last growth was asked for.
    last_reason: Option<GrowthReason>,
    /// Whether the last report found the guest short, and when a [`GrowthAction::Wait`] was
    /// last given.
    holding: bool,
    told_wait: Option<Instant>,
}

/// Memory is added and removed in steps of this, in MiB, the guest's memory block size.
const GROWTH_GRANULE_MB: u64 = 128;
/// The least one growth adds, in MiB: a guest short of memory gets at least this much more.
const GROW_STEP_MIN_MB: u64 = 512;
/// Tasks stalled on memory this share of the last 10 s or more grow the VM at once.
const GROW_STALL_PERCENT: f64 = 10.0;
/// The stall at which the guest's own daemon counts itself under pressure; held this long
/// ([`STRAIN_SUSTAIN`]) while the guest is short, it grows the VM.
const STRAIN_STALL_PERCENT: f64 = 5.0;
const STRAIN_SUSTAIN: Duration = Duration::from_secs(30);
/// A short guest reports every 2 s; a longer silence starts the count of [`STRAIN_SUSTAIN`]
/// again, since nothing is known of the time between.
const STRAIN_REPORT_GAP: Duration = Duration::from_secs(10);
/// Available memory under a sixteenth of the guest's total, and at least this, is nearly out.
const NEARLY_OUT_MIN_MB: u64 = 128;
/// A [`GrowthAction::Wait`] is given at most once a minute at the start of a short stretch,
/// and again every five minutes while the stretch lasts.
const WAIT_TELL_STRETCH: Duration = Duration::from_secs(60);
const WAIT_TELL_REPEAT: Duration = Duration::from_secs(5 * 60);
const GROW_COOLDOWN: Duration = Duration::from_secs(5);
const SHRINK_COOLDOWN: Duration = Duration::from_secs(5);
const HOT_ADD_DEADLINE: Duration = Duration::from_secs(30);
/// The wait before the first retry of a failed resize; it doubles with each failure in a row.
const RETRY_FIRST: Duration = Duration::from_secs(5);
const RETRY_MOST: Duration = Duration::from_secs(5 * 60);

/// The memory the VM keeps beyond what the guest uses, in MiB, when it grows or shrinks: a
/// third of the use, at least 768 MiB, which is more than the 512 MiB below which the guest
/// counts as short, so a VM just resized is not short at once. Half the use and at least
/// 1 GiB, as before, kept a guest that started at 2 GiB and used 1.1 GiB at 2.2 GiB, and one
/// that used 1.6 GiB at 2.7 GiB, after the need had passed.
pub fn headroom_mb(used_mb: u64) -> u64 {
    (used_mb / 3).max(768)
}

fn round_up_mb(mb: u64) -> u64 {
    mb.div_ceil(GROWTH_GRANULE_MB) * GROWTH_GRANULE_MB
}

impl MemoryGrowth {
    /// A VM that starts at `base_mb` and may grow to `max_mb`.
    pub fn new(base_mb: u64, max_mb: u64) -> MemoryGrowth {
        MemoryGrowth {
            base_mb,
            max_mb: max_mb.max(base_mb),
            current_mb: base_mb,
            last_change: None,
            awaiting: None,
            stopped: false,
            previous_mb: None,
            grow_limit_mb: None,
            shrink_limit_mb: None,
            shrink_goal_mb: None,
            failures: 0,
            retry_at: None,
            strained_since: None,
            last_report: None,
            last_reason: None,
            holding: false,
            told_wait: None,
        }
    }

    /// Why the last growth asked for was asked for; `None` before any.
    pub fn last_reason(&self) -> Option<GrowthReason> {
        self.last_reason
    }

    /// The size the VM was last set to, in MiB.
    pub fn current_mb(&self) -> u64 {
        self.current_mb
    }

    /// Whether growing was given up.
    pub fn stopped(&self) -> bool {
        self.stopped
    }

    /// Takes in a pressure report and says what to do now, if anything.
    pub fn on_pressure(&mut self, p: &GuestPressure, now: Instant) -> Option<GrowthAction> {
        if self.stopped {
            return None;
        }
        // One resize at a time: the platform has not answered the last one yet.
        if self.in_flight() {
            return None;
        }
        if self.retry_at.is_some_and(|at| now < at) {
            return None;
        }
        let total_mb = p.mem_total_kb / 1024;
        if let Some((before_mb, asked)) = self.awaiting {
            if total_mb > before_mb {
                self.awaiting = None;
            } else if now.saturating_duration_since(asked) >= HOT_ADD_DEADLINE {
                self.stopped = true;
                self.current_mb = self.current_mb.min(before_mb.max(self.base_mb));
                return Some(GrowthAction::GiveUp(format!(
                    "the guest's memory stayed at {total_mb} MiB {} s after more was added",
                    HOT_ADD_DEADLINE.as_secs()
                )));
            } else {
                return None;
            }
        }
        let available_mb = p.mem_available_kb / 1024;
        let short = available_mb < (total_mb / 5).max(512);
        let stalled = p.stall_percent >= GROW_STALL_PERCENT;
        let nearly_out_mb = (total_mb / 16).max(NEARLY_OUT_MIN_MB);
        // Short and stalling on every report, without a silence between them: how long for.
        let silent = self
            .last_report
            .is_some_and(|at| now.saturating_duration_since(at) > STRAIN_REPORT_GAP);
        self.last_report = Some(now);
        if short && p.stall_percent >= STRAIN_STALL_PERCENT {
            if silent || self.strained_since.is_none() {
                self.strained_since = Some(now);
            }
        } else {
            self.strained_since = None;
        }
        let strained_for = self
            .strained_since
            .map(|since| now.saturating_duration_since(since));
        let reason = if stalled {
            Some(GrowthReason::Stalled)
        } else if available_mb < nearly_out_mb {
            Some(GrowthReason::NearlyOut {
                floor_mb: nearly_out_mb,
            })
        } else if strained_for.is_some_and(|d| d >= STRAIN_SUSTAIN) {
            Some(GrowthReason::Sustained {
                secs: STRAIN_SUSTAIN.as_secs(),
            })
        } else {
            None
        };
        let since_change = |cooldown| {
            self.last_change
                .is_none_or(|at| now.saturating_duration_since(at) >= cooldown)
        };
        if let Some(reason) = reason {
            self.holding = true;
            if self.current_mb >= self.max_mb || !since_change(GROW_COOLDOWN) {
                return None;
            }
            let used_mb = p.used_mb();
            let wanted =
                round_up_mb(used_mb + headroom_mb(used_mb)).max(self.current_mb + GROW_STEP_MIN_MB);
            let mut step = wanted - self.current_mb;
            if let Some(limit) = self.grow_limit_mb {
                step = step.min(limit);
            }
            let target = round_up_mb(self.current_mb + step).min(self.max_mb);
            self.awaiting = Some((total_mb, now));
            self.shrink_goal_mb = None;
            // The next growth for a sustained need waits out its own stretch.
            self.strained_since = None;
            self.last_reason = Some(reason);
            return Some(self.resize(target, now));
        }
        if short {
            // Reclaim and zram take it: the VM keeps its size, and the log says so once for
            // the stretch and every five minutes while it lasts.
            let new_stretch = !self.holding;
            self.holding = true;
            if self.current_mb >= self.max_mb {
                return None;
            }
            let since_told = self.told_wait.map(|at| now.saturating_duration_since(at));
            let tell = match since_told {
                None => true,
                Some(d) if new_stretch => d >= WAIT_TELL_STRETCH,
                Some(d) => d >= WAIT_TELL_REPEAT,
            };
            if !tell {
                return None;
            }
            self.told_wait = Some(now);
            return Some(GrowthAction::Wait(format!(
                "memory: Android is short of memory ({available_mb} MiB available of \
                 {total_mb} MiB, {:.1}% stalled) but its tasks hardly wait on it: reclaim and \
                 zram take it, and the VM stays at {} MiB until they stall \
                 {GROW_STALL_PERCENT:.0}% of the time, or {STRAIN_STALL_PERCENT:.0}% for \
                 {} s, or under {nearly_out_mb} MiB is available",
                p.stall_percent,
                self.current_mb,
                STRAIN_SUSTAIN.as_secs()
            )));
        }
        self.holding = false;
        if self.current_mb <= self.base_mb
            || p.stall_percent >= 1.0
            || !since_change(SHRINK_COOLDOWN)
        {
            return None;
        }
        let used_mb = p.used_mb();
        let want = round_up_mb(used_mb + headroom_mb(used_mb)).max(self.base_mb);
        // Not worth a balloon for less than half a gibibyte, unless it is the rest of a shrink
        // that goes back in steps.
        let resuming = self.shrink_goal_mb.is_some();
        if want >= self.current_mb || (!resuming && want + 512 > self.current_mb) {
            self.shrink_goal_mb = None;
            return None;
        }
        // After a shrink failed, the memory goes back in smaller steps.
        let target = match self.shrink_limit_mb {
            Some(limit) => want.max(self.current_mb.saturating_sub(limit)),
            None => want,
        };
        self.shrink_goal_mb = (target > want).then_some(want);
        Some(self.resize(target, now))
    }

    fn resize(&mut self, mb: u64, now: Instant) -> GrowthAction {
        self.previous_mb = Some(self.current_mb);
        self.current_mb = mb;
        self.last_change = Some(now);
        GrowthAction::Resize(mb)
    }

    /// The platform set the VM to the size the last [`GrowthAction::Resize`] asked for. Later
    /// resizes need not wait, and a step that was cut down after a failure doubles again.
    pub fn applied(&mut self) {
        self.previous_mb = None;
        self.failures = 0;
        self.retry_at = None;
        let double = |limit: Option<u64>| limit.and_then(|mb| mb.checked_mul(2));
        self.grow_limit_mb = double(self.grow_limit_mb);
        self.shrink_limit_mb = double(self.shrink_limit_mb);
    }

    /// The platform refused the last resize, or it did not finish in time, at `now`. The VM
    /// counts as still at the size before it. The next resize of that kind is at most half as
    /// large, down to 128 MiB, and nothing is asked for until the retry wait has passed.
    pub fn refused(&mut self, now: Instant) {
        let Some(previous_mb) = self.previous_mb.take() else {
            return;
        };
        let failed_mb = self.current_mb.abs_diff(previous_mb);
        let half = round_up_mb((failed_mb / 2).max(GROWTH_GRANULE_MB));
        if self.current_mb > previous_mb {
            self.grow_limit_mb = Some(half);
            self.awaiting = None;
        } else {
            self.shrink_limit_mb = Some(half);
            // The rest still goes back, in the smaller steps.
            self.shrink_goal_mb = Some(self.current_mb);
        }
        self.current_mb = previous_mb;
        self.failures = self.failures.saturating_add(1);
        let wait = RETRY_FIRST
            .saturating_mul(1 << self.failures.saturating_sub(1).min(16))
            .min(RETRY_MOST);
        self.retry_at = Some(now + wait);
    }

    /// Whether the last [`GrowthAction::Resize`] has not been answered yet
    /// ([`MemoryGrowth::applied`] or [`MemoryGrowth::refused`]). No other resize is asked for
    /// meanwhile.
    pub fn in_flight(&self) -> bool {
        self.previous_mb.is_some()
    }

    /// How long until a resize may be tried again after a failure, if one is being waited out.
    pub fn retry_in(&self, now: Instant) -> Option<Duration> {
        self.retry_at
            .map(|at| at.saturating_duration_since(now))
            .filter(|wait| !wait.is_zero())
    }
}

impl GuestMemoryGrowth for MemoryGrowth {
    fn current_mb(&self) -> u64 {
        MemoryGrowth::current_mb(self)
    }

    fn max_mb(&self) -> u64 {
        self.max_mb
    }

    fn on_pressure(&mut self, pressure: &GuestPressure, now: Instant) -> Option<GrowthAction> {
        MemoryGrowth::on_pressure(self, pressure, now)
    }

    fn last_reason(&self) -> Option<String> {
        MemoryGrowth::last_reason(self).map(|reason| reason.to_string())
    }

    fn applied(&mut self) {
        MemoryGrowth::applied(self)
    }

    fn refused(&mut self, now: Instant) {
        MemoryGrowth::refused(self, now)
    }

    fn retry_in(&self, now: Instant) -> Option<Duration> {
        MemoryGrowth::retry_in(self, now)
    }
}
