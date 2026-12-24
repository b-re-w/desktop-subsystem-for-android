//! The boot's step that hands /data's ext4 the host's numbers, on a volume held in memory.

use std::sync::{Arc, Mutex};

use dsa_guest_channeld::data_disk::{
    data_space, limit_for, parse_data_space, set_room, DataVolume, FsSpace, HostSpace,
};
use dsa_protocol::control::GuestDiskRoom;

const GIB: u64 = 1 << 30;

/// A /data held in memory: what its ext4 has in use and free, the host's numbers written to
/// it, and a reserve file an older build left.
#[derive(Default)]
struct Volume {
    used: u64,
    free: u64,
    reserve: u64,
    /// The host's numbers, as written last; `None` until they are.
    host: Option<HostSpace>,
    /// Set to make writing the host's numbers fail.
    refuse_host_space: bool,
    /// Everything done to the disk, in order.
    done: Vec<String>,
}

#[derive(Clone, Default)]
struct Fake(Arc<Mutex<Volume>>);

impl DataVolume for Fake {
    fn space(&mut self) -> std::io::Result<FsSpace> {
        let v = self.0.lock().unwrap();
        Ok(FsSpace {
            used_bytes: v.used,
            free_bytes: v.free,
            limit_bytes: v.host.map_or(0, |h| h.limit_bytes),
        })
    }

    fn set_host_space(&mut self, space: &HostSpace) -> std::io::Result<()> {
        let mut v = self.0.lock().unwrap();
        if v.refuse_host_space {
            return Err(std::io::Error::other("Permission denied"));
        }
        v.done.push(format!("limit {}", space.limit_bytes));
        v.host = Some(*space);
        Ok(())
    }

    fn reserve_bytes(&mut self) -> std::io::Result<u64> {
        Ok(self.0.lock().unwrap().reserve)
    }

    fn remove_reserve(&mut self) -> std::io::Result<()> {
        let mut v = self.0.lock().unwrap();
        v.done.push("remove reserve".into());
        v.used -= v.reserve;
        v.free += v.reserve;
        v.reserve = 0;
        Ok(())
    }
}

/// A /data whose ext4 has `used` in use and `free` free.
fn fake(used: u64, free: u64) -> Fake {
    Fake(Arc::new(Mutex::new(Volume {
        used,
        free,
        ..Volume::default()
    })))
}

/// The host's room: a 1000 GiB volume, `room` for /data, growth below 4 GiB by 8 GiB.
fn room(room: u64) -> GuestDiskRoom {
    GuestDiskRoom {
        volume_bytes: 1000 * GIB,
        room_bytes: room,
        grow_below_bytes: 4 * GIB,
        grow_step_bytes: 8 * GIB,
    }
}

#[test]
fn nfr9_a_reserve_that_cannot_be_read_stays_and_counts_as_files() {
    struct NoReserve(Fake);
    impl DataVolume for NoReserve {
        fn space(&mut self) -> std::io::Result<FsSpace> {
            self.0.space()
        }
        fn set_host_space(&mut self, space: &HostSpace) -> std::io::Result<()> {
            self.0.set_host_space(space)
        }
        fn reserve_bytes(&mut self) -> std::io::Result<u64> {
            Err(std::io::Error::other("Permission denied"))
        }
        fn remove_reserve(&mut self) -> std::io::Result<()> {
            self.0.remove_reserve()
        }
    }
    let fake = fake(12 * GIB, 4 * GIB);
    let mut volume = NoReserve(fake.clone());
    // It stays, counted as files, so the limit never exceeds the host's room.
    assert_eq!(
        set_room(&mut volume, &room(100 * GIB), 12 * GIB, &|_| {}).unwrap(),
        112 * GIB
    );
    assert_eq!(
        fake.0.lock().unwrap().done,
        [format!("limit {}", 112 * GIB)]
    );
}

#[test]
fn nfr9_the_limit_is_the_reported_use_plus_the_room() {
    let mut volume = fake(12 * GIB, 4 * GIB);
    let limit = set_room(&mut volume, &room(300 * GIB), 12 * GIB, &|_| {}).unwrap();
    assert_eq!(limit, 312 * GIB);
    let host = volume.0.lock().unwrap().host.unwrap();
    assert_eq!(
        host,
        HostSpace {
            volume_bytes: 1000 * GIB,
            limit_bytes: 312 * GIB,
            grow_below_bytes: 4 * GIB,
            grow_step_bytes: 8 * GIB,
        }
    );
    // The room is counted from the use the host was told, not from a later look: what Android
    // wrote since is in both, so it counts twice at worst and never not at all.
    assert_eq!(limit_for(12 * GIB, 0, 300 * GIB), 312 * GIB);
    // A reserve file an older build left goes once the limit is set, so the limit leaves it
    // out, or Android would get it on top of the room.
    assert_eq!(limit_for(20 * GIB, 8 * GIB, 300 * GIB), 312 * GIB);
    // Never zero, which would turn the limit off.
    assert!(limit_for(0, 0, 0) > 0);
}

#[test]
fn nfr9_the_reserve_file_goes_only_after_the_limit_is_set() {
    // A disk from a build that held a reserve file: 20 GiB in use, 8 of them the reserve.
    let mut volume = fake(20 * GIB, 4 * GIB);
    volume.0.lock().unwrap().reserve = 8 * GIB;
    let limit = set_room(&mut volume, &room(300 * GIB), 20 * GIB, &|_| {}).unwrap();
    assert_eq!(limit, 312 * GIB);
    {
        let v = volume.0.lock().unwrap();
        assert_eq!(
            v.done,
            [format!("limit {}", 312 * GIB), "remove reserve".to_string()]
        );
        assert_eq!(v.reserve, 0);
    }
    // When the limit cannot be set, the reserve stays: it is what keeps the free space Android
    // sees to the host's.
    let mut volume = fake(20 * GIB, 4 * GIB);
    volume.0.lock().unwrap().reserve = 8 * GIB;
    volume.0.lock().unwrap().refuse_host_space = true;
    assert!(set_room(&mut volume, &room(300 * GIB), 20 * GIB, &|_| {}).is_err());
    let v = volume.0.lock().unwrap();
    assert!(v.done.is_empty());
    assert_eq!(v.reserve, 8 * GIB);
}

#[test]
fn nfr9_the_boot_hands_data_the_hosts_numbers() {
    assert_eq!(
        parse_data_space("1073741824000 322122547200 4294967296 8589934592"),
        Some(GuestDiskRoom {
            volume_bytes: 1000 * GIB,
            room_bytes: 300 * GIB,
            grow_below_bytes: 4 * GIB,
            grow_step_bytes: 8 * GIB,
        })
    );
    // An older build's disk: the reserve goes after the limit, counted from the use at boot.
    let mut volume = fake(20 * GIB, 4 * GIB);
    volume.0.lock().unwrap().reserve = 8 * GIB;
    let lines = Mutex::new(Vec::new());
    let status = data_space(
        &mut volume,
        "1073741824000 322122547200 4294967296 8589934592",
        &|line| lines.lock().unwrap().push(line.to_string()),
    );
    assert_eq!(status, 0);
    let v = volume.0.lock().unwrap();
    assert_eq!(v.host.unwrap().limit_bytes, 312 * GIB);
    assert_eq!(v.done.last().map(String::as_str), Some("remove reserve"));
    assert!(lines
        .lock()
        .unwrap()
        .iter()
        .any(|l| l.contains("may hold 319488 MiB")));
}

#[test]
fn nfr9_without_host_values_nothing_is_written() {
    // A host that does not follow its volume (Linux, macOS) gives no numbers: /data keeps the
    // size fs_mgr made and shows it as it is, and a reserve file stays where it is.
    for text in ["", "1 2 3", "1 2 3 x"] {
        let mut volume = fake(20 * GIB, 4 * GIB);
        volume.0.lock().unwrap().reserve = 8 * GIB;
        assert_eq!(data_space(&mut volume, text, &|_| {}), 0);
        let v = volume.0.lock().unwrap();
        assert!(v.host.is_none(), "{text:?}");
        assert!(v.done.is_empty(), "{text:?}");
        assert_eq!(v.reserve, 8 * GIB);
    }
}
