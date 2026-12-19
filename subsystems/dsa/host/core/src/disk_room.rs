//! The room `/data` has on the host volume: what the host tells the guest `/data` may still
//! take, and when it asks the guest how `/data` stands.
//!
//! Android is shown no fixed limit for `/data`: the guest's kernel shows it as large as the
//! host volume, and as free what the volume still has for it ([`room_bytes`]). The host learns
//! that the volume moved from events, never from a look on a timer, and asks the guest then
//! ([`SpaceFollower`]); it sends the room again only when it moved ([`room_changed`]). The
//! session follows these rules; how a host keeps the disk file that holds `/data` small is the
//! structure's own.

use std::sync::Arc;

/// One mebibyte.
pub const MIB: u64 = 1 << 20;
/// One gibibyte.
pub const GIB: u64 = 1 << 30;

/// How much of the host volume's free space the guest may never take, so the guest's writes
/// stop (with Android's "storage full", not a disk error) before the volume is full, and the
/// host keeps room for what it writes before the guest has its new room.
pub const HOST_MARGIN: u64 = 512 * MIB;

/// How far the guest's limit (its reported use plus the room) may rise before it is sent
/// again, so the room changes only when the host volume moves by at least this much. A limit
/// that falls is always sent.
pub const ROOM_STEP: u64 = 64 * MIB;

/// `/data`'s ext4 grows once fewer than this many bytes are free in it.
pub const GROW_BELOW: u64 = 4 * GIB;

/// The least `/data`'s ext4 grows by at a time, and its size when a new install makes it.
pub const GROW_STEP_MIN: u64 = 8 * GIB;

/// The most `/data`'s ext4 grows by at a time.
pub const GROW_STEP_MAX: u64 = 64 * GIB;

/// How far the host volume's free space may move before the host asks the guest again.
pub const FOLLOW_STEP: u64 = 256 * MIB;

/// What a host calls when its OS says the volume that holds the guest's disk changed (a file
/// on it was made, removed or grew) and its free space has moved since the host last called it
/// ([`volume_moved`]). The session reads the volume's free space again when it handles it.
pub type VolumeChanged = Arc<dyn Fn() + Send + Sync>;

/// Whether a host volume's free space moved from `last` to `now` bytes by enough to matter to
/// the guest's room. A host's volume watch passes on only such changes, so the files the host
/// writes all day wake the session only once they add up.
pub fn volume_moved(last: u64, now: u64) -> bool {
    last.abs_diff(now) >= FOLLOW_STEP
}

/// The host volume that holds the user's disk file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HostVolume {
    /// The volume's size in bytes.
    pub total_bytes: u64,
    /// The bytes free on it now.
    pub free_bytes: u64,
}

/// What the host knows of the running guest's disk: the volume its file is on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DiskFacts {
    pub volume: HostVolume,
}

/// How `/data` stands, as the guest's control daemon reports it: the file system's own sizes,
/// not the host volume's its statfs shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct GuestSpace {
    /// The file system's size: what it has in use, its own metadata included, and free.
    pub total_bytes: u64,
    /// Its free space no write has claimed.
    pub free_bytes: u64,
    /// Data written in the guest that is not on its disk yet.
    pub unwritten_bytes: u64,
    /// The ext4 blocks in use on `/data` and `/metadata` that the disk file holds, as the
    /// guest counts them: what the disk file must hold at least.
    pub used_bytes: u64,
}

impl GuestSpace {
    /// What `/data`'s file system has in use, its own metadata included: what the room is
    /// counted from.
    pub fn in_use_bytes(&self) -> u64 {
        self.total_bytes.saturating_sub(self.free_bytes)
    }
}

/// What the host sends the guest for `/data` (the control channel's `GuestDiskRoom`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DiskRoom {
    /// The host volume's size, which Android sees as `/data`'s.
    pub volume_bytes: u64,
    /// What `/data` may take beyond the use the guest reported ([`room_bytes`]).
    pub room_bytes: u64,
    /// `/data` grows once fewer than this many bytes are free in it.
    pub grow_below_bytes: u64,
    /// By how much it grows each time.
    pub grow_step_bytes: u64,
}

/// What `/data` may still take beyond the use the guest reported in `guest`, while the host
/// volume has `host_free` bytes free: that free space less [`HOST_MARGIN`] and less the data
/// the guest has written that is not on its disk yet, which lands on the volume soon. The
/// guest's limit is its reported use plus this ([`limit_bytes`]); what it wrote after the
/// report is in its use then, and in the volume's free space too if it landed before the host
/// read it, so it counts twice at worst and never not at all.
pub fn room_bytes(guest: &GuestSpace, host_free: u64) -> u64 {
    host_free
        .saturating_sub(HOST_MARGIN)
        .saturating_sub(guest.unwritten_bytes)
}

/// The most `/data`'s file system may have in use, as the guest sets it for `room`: the use
/// it reported in `guest` plus the room.
pub fn limit_bytes(guest: &GuestSpace, room: u64) -> u64 {
    guest.in_use_bytes().saturating_add(room)
}

/// By how much `/data`'s ext4 of `fs_bytes` grows at a time: a quarter of its size, so the
/// growths of a large file system stay few, between [`GROW_STEP_MIN`] and [`GROW_STEP_MAX`],
/// so one growth never waits long, in whole mebibytes.
pub fn grow_step_bytes(fs_bytes: u64) -> u64 {
    (fs_bytes / 4 / MIB * MIB).clamp(GROW_STEP_MIN, GROW_STEP_MAX)
}

/// What the host sends a guest that reported `guest` while its disk file is on `volume`.
pub fn disk_room(guest: &GuestSpace, volume: &HostVolume) -> DiskRoom {
    DiskRoom {
        volume_bytes: volume.total_bytes,
        room_bytes: room_bytes(guest, volume.free_bytes),
        grow_below_bytes: GROW_BELOW,
        grow_step_bytes: grow_step_bytes(guest.total_bytes),
    }
}

/// Whether the guest must be sent `wanted` for its report `guest`, when the host last sent it
/// `last` (for the limit `last_limit`), `None` when nothing since it connected: always when
/// its limit falls, since it may then write what the host does not have, when the volume's
/// size or the grow step changed, and when its limit rises by at least [`ROOM_STEP`], so the
/// space comes back without a message for every small move.
pub fn room_changed(last: Option<(u64, DiskRoom)>, guest: &GuestSpace, wanted: &DiskRoom) -> bool {
    let Some((last_limit, last)) = last else {
        return true;
    };
    let limit = limit_bytes(guest, wanted.room_bytes);
    limit < last_limit
        || limit - last_limit >= ROOM_STEP
        || last.volume_bytes != wanted.volume_bytes
        || last.grow_below_bytes != wanted.grow_below_bytes
        || last.grow_step_bytes != wanted.grow_step_bytes
}

/// When the host asks the guest how `/data` stands, at each event that may have moved the
/// host volume's free space: the first time, and then when the free space moved by at least
/// [`FOLLOW_STEP`] since the guest last answered. While a question is unanswered no other is
/// sent; a guest that connects anew is asked at once ([`SpaceFollower::reset`]). There is no
/// time in it: it is asked only at events, and asks nothing on its own.
#[derive(Debug, Clone, Default)]
pub struct SpaceFollower {
    /// The host volume's free space when the guest last answered.
    answered: Option<u64>,
    /// A question was sent and not answered yet.
    asking: bool,
}

impl SpaceFollower {
    pub fn new() -> SpaceFollower {
        SpaceFollower::default()
    }

    /// Forgets every answer, for a guest that connected anew: it is asked at the next event.
    pub fn reset(&mut self) {
        *self = SpaceFollower::default();
    }

    /// An event came while the host volume has `host_free` bytes free: whether to ask the
    /// guest now. When it says so, the question counts as asked.
    pub fn should_ask(&mut self, host_free: u64) -> bool {
        if self.asking {
            return false;
        }
        let due = self
            .answered
            .is_none_or(|free| volume_moved(free, host_free));
        self.asking = due;
        due
    }

    /// The guest answered, or reported without being asked, while the host volume had
    /// `host_free` bytes free.
    pub fn answered(&mut self, host_free: u64) {
        self.answered = Some(host_free);
        self.asking = false;
    }
}
