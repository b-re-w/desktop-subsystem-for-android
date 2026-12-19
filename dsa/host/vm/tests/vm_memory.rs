//! How a user's Android VM is sized and how it grows and shrinks while it runs, as the session
//! drives [`MemoryGrowth`] with the guest's reports. These tests were in the host core's memory
//! tests until the VM's sizing and growth moved here.

use std::time::{Duration, Instant};

use dsa_host_core::memory::GuestPressure;

const MIB: u64 = 1024;

/// The guest of a 1536 MiB VM: 62 MiB of it the kernel keeps for itself from boot.
const BOOT_TOTAL_MB: u64 = 1536 - 62;

fn pressure(total_mb: u64, available_mb: u64, stall: f64) -> GuestPressure {
    GuestPressure {
        mem_total_kb: total_mb * MIB,
        mem_available_kb: available_mb * MIB,
        stall_percent: stall,
    }
}

#[test]
fn nfr2_the_vm_grows_when_the_guest_runs_short_up_to_its_maximum() {
    use dsa_host_core::memory::GrowthAction;
    use dsa_host_vm::vm_memory::MemoryGrowth;
    let start = Instant::now();
    let mut growth = MemoryGrowth::new(3072, 6144);
    // Plenty free: nothing to do.
    assert_eq!(growth.on_pressure(&pressure(2900, 1500, 0.0), start), None);
    // Short, and its tasks stall on memory: grows to what it uses (2600 MiB) plus a third
    // again, in whole 128 MiB blocks.
    assert_eq!(
        growth.on_pressure(&pressure(2900, 300, 12.0), start),
        Some(GrowthAction::Resize(3584))
    );
    growth.applied();
    // The guest sees it; still short a while later: grows on, to the maximum and no further.
    let mut later = start;
    for (total, grown) in [(3400, 4224), (4100, 5120), (4900, 6144)] {
        later += Duration::from_secs(6);
        assert_eq!(
            growth.on_pressure(&pressure(total, 300, 20.0), later),
            Some(GrowthAction::Resize(grown))
        );
        growth.applied();
    }
    let later = later + Duration::from_secs(6);
    assert_eq!(growth.on_pressure(&pressure(5900, 300, 20.0), later), None);
    assert_eq!(growth.current_mb(), 6144);
}

#[test]
fn nfr2_the_vm_grows_only_as_far_as_the_guest_needs_since_added_memory_keeps_its_page_records() {
    use dsa_host_core::memory::GrowthAction;
    use dsa_host_vm::vm_memory::MemoryGrowth;
    let start = Instant::now();
    let mut growth = MemoryGrowth::new(2048, 29042);
    // As on the owner's PC: Android had grown to 2560 MiB (2483 MiB after the kernel's own)
    // and ran short with 509 MiB available. Half the size again took it to 3840 MiB; what it
    // uses plus 768 MiB of headroom, and at least 512 MiB more, is 3072 MiB.
    assert_eq!(
        growth.on_pressure(&pressure(1950, 450, 12.0), start),
        Some(GrowthAction::Resize(2560))
    );
    growth.applied();
    let t = start + Duration::from_secs(6);
    // 2.7% stalled is a guest that reclaim and zram keep up with: it keeps its size.
    assert!(!matches!(
        growth.on_pressure(&pressure(2483, 509, 2.7), t),
        Some(GrowthAction::Resize(_))
    ));
    // Once its tasks wait on memory, it grows by what it needs, not by half its size.
    assert_eq!(
        growth.on_pressure(&pressure(2483, 509, 12.0), t),
        Some(GrowthAction::Resize(3072))
    );
    growth.applied();
    // A guest that uses almost all of it grows by about a third again.
    let t = t + Duration::from_secs(6);
    assert_eq!(
        growth.on_pressure(&pressure(2995, 100, 30.0), t),
        Some(GrowthAction::Resize(3968))
    );
}

#[test]
fn nfr2_a_boot_burst_that_reclaim_and_zram_absorb_does_not_grow_the_vm() {
    use dsa_host_core::memory::GrowthAction;
    use dsa_host_vm::vm_memory::MemoryGrowth;
    // dev.39 on the owner's PC, no app open (check-dev39/snap/host/dsa-hostd.log): the VM
    // started at 1536 MiB and grew three times in the first 45 s, on reports of 435 MiB
    // available with 0.0% stalled, 257 MiB with 3.4% and 385 MiB with 2.5%. Ten minutes later
    // Android used 487 MiB, and the 1536 MiB added kept 24 MiB of page structures for the rest
    // of the run. Not one of those reports had tasks waiting on memory long enough to matter.
    let start = Instant::now();
    let mut growth = MemoryGrowth::new(1536, 29042);
    let reports = [(435, 0.0), (257, 3.4), (385, 2.5), (300, 4.9), (420, 0.6)];
    let mut t = start;
    let mut said = Vec::new();
    for _ in 0..12 {
        for (available, stall) in reports {
            match growth.on_pressure(&pressure(BOOT_TOTAL_MB, available, stall), t) {
                None => {}
                Some(GrowthAction::Wait(line)) => said.push(line),
                other => panic!("{available} MiB available, {stall}% stalled: {other:?}"),
            }
            t += Duration::from_secs(2);
        }
    }
    assert_eq!(growth.current_mb(), 1536, "the VM keeps its start size");
    // It says why it does not grow, with the numbers, once for the stretch rather than at
    // every report.
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].contains("435 MiB available"), "{}", said[0]);
    assert!(said[0].contains("0.0% stalled"), "{}", said[0]);
    assert!(said[0].contains("stays at 1536 MiB"), "{}", said[0]);
}

#[test]
fn nfr2_a_vm_held_at_its_size_says_so_once_a_stretch_and_every_five_minutes_while_it_lasts() {
    use dsa_host_core::memory::GrowthAction;
    use dsa_host_vm::vm_memory::MemoryGrowth;
    let start = Instant::now();
    let at = |s: u64| start + Duration::from_secs(s);
    let mut growth = MemoryGrowth::new(1536, 29042);
    let short = || pressure(BOOT_TOTAL_MB, 450, 1.0);
    let calm = || pressure(BOOT_TOTAL_MB, 700, 0.0);
    let waits = |action: Option<GrowthAction>| matches!(action, Some(GrowthAction::Wait(_)));
    assert!(waits(growth.on_pressure(&short(), at(0))));
    assert!(!waits(growth.on_pressure(&short(), at(2))));
    // A new stretch within the minute is not said again; one after it is.
    assert!(!waits(growth.on_pressure(&calm(), at(10))));
    assert!(!waits(growth.on_pressure(&short(), at(20))));
    assert!(!waits(growth.on_pressure(&calm(), at(40))));
    assert!(waits(growth.on_pressure(&short(), at(70))));
    // A stretch that lasts is said again every five minutes.
    let mut said = 0;
    for s in (72..=670).step_by(2) {
        said += usize::from(waits(growth.on_pressure(&short(), at(s))));
    }
    assert_eq!(said, 2, "at 370 s and 670 s");
}

#[test]
fn nfr2_the_vm_grows_at_once_when_the_guests_tasks_stall_on_memory() {
    use dsa_host_core::memory::GrowthAction;
    use dsa_host_vm::vm_memory::{GrowthReason, MemoryGrowth};
    let start = Instant::now();
    let mut growth = MemoryGrowth::new(1536, 29042);
    // The same 435 MiB available, but tasks waited on memory 12% of the last 10 s: what it
    // uses (1039 MiB) plus 768 MiB of headroom is under the least step, 512 MiB.
    assert_eq!(
        growth.on_pressure(&pressure(BOOT_TOTAL_MB, 435, 12.0), start),
        Some(GrowthAction::Resize(2048))
    );
    assert_eq!(growth.last_reason(), Some(GrowthReason::Stalled));
    assert!(GrowthReason::Stalled.to_string().contains("10%"));
}

#[test]
fn nfr2_the_vm_grows_at_once_when_the_guest_is_nearly_out_of_memory() {
    use dsa_host_core::memory::GrowthAction;
    use dsa_host_vm::vm_memory::{GrowthReason, MemoryGrowth};
    let start = Instant::now();
    let mut growth = MemoryGrowth::new(1536, 29042);
    // Under 128 MiB available (a sixteenth of the guest, at least 128 MiB) with nothing stalled
    // yet: an app that is allocating fast gets the memory before lmkd ends anything.
    assert_eq!(
        growth.on_pressure(&pressure(BOOT_TOTAL_MB, 100, 0.0), start),
        Some(GrowthAction::Resize(2176))
    );
    assert_eq!(
        growth.last_reason(),
        Some(GrowthReason::NearlyOut { floor_mb: 128 })
    );
    // On a larger guest the floor is a sixteenth of it.
    let mut large = MemoryGrowth::new(4096, 29042);
    assert!(matches!(
        large.on_pressure(&pressure(4000, 240, 0.0), start),
        Some(GrowthAction::Resize(_))
    ));
    assert_eq!(
        large.last_reason(),
        Some(GrowthReason::NearlyOut { floor_mb: 250 })
    );
}

#[test]
fn nfr2_the_vm_grows_when_the_guest_stays_short_and_stalled_for_30_seconds() {
    use dsa_host_core::memory::GrowthAction;
    use dsa_host_vm::vm_memory::{GrowthReason, MemoryGrowth};
    let start = Instant::now();
    let at = |s: u64| start + Duration::from_secs(s);
    let mut growth = MemoryGrowth::new(1536, 29042);
    let strained = || pressure(BOOT_TOTAL_MB, 400, 6.0);
    let resized = |action: Option<GrowthAction>| matches!(action, Some(GrowthAction::Resize(_)));
    // Short with 6% stalled, as the guest reports it every 2 s while it is short.
    for s in (0..30).step_by(2) {
        assert!(!resized(growth.on_pressure(&strained(), at(s))), "{s} s");
    }
    // A report that finds it not short starts the count again.
    assert!(!resized(
        growth.on_pressure(&pressure(BOOT_TOTAL_MB, 700, 0.0), at(30))
    ));
    for s in (32..62).step_by(2) {
        assert!(!resized(growth.on_pressure(&strained(), at(s))), "{s} s");
    }
    // So does a report under 5% stalled.
    assert!(!resized(
        growth.on_pressure(&pressure(BOOT_TOTAL_MB, 400, 4.0), at(62))
    ));
    for s in (64..90).step_by(2) {
        assert!(!resized(growth.on_pressure(&strained(), at(s))), "{s} s");
    }
    // And a silence of more than 10 s, in which the guest said nothing of itself.
    for s in (102..132).step_by(2) {
        assert!(!resized(growth.on_pressure(&strained(), at(s))), "{s} s");
    }
    // 30 s on end short and stalled: it grows, by what it uses plus headroom (1074 + 768 MiB,
    // the least step 512 MiB).
    assert_eq!(
        growth.on_pressure(&strained(), at(132)),
        Some(GrowthAction::Resize(2048))
    );
    assert_eq!(
        growth.last_reason(),
        Some(GrowthReason::Sustained { secs: 30 })
    );
    growth.applied();
    // The next growth needs its own 30 s.
    let grown = || pressure(2048 - 62, 450, 6.0);
    for s in (138..162).step_by(2) {
        assert!(!resized(growth.on_pressure(&grown(), at(s))), "{s} s");
    }
    assert!(resized(growth.on_pressure(&grown(), at(168))));
}

#[test]
fn nfr2_the_vm_gives_memory_back_on_the_next_calm_report_but_not_below_its_base() {
    use dsa_host_core::memory::GrowthAction;
    use dsa_host_vm::vm_memory::MemoryGrowth;
    let start = Instant::now();
    let mut growth = MemoryGrowth::new(3072, 16384);
    assert_eq!(
        growth.on_pressure(&pressure(2900, 100, 0.0), start),
        Some(GrowthAction::Resize(3840))
    );
    growth.applied();
    // Still settling right after the growth.
    let t = start + Duration::from_secs(2);
    assert_eq!(growth.on_pressure(&pressure(4400, 3000, 0.0), t), None);
    // The apps closed: the first calm report after the growth settled takes the memory
    // back, to what the guest uses plus headroom, here the base. No calm stretch to wait out.
    let t = start + Duration::from_secs(5);
    assert_eq!(
        growth.on_pressure(&pressure(4400, 3600, 0.0), t),
        Some(GrowthAction::Resize(3072))
    );
    let t = t + Duration::from_secs(5);
    assert_eq!(growth.on_pressure(&pressure(2900, 2000, 0.0), t), None);
}

#[test]
fn nfr2_growing_stops_when_added_memory_never_reaches_the_guest() {
    use dsa_host_core::memory::GrowthAction;
    use dsa_host_vm::vm_memory::MemoryGrowth;
    let start = Instant::now();
    let mut growth = MemoryGrowth::new(3072, 16384);
    assert!(matches!(
        growth.on_pressure(&pressure(2900, 100, 0.0), start),
        Some(GrowthAction::Resize(_))
    ));
    growth.applied();
    let t = start + Duration::from_secs(31);
    assert!(matches!(
        growth.on_pressure(&pressure(2900, 100, 0.0), t),
        Some(GrowthAction::GiveUp(_))
    ));
    assert!(growth.stopped());
    assert_eq!(growth.on_pressure(&pressure(2900, 100, 0.0), t), None);
}

#[test]
fn nfr2_a_timed_out_shrink_is_retried_in_smaller_steps_until_the_vm_is_back_at_its_base() {
    use dsa_host_core::memory::GrowthAction;
    use dsa_host_vm::vm_memory::MemoryGrowth;
    let start = Instant::now();
    let mut growth = MemoryGrowth::new(3072, 16384);
    assert_eq!(
        growth.on_pressure(&pressure(2900, 100, 0.0), start),
        Some(GrowthAction::Resize(3840))
    );
    growth.applied();
    // The apps closed: all 768 MiB is asked back at once, and Hyper-V times out.
    let t = start + Duration::from_secs(5);
    assert_eq!(
        growth.on_pressure(&pressure(4400, 3600, 0.0), t),
        Some(GrowthAction::Resize(3072))
    );
    growth.refused(t);
    assert_eq!(
        growth.current_mb(),
        3840,
        "the VM counts as still at its size"
    );
    assert!(!growth.stopped(), "a failure does not stop later resizes");
    assert_eq!(growth.retry_in(t), Some(Duration::from_secs(5)));
    // Nothing during the wait.
    let t = t + Duration::from_secs(2);
    assert_eq!(growth.on_pressure(&pressure(4400, 3600, 0.0), t), None);
    // Then half the step that failed (384 MiB, in whole 128 MiB blocks).
    let t = t + Duration::from_secs(3);
    assert_eq!(
        growth.on_pressure(&pressure(4100, 3300, 0.0), t),
        Some(GrowthAction::Resize(3456))
    );
    // It times out again: half again, after twice the wait.
    growth.refused(t);
    assert_eq!(growth.retry_in(t), Some(Duration::from_secs(10)));
    let t = t + Duration::from_secs(10);
    assert_eq!(
        growth.on_pressure(&pressure(4100, 3300, 0.0), t),
        Some(GrowthAction::Resize(3584))
    );
    growth.applied();
    // Each step that goes through lets the next double, down to the base.
    let t = t + Duration::from_secs(5);
    assert_eq!(
        growth.on_pressure(&pressure(3800, 3000, 0.0), t),
        Some(GrowthAction::Resize(3072))
    );
    growth.applied();
    assert_eq!(growth.current_mb(), 3072);
    // And it still grows when the guest runs short again.
    let t = t + Duration::from_secs(5);
    assert_eq!(
        growth.on_pressure(&pressure(2900, 100, 0.0), t),
        Some(GrowthAction::Resize(3840))
    );
}

#[test]
fn nfr2_a_refused_growth_is_retried_smaller_and_the_wait_never_passes_five_minutes() {
    use dsa_host_core::memory::GrowthAction;
    use dsa_host_vm::vm_memory::MemoryGrowth;
    let start = Instant::now();
    let mut growth = MemoryGrowth::new(3072, 16384);
    let mut t = start;
    let mut asked = Vec::new();
    for _ in 0..12 {
        match growth.on_pressure(&pressure(2900, 100, 0.0), t) {
            Some(GrowthAction::Resize(mb)) => {
                asked.push(mb);
                growth.refused(t);
                assert_eq!(growth.current_mb(), 3072);
                let wait = growth.retry_in(t).expect("a wait after a failure");
                assert!(wait <= Duration::from_secs(300), "{wait:?}");
                t += wait;
            }
            other => panic!("expected another try, got {other:?}"),
        }
    }
    // Each try half the one before, down to the guest's 128 MiB blocks.
    assert_eq!(&asked[..5], &[3840, 3456, 3328, 3200, 3200]);
    assert!(asked[5..].iter().all(|&mb| mb == 3200), "{asked:?}");
    assert!(!growth.stopped());
}

#[test]
fn nfr2_the_vm_is_sized_to_the_host_less_what_the_host_keeps() {
    use dsa_host_vm::vm_memory::{automatic_vm_memory_mb, vm_memory_mb};
    // A tenth of a large host, at least 2 GiB of a small one.
    assert_eq!(automatic_vm_memory_mb(32768), 32768 - 3276);
    assert_eq!(automatic_vm_memory_mb(8192), 6144);
    // Never less than Android needs to boot.
    assert_eq!(automatic_vm_memory_mb(3072), 2048);
    // The user's limit wins, within what the host has.
    assert_eq!(vm_memory_mb(32768, 4096), 4096);
    assert_eq!(vm_memory_mb(8192, 65536), 8192);
    assert_eq!(vm_memory_mb(32768, 0), 32768 - 3276);
}

#[test]
fn nfr2_without_a_limit_the_vm_may_grow_to_half_the_host() {
    use dsa_host_vm::vm_memory::half_host_vm_memory_mb;
    // Half of any host, with no fixed ceiling.
    assert_eq!(half_host_vm_memory_mb(16384, 0), 8192);
    assert_eq!(half_host_vm_memory_mb(65536, 0), 32768);
    assert_eq!(half_host_vm_memory_mb(131072, 0), 65536);
    // Never less than Android needs to boot.
    assert_eq!(half_host_vm_memory_mb(2048, 0), 2048);
    // The user's limit wins, within what the host has.
    assert_eq!(half_host_vm_memory_mb(32768, 24576), 24576);
    assert_eq!(half_host_vm_memory_mb(8192, 65536), 8192);
}

#[test]
fn nfr2_memory_plan_matches_windows_sizing() {
    use dsa_host_vm::vm_memory::{growth_max_mb, memory_plan, start_mb, GrowthCeiling::*};
    const GIB: u64 = 1024;
    // The VM starts at 1.5 GiB whatever the limit, and grows to the computer less what it
    // keeps. A limit below the least a VM is given (2 GiB) is that least, so even then the VM
    // can grow by half a gibibyte past its start.
    for limit in [0, 1024, 1536, 2048, 4096, 8192] {
        assert_eq!(start_mb(limit), 1536, "limit {limit}");
    }
    let table: [(u32, u64, Option<u64>); 15] = [
        (0, 8 * GIB, Some(6144)),
        (0, 16 * GIB, Some(16 * GIB - 2048)),
        (0, 32 * GIB, Some(32 * GIB - 3276)),
        (1024, 8 * GIB, Some(2048)),
        (1024, 32 * GIB, Some(2048)),
        (2048, 16 * GIB, Some(2048)),
        (2048, 32 * GIB, Some(2048)),
        (4096, 8 * GIB, Some(4096)),
        (4096, 16 * GIB, Some(4096)),
        (4096, 32 * GIB, Some(4096)),
        (8192, 8 * GIB, Some(8192)),
        (8192, 16 * GIB, Some(8192)),
        (8192, 32 * GIB, Some(8192)),
        (0, 3 * GIB, Some(2048)),
        (16384, 8 * GIB, Some(8192)),
    ];
    for (limit, total, expected) in table {
        assert_eq!(
            growth_max_mb(limit, Some(total), HostLessReserve),
            expected,
            "limit {limit}, total {total}"
        );
        // A maximum that is not above the start is no growth.
        let plan = memory_plan(None, limit, Some(total), HostLessReserve);
        assert_eq!(plan.start_mb, 1536);
        assert_eq!(plan.max_mb, expected.filter(|max| *max > 1536));
        assert!(plan.max_mb.is_some(), "limit {limit}, total {total}");
    }
    // A fixed size in the configuration never grows, whatever the limit.
    let plan = memory_plan(Some(4096), 8192, Some(32 * GIB), HostLessReserve);
    assert_eq!((plan.start_mb, plan.max_mb), (4096, None));
}

#[test]
fn nfr2_half_host_ceiling_matches_macos_sizing() {
    use dsa_host_vm::vm_memory::{memory_plan, GrowthCeiling::HalfHost};
    let plan = |limit, total| {
        let plan = memory_plan(None, limit, Some(total), HalfHost);
        (plan.start_mb, plan.max_mb)
    };
    // No limit: the default start, growing to half the computer's memory.
    assert_eq!(plan(0, 16384), (1536, Some(8192)));
    assert_eq!(plan(0, 65536), (1536, Some(32768)));
    assert_eq!(plan(0, 8192), (1536, Some(4096)));
    // A limit is how far it grows, within what the computer has, even above half of it.
    assert_eq!(plan(6144, 32768), (1536, Some(6144)));
    assert_eq!(plan(24576, 32768), (1536, Some(24576)));
    assert_eq!(plan(2048, 32768), (1536, Some(2048)));
    let fixed = memory_plan(Some(4096), 0, Some(65536), HalfHost);
    assert_eq!((fixed.start_mb, fixed.max_mb), (4096, None));
}

#[test]
fn nfr2_unreadable_memory_keeps_the_start_size() {
    use dsa_host_vm::vm_memory::{growth_max_mb, memory_plan, GrowthCeiling::*};
    for ceiling in [HostLessReserve, HalfHost] {
        assert_eq!(growth_max_mb(0, None, ceiling), None);
        assert_eq!(growth_max_mb(8192, None, ceiling), None);
        let plan = memory_plan(None, 8192, None, ceiling);
        assert_eq!((plan.start_mb, plan.max_mb), (1536, None));
    }
}

#[test]
fn nfr2_the_sizing_line_names_the_user_the_start_the_limit_and_the_growth() {
    use dsa_host_vm::vm_memory::MemoryPlan;
    let grows = MemoryPlan {
        start_mb: 2048,
        max_mb: Some(6144),
    };
    assert_eq!(
        grows.describe("S-1-5-21", 0),
        "memory: S-1-5-21's Android starts with 2048 MiB and may grow to 6144 MiB (automatic)"
    );
    let stays = MemoryPlan {
        start_mb: 2048,
        max_mb: None,
    };
    assert_eq!(
        stays.describe("uid:1000", 2048),
        "memory: uid:1000's Android starts with 2048 MiB and may grow to its start \
         (their limit 2048 MiB)"
    );
}

#[test]
fn nfr2_failed_growth_keeps_the_start_size() {
    use dsa_host_vm::vm_memory::growth_failed_line;
    assert_eq!(
        growth_failed_line("the host refused", Some(2048)),
        "memory: the Android VM cannot grow on this computer (the host refused); it keeps the \
         2048 MiB it started with"
    );
    assert_eq!(
        growth_failed_line("the host refused", None),
        "memory: the Android VM cannot grow on this computer (the host refused); it keeps the \
         memory it started with"
    );
}

#[test]
fn nfr2_failed_growth_is_retried_next_boot() {
    use dsa_host_vm::vm_memory::{memory_plan, GrowthCeiling::HostLessReserve};
    // A failure is only logged: the next start is sized by the same plan as the one that failed.
    let before = memory_plan(None, 0, Some(16384), HostLessReserve);
    let _ = dsa_host_vm::vm_memory::growth_failed_line("the host refused", Some(2048));
    let after = memory_plan(None, 0, Some(16384), HostLessReserve);
    assert_eq!(before, after);
    assert!(after.max_mb.is_some());
}

#[test]
fn fr32_apps_see_the_start_size_of_a_vm_that_does_not_grow() {
    use dsa_host_vm::vm_memory::MemoryPlan;
    let fixed = MemoryPlan {
        start_mb: 4096,
        max_mb: None,
    };
    assert_eq!(fixed.grows_to_mb(), 4096);
    let growing = MemoryPlan {
        start_mb: 2048,
        max_mb: Some(14 * 1024),
    };
    assert_eq!(growing.grows_to_mb(), 14 * 1024);
}
#[test]
fn fr19_automatic_memory_is_the_default_size() {
    assert_eq!(
        dsa_host_vm::vm_memory::sized_memory_mb(0, Some(65536)),
        dsa_host_vm::vm_memory::DEFAULT_MEMORY_MB
    );
    assert_eq!(dsa_host_vm::vm_memory::sized_memory_mb(2048, None), 2048);
}

#[test]
fn nfr2_the_vm_boots_at_one_and_a_half_gib_and_grows_from_there() {
    // The page records the guest kernel keeps for its boot memory stay resident while the VM
    // runs, so the VM boots small and grows instead.
    assert_eq!(dsa_host_vm::vm_memory::DEFAULT_MEMORY_MB, 1536);
    assert_eq!(
        dsa_host_vm::vm_memory::sized_memory_mb(0, Some(32768)),
        1536
    );
    assert_eq!(dsa_host_vm::vm_memory::sized_memory_mb(0, None), 1536);
    // A user's limit is how far the VM grows, never less than the least a VM is given.
    assert_eq!(dsa_host_vm::vm_memory::sized_memory_mb(2048, None), 2048);
}
