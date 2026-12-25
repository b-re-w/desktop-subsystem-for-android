//! The size of the graphics memory's window and the layout its grants are handed out in, and the
//! cap of the settings on its way to the renderer. What backs a piece, and gives it back, is
//! tested where the renderer asks for it (`graphics_memory_test.cpp`) and where the guest's
//! kernel lends it (`dsx/hal/lent_graphics.rs`).

use std::sync::Arc;

use dsa_host_core::graphics_memory::{
    cap_class_count, cap_class_granules, cap_layout_bytes, data_window, table_slots, table_unit_of,
    table_units_max, write_grants_header, DataWindow, CAPPED_WINDOW_LIMIT_BYTES, GRANTS_MAGIC,
    GRANT_ENTRY_BYTES, GRANULE, RELEASE_SLOT_ENTRY_BYTES, TABLE_UNIT_BYTES, UNIT_SLOTS,
    UNIT_SLOT_BYTES, UNIT_TABLE_BYTES,
};

const MIB: u64 = 1024 * 1024;
const GIB: u64 = 1024 * MIB;

fn no_cap(host_memory: u64) -> DataWindow {
    data_window(None, host_memory).unwrap()
}

#[test]
fn pr7_the_window_has_no_cap_but_the_hosts_memory_unless_one_is_set() {
    // No setting: as large as the host's memory, a power of two, and no cap.
    assert_eq!(
        data_window(None, 32 * GIB),
        Some(DataWindow {
            window_bytes: 32 * GIB,
            cap_bytes: None
        })
    );
    assert_eq!(data_window(None, 24 * GIB).unwrap().window_bytes, 32 * GIB);
    // A host that does not say its memory still gets a window far past the old 512 MiB.
    assert!(data_window(None, 0).unwrap().window_bytes >= 16 * GIB);
    // A cap the user set: kept exactly, in whole granules. The window holds the cap's layout,
    // in which a grant that fits under the cap always finds a free range, so the cap, never
    // the window's end or its free ranges, is what refuses a piece. 768 MiB: fifteen classes,
    // 23 GiB, a 32 GiB window (it was the 1 GiB power of two past the cap, whose free ranges ran
    // out before the cap once grants came and went).
    assert_eq!(cap_layout_bytes(768 * MIB), Some(23 * GIB));
    assert_eq!(
        data_window(Some(768), 32 * GIB),
        Some(DataWindow {
            window_bytes: 32 * GIB,
            cap_bytes: Some(768 * MIB)
        })
    );
    // 512 MiB: fourteen classes of 1 GiB.
    assert_eq!(cap_layout_bytes(512 * MIB), Some(14 * GIB));
    assert_eq!(
        data_window(Some(512), 32 * GIB),
        Some(DataWindow {
            window_bytes: 16 * GIB,
            cap_bytes: Some(512 * MIB)
        })
    );
    // The layout does not grow with the host's memory, and a small host gets it too.
    assert_eq!(
        data_window(Some(512), 8 * GIB).unwrap().window_bytes,
        16 * GIB
    );
    assert_eq!(data_window(Some(512), 0).unwrap().window_bytes, 16 * GIB);
    // A cap whose layout passes both the window with no cap and 64 GiB (4 GiB: 136 GiB) gets
    // the larger of the two, past the cap still.
    assert_eq!(
        data_window(Some(4096), 32 * GIB),
        Some(DataWindow {
            window_bytes: 64 * GIB,
            cap_bytes: Some(4 * GIB)
        })
    );
    assert_eq!(
        data_window(Some(4096), 256 * GIB).unwrap().window_bytes,
        256 * GIB
    );
    // A cap past even that: the power of two past the cap.
    assert_eq!(
        data_window(Some(100 * 1024), 32 * GIB)
            .unwrap()
            .window_bytes,
        128 * GIB
    );
    assert_eq!(data_window(Some(u64::MAX), 32 * GIB), None);
    // Too small to hold one 16 MiB block.
    assert_eq!(data_window(Some(8), 32 * GIB), None);
}

#[test]
fn pr7_zero_still_turns_the_graphics_memory_off() {
    assert_eq!(data_window(Some(0), 32 * GIB), None);
}

#[test]
fn pr7_a_capped_window_holds_a_layout_in_which_only_the_cap_refuses_a_grant() {
    // Every cap up to 2 GiB, on any host, gets a window that holds its layout; past the window
    // with no cap only when that is under 64 GiB, so a cap takes no
    // more address space than a 64 GiB host does with no cap.
    for host_memory in [0, 8 * GIB, 16 * GIB, 32 * GIB] {
        for mb in 16..=2048u64 {
            let window = data_window(Some(mb), host_memory).unwrap();
            let cap = window.cap_bytes.unwrap();
            assert!(window.window_bytes.is_power_of_two(), "{mb} MiB");
            assert!(
                cap_layout_bytes(cap).unwrap() <= window.window_bytes,
                "{mb} MiB"
            );
            assert!(window.window_bytes > cap, "{mb} MiB");
            assert!(window.window_bytes <= CAPPED_WINDOW_LIMIT_BYTES, "{mb} MiB");
        }
    }
    // The layout: classes up to the one whose slot holds the whole cap, each with room for
    // twice the cap in whole slots, so a grant that fits under the cap always finds a slot.
    for granules in [1u64, 2, 3, 256, 12288, 16368, 16384, 32768] {
        let classes = cap_class_count(granules);
        assert!(1u64 << (classes - 1) >= granules, "{granules}");
        assert!(
            classes == 1 || 1u64 << (classes - 2) < granules,
            "{granules}"
        );
        for class in 0..classes {
            let region = cap_class_granules(granules, class);
            assert!(region >= 2 * granules, "{granules} {class}");
            assert_eq!(region % (1 << class), 0, "{granules} {class}");
            assert!(region < 2 * granules + (1 << class), "{granules} {class}");
        }
    }
    assert_eq!(cap_class_count(0), 0);
    // A 1023 MiB cap: fifteen classes, the last of 16384 granules, 30 GiB in all.
    assert_eq!(cap_class_count(16368), 15);
    assert_eq!(cap_layout_bytes(1023 * MIB), Some(491_328 * GRANULE));
    // The renderer lays a capped window out the same way.
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let header =
        std::fs::read_to_string(root.join("../../dsx/hal/graphics/include/dsx_graphics_memory.h"))
            .unwrap();
    for line in [
        "    while ((uint64_t(1) << cls) < granules) ++cls;",
        "    return capGranules ? capClassOf(capGranules) + 1 : 0;",
        "    return (2 * capGranules + slot - 1) / slot * slot;",
        "        total += capClassGranules(capGranules, cls);",
    ] {
        assert!(header.contains(line), "{line}");
    }
}

#[test]
fn pr7_the_table_never_refuses_a_grant_while_the_window_has_room() {
    // A grant is at least one granule, so a window holds at most a grant per granule: the
    // table may grow to hold that many, whatever the window.
    let mut window = 16 * MIB;
    while window <= 1024 * GIB {
        let data = DataWindow {
            window_bytes: window,
            cap_bytes: None,
        };
        assert!(
            table_slots(table_units_max(&data)) >= window / GRANULE,
            "{window}"
        );
        window *= 2;
    }
}

#[test]
fn pr7_the_grants_header_is_the_one_the_renderer_and_the_kernel_read() {
    assert_eq!(GRANT_ENTRY_BYTES, 64);
    assert_eq!(RELEASE_SLOT_ENTRY_BYTES, 8);
    assert_eq!(UNIT_SLOTS, 8192);
    assert_eq!(UNIT_TABLE_BYTES, 512 * 1024);
    assert_eq!(UNIT_SLOT_BYTES, 64 * 1024);
    assert_eq!(TABLE_UNIT_BYTES, 576 * 1024);
    assert_eq!(table_unit_of(8190), 0);
    assert_eq!(table_unit_of(8191), 1);
    let mut table = vec![0xFFu8; 128];
    assert!(write_grants_header(&mut table, 0x1234, 32 * GIB, 0));
    assert_eq!(&table[..8], &GRANTS_MAGIC);
    let field = |at: usize| u64::from_le_bytes(table[at..at + 8].try_into().unwrap());
    assert_eq!(field(8), 0x1234);
    assert_eq!(field(16), 32 * GIB);
    assert_eq!(field(24), GRANULE);
    assert_eq!(field(32), 0);
    // No renderer has taken it over yet, and sequence numbers start at 1.
    assert_eq!(field(40), 0);
    assert_eq!(field(48), 1);
    assert_eq!(field(56), table_slots(1));
    assert!(!write_grants_header(&mut [0u8; 16], 1, 32 * GIB, 0));
    // The renderer's and the guest kernel's layout.
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let header =
        std::fs::read_to_string(root.join("../../dsx/hal/graphics/include/dsx_graphics_memory.h"))
            .unwrap();
    for line in [
        "inline constexpr char kGrantsMagic[8] = {'D', 'S', 'A', 'G', 'R', 'N', 'T', '3'};",
        "inline constexpr uint64_t kGraphicsGranule = 64 * 1024;",
        "inline constexpr uint64_t kGrantsHeaderBytes = 64;",
        "inline constexpr uint64_t kGrantsRegionIdAt = 8;",
        "inline constexpr uint64_t kGrantsDataLengthAt = 16;",
        "inline constexpr uint64_t kGrantsGranuleAt = 24;",
        "inline constexpr uint64_t kGrantsAckBytesAt = 32;",
        "inline constexpr uint64_t kGrantsGenerationAt = 40;",
        "inline constexpr uint64_t kGrantsNextSeqAt = 48;",
        "inline constexpr uint64_t kGrantsSlotsAt = 56;",
        "inline constexpr uint64_t kGrantEntryBytes = 64;",
        "inline constexpr uint64_t kReleaseSlotEntryBytes = 8;",
        "inline constexpr uint64_t kUnitSlots = 8192;",
        "inline constexpr uint64_t kUnitTableBytes = kUnitSlots * kGrantEntryBytes;",
        "inline constexpr uint64_t kUnitSlotBytes = kUnitSlots * kReleaseSlotEntryBytes;",
        "return windowLength / kGraphicsGranule / kUnitSlots + 1;",
    ] {
        assert!(header.contains(line), "{line}");
    }
    let kernel = std::fs::read_to_string(
        root.join("../../dsx/kernel/linux/arch/hosted/net/graphics_memory.c"),
    )
    .unwrap();
    let defined: Vec<String> = kernel
        .lines()
        .map(|line| line.split_whitespace().collect::<Vec<_>>().join(" "))
        .collect();
    for line in [
        "#define DSA_GRAPHICS_GRANULE 0x10000ULL",
        "#define DSA_GRANTS_MAGIC \"DSAGRNT3\"",
        "#define DSA_GRANT_ENTRY_BYTES 64",
        "#define DSA_RELEASE_SLOT_ENTRY_BYTES 8",
        "#define DSA_UNIT_SLOTS 8192ULL",
        "#define DSA_GRANTS_REGION_ID_AT 8",
        "#define DSA_GRANTS_DATA_LENGTH_AT 16",
        "#define DSA_GRANTS_GRANULE_AT 24",
        "#define DSA_GRANTS_SLOTS_AT 56",
    ] {
        assert!(defined.iter().any(|it| it == line), "{line}");
    }
}

/// A guest whose kernel lends its graphics memory in `window`.
struct LendingLauncher {
    window: DataWindow,
    vm_id: Option<String>,
}

impl dsa_host_core::test_guest::TestGuest for LendingLauncher {
    fn start(&mut self, _: &dsa_protocol::auth::BootSecret) -> Result<(), String> {
        Ok(())
    }
    fn stop(&mut self, _: std::time::Duration) -> Result<(), String> {
        Ok(())
    }
    fn vm_id(&self) -> Option<String> {
        self.vm_id.clone()
    }
    fn graphics_window(&self) -> Option<DataWindow> {
        Some(self.window)
    }
}

/// The cap the renderer is told for a guest that lends its graphics memory in `window`, once the
/// guest runs.
fn told_cap(window: DataWindow) -> u64 {
    let vm_id = Some("a3c1e2f0-0000-4000-8000-000000000002".to_string());
    told_cap_of(LendingLauncher { window, vm_id })
}

/// The cap the renderer is told for the guest `launcher` runs, once it runs.
fn told_cap_of(launcher: LendingLauncher) -> u64 {
    use dsa_host_core::android_api::conformance::RunningService;
    use dsa_host_core::handshake::ControlHandshake;
    use dsa_host_core::host_api::{HostApiClient, PerUser, UserAndroid};
    use dsa_host_core::session::{Session, SessionConfig};
    use std::time::{Duration, Instant};
    const WAIT: Duration = Duration::from_secs(10);

    let window = launcher.window;
    let (control, _guest) = dsa_transport::memory::pair();
    let session = Arc::new(Session::new(
        launcher,
        Box::new(control),
        ControlHandshake::new("dsa-host test", WAIT),
        SessionConfig {
            connect_timeout: WAIT,
            stop_timeout: WAIT,
            ..SessionConfig::default()
        },
    ));
    let android = session.clone();
    let (listener, mut connector) = dsa_transport::local::pair();
    let _service = RunningService::start(
        Box::new(listener),
        Arc::new(PerUser::new(move |_: &str| {
            Ok(android.clone() as Arc<dyn UserAndroid>)
        })),
    );
    // The session rings at each change of its state, the start of a boot among them.
    let changed = dsa_host_core::queue::Bell::new();
    session.ring_on_change(&changed);
    session.start();
    let deadline = Instant::now() + WAIT;
    let mut seen = 0;
    while session.running_boot().is_none() {
        assert!(Instant::now() < deadline, "the guest never ran");
        changed.wait_until(&mut seen, Some(deadline));
    }
    changed.close();
    assert_eq!(session.graphics_window(), Some(window));
    let mut client = HostApiClient::connect(&mut connector, "test", WAIT).unwrap();
    let cap = client.graphics_memory_cap().unwrap();
    session.stop();
    cap
}

// A guest without a runtime ID runs all the same: what its launcher said of its graphics memory
// stays until it ends.
#[test]
fn pr7_a_guest_without_a_runtime_id_keeps_its_graphics_memory() {
    let window = data_window(Some(768), 32 * GIB).unwrap();
    let cap = told_cap_of(LendingLauncher {
        window,
        vm_id: None,
    });
    assert_eq!(cap, 768 * MIB);
}

// The renderer hands out what the guest's kernel lends, without asking the service, so it must
// know the cap to refuse a grant past it for the cap.
#[test]
fn pr7_the_renderer_is_told_the_cap_the_settings_set() {
    assert_eq!(
        told_cap(data_window(Some(768), 32 * GIB).unwrap()),
        768 * MIB
    );
    // A cap that is not whole granules is told as the window keeps it, in whole granules.
    let odd = data_window(Some(100), 32 * GIB).unwrap();
    assert_eq!(told_cap(odd), odd.cap_bytes.unwrap());
    let large = data_window(Some(4096), 32 * GIB).unwrap();
    assert_eq!(told_cap(large), 4096 * MIB);
    // No cap: none is told.
    assert_eq!(told_cap(no_cap(32 * GIB)), 0);
}
