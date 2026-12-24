//! The host volume that holds Android's data: when a change to it is one Android has to hear of.
//!
//! `/data` has the size of that volume and what is free on it: the guest's kernel asks the host
//! each time a program asks for them. Android itself looks at them only once a minute, to free its
//! caches, to say that storage is low, and to say that it no longer is. So a host whose system says
//! that the volume changed passes that on ([`crate::session::GuestLauncher::watch_disk_volume`]),
//! and the session has Android look at once. Only a change that can matter to Android is passed on
//! ([`volume_moved`]), so what the host's programs write all day wakes nothing in the guest while
//! there is room.

use std::sync::Arc;

/// One mebibyte.
pub const MIB: u64 = 1 << 20;

/// Below so much free, Android may have something to do. It frees its caches below one and a half
/// times the free space it calls low, which is 500 MiB at most, and the guest's ext4 keeps 128 MiB
/// for the system. Of what the volume has free the guest's kernel leaves the last 512 MiB to the
/// host, and does not count them for Android.
pub const NEAR_LOW: u64 = 1536 * MIB;

/// How far the free space moves, near its end, before Android looks again.
pub const STEP: u64 = 16 * MIB;

/// What a host calls when its system says the volume that holds Android's data changed, and it
/// did so by enough to matter ([`volume_moved`]).
pub type VolumeChanged = Arc<dyn Fn() + Send + Sync>;

/// A host volume, as its system says it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HostVolume {
    /// Its size in bytes.
    pub total_bytes: u64,
    /// The bytes free on it, for this program.
    pub free_bytes: u64,
}

/// Whether Android has to look at its storage now that the volume, which was as in `last` when it
/// last did, is as in `now`: its size changed, or its free space moved while there is little of
/// it, or was.
pub fn volume_moved(last: HostVolume, now: HostVolume) -> bool {
    last.total_bytes != now.total_bytes
        || (last.free_bytes.min(now.free_bytes) < NEAR_LOW
            && last.free_bytes.abs_diff(now.free_bytes) >= STEP)
}

#[cfg(test)]
mod tests {
    use super::*;

    const GIB: u64 = 1 << 30;

    fn volume(total_bytes: u64, free_bytes: u64) -> HostVolume {
        HostVolume {
            total_bytes,
            free_bytes,
        }
    }

    #[test]
    fn nfr9_only_a_change_android_can_act_on_is_passed_on() {
        let roomy = volume(900 * GIB, 300 * GIB);
        assert!(!volume_moved(roomy, volume(900 * GIB, 200 * GIB)));
        // It fills up, and what is left goes on shrinking, a little and then more.
        let low = volume(900 * GIB, GIB / 2);
        assert!(volume_moved(roomy, low));
        assert!(!volume_moved(low, volume(900 * GIB, GIB / 2 - MIB)));
        assert!(volume_moved(low, volume(900 * GIB, GIB / 2 - STEP)));
        // What the volume has free is not yet low for the host's programs, and is for Android.
        let near = volume(900 * GIB, 5 * GIB / 4);
        assert!(volume_moved(near, volume(900 * GIB, 5 * GIB / 4 - STEP)));
        // It has room again.
        assert!(volume_moved(low, roomy));
        // It grew.
        assert!(volume_moved(roomy, volume(1000 * GIB, 400 * GIB)));
    }
}
