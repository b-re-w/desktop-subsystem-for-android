//! Disk space as Android sees it, and the user's disk file kept to what Android uses.
//!
//! Disk is treated like memory: Android is shown no fixed limit, and the host's disk file holds
//! only what the guest writes.
//!
//! - **Size.** The user's disk is grown to the size of the host volume it is on, and its
//!   `userdata` partition with it ([`plan_data_disk`]). `/data`'s ext4 is not: a new install
//!   starts it at 8 GiB, and the guest's kernel grows it online, by itself, as it fills, up to
//!   the partition, by a step that follows its size ([`grow_step_bytes`]) once fewer than
//!   [`GROW_BELOW`] are free, and before an allocation would fail. It never shrinks. So its
//!   inode tables, bitmaps and journal follow what the guest writes, not the volume.
//! - **What Android sees.** The guest's kernel shows `/data` as large as the host volume, and
//!   as free what the host volume still has for it, the room ([`room_bytes`]): the volume's
//!   free space less [`HOST_MARGIN`] and less the guest's data not on its disk yet. It refuses
//!   an allocation past the room with "no space", so Android's own low storage handling starts
//!   before the volume is full, and a full volume never shows the guest a disk error. The host
//!   sends the volume's size and the room when the VM starts, as bootconfig
//!   ([`data_space_bootconfig`]), and over the control channel after each report of the guest
//!   ([`DiskRoom`]). The room is counted from the use the guest reported, so what it wrote
//!   since is counted against it twice at worst, never not at all.
//! - **When to ask.** The guest's own writes to `/data` take the same room from `/data` and from
//!   the host volume, and what it frees comes back to both, so they need no new room. Only
//!   what else changes on the volume does, and the host learns it from events, never from a
//!   look on a timer: Android finished booting (or the control daemon connected again, or the
//!   guest thawed), the OS said the volume changed ([`VolumeChanged`]), or the guest reported
//!   without being asked because it wrote to the volume outside `/data`, or because its own
//!   writes took a step of the room the host last gave it (the OS reports a host file that
//!   stays open while it grows only once it closes, so the host's last word may be old; the
//!   host's answer reads the volume as it is then). At each, the host asks the guest how
//!   `/data` stands when the volume's free space has moved since the last answer
//!   ([`SpaceFollower`]), then sends the room for the answer when it moved ([`room_changed`]).
//!   Nothing wakes while the volume stands still, Doze included.
//! - **The disk file.** The guest discards what it frees, and on a host that lets the disk
//!   file stay sparse the discard frees the file's space at once. Blocks freed before the
//!   discards (an older disk) are discarded by the guest's trim, once for each build. A host's
//!   VHDX has blocks of 16 MiB and gives back only whole ones, so after the VM stops the rest
//!   is given back by [`super::free_space`], down to 64 KiB. A file that never was (its first
//!   time, a host without sparse disk files) is compacted before that, when it holds much more
//!   than the guest reports it uses ([`compact_decision`]). Once it was, it never is again: a
//!   compaction would fill its holes. Both run only when they can give back something
//!   ([`after_stop`]).
//!
//! The rules are here, once; a host supplies the volume's numbers and runs the disk calls.

/// The rules the session follows the host volume by, which the host core keeps.
pub use dsa_host_core::disk_room::*;

/// What the user's disk holds besides `/data`'s partition: the partition tables at both ends,
/// `misc` (1 MiB) and `metadata` (64 MiB), each aligned to 1 MiB, rounded up.
pub const DATA_DISK_OVERHEAD: u64 = 68 * MIB;

/// The largest disk `/data` is grown to. Android makes `/data`'s ext4 without the 64-bit
/// feature, which holds at most 2^32 blocks of 4 KiB (16 TiB), so a larger volume is shown as
/// this size.
pub const LARGEST_DATA_DISK: u64 = (16 << 40) - GIB;

/// The bootconfig key that carries the host volume's size, the room, [`GROW_BELOW`] and the
/// grow step to the guest, in that order, separated by spaces.
pub const DATA_SPACE_BOOTCONFIG_KEY: &str = "androidboot.dsa.data_space";

/// How much more than the guest uses the disk file may hold before it is compacted after the
/// VM stops.
pub const COMPACT_SLACK: u64 = 512 * MIB;

/// How much what the disk file holds and the guest does not use may grow before the free
/// space in it is looked for again after the VM stops: what is read to find it is tens of
/// mebibytes.
pub const RELEASE_SLACK: u64 = 64 * MIB;

/// The size the user's disk is grown to on a host volume of `volume_total` bytes: `/data`'s
/// partition as large as the volume, rounded up to whole mebibytes, and at most
/// [`LARGEST_DATA_DISK`].
pub fn target_disk_bytes(volume_total: u64) -> u64 {
    volume_total
        .saturating_add(DATA_DISK_OVERHEAD)
        .div_ceil(MIB)
        .saturating_mul(MIB)
        .min(LARGEST_DATA_DISK)
}

/// What to do with the user's disk before the VM starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DataDiskPlan {
    /// Grow the disk to this many bytes. `None` keeps its size: a disk is never made smaller,
    /// since that would cut into the user's data.
    pub grow_to: Option<u64>,
    /// Fit the partition table to the disk's size: move the backup table to the end and grow
    /// `userdata` to fill the disk. Needed after a growth, and when the last fit was for
    /// another size (a growth whose table change did not finish, or a disk from an older DSA).
    pub fit_partitions: bool,
}

/// Plans the user's disk for a boot: a disk of `disk_bytes` whose partition table was last
/// fitted to `fitted_bytes` (`None` when it never was), on a host volume of `volume_total`
/// bytes. A disk made by an older DSA (64 GiB, never fitted) grows to the volume and keeps
/// every partition and the user's data where they are.
pub fn plan_data_disk(
    disk_bytes: u64,
    fitted_bytes: Option<u64>,
    volume_total: u64,
) -> DataDiskPlan {
    let target = target_disk_bytes(volume_total);
    let grow_to = (target > disk_bytes).then_some(target);
    let size = grow_to.unwrap_or(disk_bytes);
    DataDiskPlan {
        grow_to,
        fit_partitions: fitted_bytes != Some(size),
    }
}

/// The bootconfig line that hands the guest `/data`'s values for a boot whose disk file is on
/// `volume`: its size, the room, [`GROW_BELOW`] and the grow step. The guest reads them before
/// it starts its apps and counts the room from what `/data` has in use then, all on the disk;
/// the step is [`GROW_STEP_MIN`] until the guest's first report gives the file system's size.
/// A new install's `/data` is made at [`GROW_STEP_MIN`] only when the line is there: without
/// it, Android formats the whole partition and shows its real size, as a host that does not
/// follow its volume has it.
pub fn data_space_bootconfig(volume: &HostVolume) -> String {
    data_space_line(&DiskRoom {
        volume_bytes: volume.total_bytes,
        room_bytes: volume.free_bytes.saturating_sub(HOST_MARGIN),
        grow_below_bytes: GROW_BELOW,
        grow_step_bytes: GROW_STEP_MIN,
    })
}

/// The bootconfig line that carries `room` ([`DATA_SPACE_BOOTCONFIG_KEY`]).
pub fn data_space_line(room: &DiskRoom) -> String {
    format!(
        "{DATA_SPACE_BOOTCONFIG_KEY} = \"{} {} {} {}\"\n",
        room.volume_bytes, room.room_bytes, room.grow_below_bytes, room.grow_step_bytes,
    )
}

/// Whether to compact the user's disk file after the VM stopped, and why, for the log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompactDecision {
    pub compact: bool,
    pub why: String,
}

/// Whether the user's disk file, which holds `held_bytes` of the host volume, is worth
/// compacting after the VM stopped, when the guest last reported `guest` (`None` when it did
/// not report in that boot). `held_bytes` is what the file takes on the volume (a sparse
/// file's allocated size), not its length: the space given back is what counts, and a sparse
/// file's length holds ranges that take nothing. A file that holds more than
/// [`COMPACT_SLACK`] above what the guest uses is compacted; without a report it is.
/// [`after_stop`] keeps one from being made again for nothing.
pub fn compact_decision(held_bytes: u64, guest: Option<&GuestSpace>) -> CompactDecision {
    let mib = |bytes: u64| bytes >> 20;
    match guest {
        None => CompactDecision {
            compact: true,
            why: format!(
                "it holds {} MiB and Android did not say this boot how much it uses",
                mib(held_bytes)
            ),
        },
        Some(guest) => {
            let limit = guest.used_bytes.saturating_add(COMPACT_SLACK);
            CompactDecision {
                compact: held_bytes > limit,
                // used_bytes is Android's files and the metadata its file systems wrote (the
                // journal, bitmaps, the inode table blocks that hold inodes); the blocks ext4
                // counts as in use but never wrote are not in it.
                why: format!(
                    "it holds {} MiB and Android's file systems have {} MiB written, its files \
                     and the metadata ext4 wrote for them; it is compacted when it holds more \
                     than {} MiB above that",
                    mib(held_bytes),
                    mib(guest.used_bytes),
                    mib(COMPACT_SLACK)
                ),
            }
        }
    }
}

/// What giving the disk file's space back after earlier stops came to, remembered in a file
/// beside the disk ([`super::returned_file`]) so that a stop does again only what can give
/// something more. Another disk file in its place (a reset, a copy brought back) is told by the
/// file's identity, and nothing is remembered of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Returned {
    /// What the file held of the volume after its space was last given back, or less when a
    /// later stop left less. `None` when it never was.
    pub left_bytes: Option<u64>,
    /// How much more than Android used that was ([`surplus`]), or less when a later stop left
    /// less: what cannot be given back. `None` when Android did not report since.
    pub surplus_bytes: Option<u64>,
    /// How far [`super::free_space`] gave it back.
    pub released: Released,
}

/// How far a disk file's free space was ever given back ([`super::free_space`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Released {
    /// Not at all. Only a file this is said of may be compacted.
    #[default]
    Never,
    /// It has been begun, so there may be holes in the file.
    Begun,
    /// To the end.
    Whole,
}

/// How much more of the volume the disk file holds than the guest uses.
fn surplus(held_bytes: u64, guest: &GuestSpace) -> u64 {
    held_bytes.saturating_sub(guest.used_bytes)
}

impl Returned {
    /// What is remembered in `text` for the disk file whose identity is `file`: nothing when
    /// the text is for another file, or not this format.
    pub fn parse(text: &str, file: &str) -> Returned {
        let mut words = text.split_whitespace();
        if words.next() != Some("1") || words.next() != Some(file) {
            return Returned::default();
        }
        let mut size = || words.next()?.parse().ok();
        Returned {
            left_bytes: size(),
            surplus_bytes: size(),
            released: match words.next() {
                Some("released") => Released::Whole,
                Some("begun") => Released::Begun,
                _ => Released::Never,
            },
        }
    }

    /// The text [`Returned::parse`] reads. `file` is one word.
    pub fn text(&self, file: &str) -> String {
        let size = |bytes: Option<u64>| bytes.map_or("-".to_string(), |b| b.to_string());
        format!(
            "1 {file} {} {} {}\n",
            size(self.left_bytes),
            size(self.surplus_bytes),
            match self.released {
                Released::Never => "-",
                Released::Begun => "begun",
                Released::Whole => "released",
            }
        )
    }

    /// What to remember before the first hole is made in the file, so that whatever happens
    /// after it is known as one that has some.
    pub fn begun(self) -> Returned {
        Returned {
            released: match self.released {
                Released::Never => Released::Begun,
                known => known,
            },
            ..self
        }
    }

    /// What to remember after a stop that left the file holding `held` bytes when the guest
    /// last reported `guest`: `released` when its free space was given back to the end, and
    /// `compacted` when a compaction ran.
    pub fn after(
        self,
        held: u64,
        guest: Option<&GuestSpace>,
        released: bool,
        compacted: bool,
    ) -> Returned {
        let over = guest.map(|guest| surplus(held, guest));
        let so_far = if released {
            Released::Whole
        } else {
            self.released
        };
        if released || compacted {
            return Returned {
                left_bytes: Some(held),
                surplus_bytes: over,
                released: so_far,
            };
        }
        let least = |known: Option<u64>, now: Option<u64>| known.into_iter().chain(now).min();
        match self.left_bytes {
            Some(_) => Returned {
                left_bytes: least(self.left_bytes, Some(held)),
                surplus_bytes: least(self.surplus_bytes, over),
                released: so_far,
            },
            None => Returned {
                released: so_far,
                ..Returned::default()
            },
        }
    }
}

/// What to do with the user's disk file after the VM stopped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AfterStop {
    /// Whether to look for free space in the file and give it back ([`super::free_space`]).
    pub release: bool,
    /// Whether to compact the file before that.
    pub compact: CompactDecision,
}

/// What to do with the user's disk file, which holds `held_bytes`, when the guest last reported
/// `guest`, and earlier stops came to `returned`.
///
/// Its space is given back when there is more to give back than the last time left: told by
/// how much more the file holds than Android uses, so whether the file grew or Android deleted
/// something the file still holds, and in a boot without a report by what the file holds. A
/// growth of [`RELEASE_SLACK`] is worth looking for the free space; that blocks no start. A
/// compaction does, and is only for a file whose free space was never given back, whether it
/// is found this time or not: it is due by [`compact_decision`], and not again until a growth
/// of [`COMPACT_SLACK`].
pub fn after_stop(held_bytes: u64, guest: Option<&GuestSpace>, returned: &Returned) -> AfterStop {
    let mib = |bytes: u64| bytes >> 20;
    // What it holds above what cannot be given back, and how that is said.
    let grown = match (guest, returned.surplus_bytes) {
        (Some(guest), Some(left)) => {
            let over = surplus(held_bytes, guest);
            Some((
                over.saturating_sub(left),
                format!(
                    "{} MiB more than Android uses, of which {} MiB could not be given back",
                    mib(over),
                    mib(left)
                ),
            ))
        }
        (None, _) => returned.left_bytes.map(|left| {
            (
                held_bytes.saturating_sub(left),
                format!(
                    "{} MiB were left the last time, and Android did not say this boot how \
                     much it uses",
                    mib(left)
                ),
            )
        }),
        (Some(_), None) => None,
    };
    let release = returned.released != Released::Whole
        || grown
            .as_ref()
            .is_none_or(|(bytes, _)| *bytes > RELEASE_SLACK);
    let compact = match grown {
        _ if returned.released != Released::Never => CompactDecision {
            compact: false,
            why: format!(
                "it holds {} MiB, and its free space was given back before, which a \
                 compaction would undo",
                mib(held_bytes)
            ),
        },
        Some((bytes, how)) if bytes <= COMPACT_SLACK => CompactDecision {
            compact: false,
            why: format!(
                "it holds {} MiB, {how}; it is compacted when that grows by more than {} MiB",
                mib(held_bytes),
                mib(COMPACT_SLACK)
            ),
        },
        _ => compact_decision(held_bytes, guest),
    };
    AfterStop { release, compact }
}
