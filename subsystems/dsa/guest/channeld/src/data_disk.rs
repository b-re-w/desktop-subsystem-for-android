//! `/data` shown as large as the host volume that holds the guest's disk, for a kernel that is
//! handed the host's numbers: its free space what that volume has free for it, and its ext4 only
//! as large as what the guest writes. A kernel that asks the host itself needs none of this.
//!
//! DSA's kernel does the work in `/data`'s ext4, through files in `/sys/fs/ext4/<device>/`
//! ([`SYSFS_EXT4`]): `host_volume_bytes` is the size statfs shows, `use_limit_bytes` the most
//! the file system may have in use (its own metadata included), past which an allocation fails
//! with "no space" and which statfs shows as free less what is in use, and `grow_below_bytes`
//! and `grow_step_bytes` make the kernel grow the file system online, by itself, as it fills,
//! before an allocation would fail. `used_bytes` and `fs_free_bytes` say how the file system
//! itself stands.
//!
//! At boot, before Android starts, init runs [`DATA_SPACE_MODE`] with the numbers the host put in
//! the boot's bootconfig ([`parse_data_space`], [`data_space`]): the limit is what `/data` has in
//! use then plus the host's room. A disk from a build that held a reserve file to take free space
//! loses the file then, only once the limit stands in for it ([`set_room`]).
//!
//! The calls are behind [`DataVolume`], so the rules here run and are tested off Android.

use std::io;

use dsa_protocol::control::GuestDiskRoom;

/// The daemon's folder on `/data` for this, which `dsa-channeld.rc` makes, as the system user.
pub const DIR: &str = "/data/vendor/dsa/disk";
/// The reserve file builds before this one kept in [`DIR`], allocated and never written, to
/// take free space from `/data`. The use limit does that now, and the file goes once it is set.
pub const RESERVE: &str = "/data/vendor/dsa/disk/reserve";
/// Where ext4 keeps a folder for each mounted file system, named after its block device.
pub const SYSFS_EXT4: &str = "/sys/fs/ext4";
/// The files in `/sys/fs/ext4/<device>/` DSA's kernel adds for the host's space: what statfs
/// shows as the size, the most the file system may have in use, when it grows and by how much,
/// and how it stands itself.
pub const HOST_VOLUME: &str = "host_volume_bytes";
pub const USE_LIMIT: &str = "use_limit_bytes";
pub const GROW_BELOW: &str = "grow_below_bytes";
pub const GROW_STEP: &str = "grow_step_bytes";
pub const USED: &str = "used_bytes";
pub const FS_FREE: &str = "fs_free_bytes";
/// The command line mode init runs at `post-fs-data`, with the host's numbers from the boot's
/// bootconfig as its argument ([`data_space`]).
pub const DATA_SPACE_MODE: &str = "--data-space";
/// The least use limit written: the kernel keeps it in whole blocks, and zero turns it off.
pub const LEAST_LIMIT: u64 = 4096;

/// How `/data`'s ext4 stands, as the kernel's files for it say (not statfs, which shows the
/// host volume's numbers once a limit is set).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct FsSpace {
    /// What the file system has in use, its own metadata included, and what writes have
    /// claimed but not placed yet.
    pub used_bytes: u64,
    /// Its free space no write has claimed yet.
    pub free_bytes: u64,
    /// The use limit in force, zero for none.
    pub limit_bytes: u64,
}

/// What is written to `/data`'s ext4 for the host.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HostSpace {
    pub volume_bytes: u64,
    pub limit_bytes: u64,
    pub grow_below_bytes: u64,
    pub grow_step_bytes: u64,
}

/// The file system calls on `/data` the boot's step makes.
pub trait DataVolume: Send + 'static {
    /// How `/data`'s ext4 stands now.
    fn space(&mut self) -> io::Result<FsSpace>;
    /// Hands the host's numbers to `/data`'s ext4: the growth's first, then the volume's size,
    /// then the limit, which is what makes the kernel show the volume.
    fn set_host_space(&mut self, space: &HostSpace) -> io::Result<()>;
    /// What a reserve file from an older build holds (zero when there is none).
    fn reserve_bytes(&mut self) -> io::Result<u64>;
    /// Removes that reserve file.
    fn remove_reserve(&mut self) -> io::Result<()>;
}

/// The host's numbers in the bootconfig value `text`: the host volume's size, the room, when
/// the file system grows and by how much, in bytes, separated by spaces. `None` when `text`
/// is empty (a host that does not follow its volume) or not four numbers.
pub fn parse_data_space(text: &str) -> Option<GuestDiskRoom> {
    let numbers: Vec<u64> = text
        .split_whitespace()
        .map(|n| n.parse().ok())
        .collect::<Option<_>>()?;
    let [volume_bytes, room_bytes, grow_below_bytes, grow_step_bytes] = numbers[..] else {
        return None;
    };
    Some(GuestDiskRoom {
        volume_bytes,
        room_bytes,
        grow_below_bytes,
        grow_step_bytes,
    })
}

/// The use limit for the host's `room` beyond `reported_use`, what `/data` had in use when the
/// host counted the room, of which a reserve file holds `reserve`: the file goes once the limit
/// is set, so the limit leaves it out, or the guest would get the reserve on top of the room.
pub fn limit_for(reported_use: u64, reserve: u64, room: u64) -> u64 {
    reported_use
        .saturating_sub(reserve)
        .saturating_add(room)
        .max(LEAST_LIMIT)
}

/// Hands the host's `room`, counted from `reported_use`, to `/data`'s ext4, and returns the
/// limit set. A reserve file from an older build is removed only after the limit is set: until
/// then it is what keeps the free space Android sees to the host's. One that cannot be read is
/// counted as files and left, so the limit is never higher than the host's room.
pub fn set_room(
    volume: &mut dyn DataVolume,
    room: &GuestDiskRoom,
    reported_use: u64,
    log: &dyn Fn(&str),
) -> io::Result<u64> {
    let reserve = match volume.reserve_bytes() {
        Ok(reserve) => reserve,
        Err(e) => {
            log(&format!(
                "disk: the reserve file on /data could not be read, so it stays and counts as \
                 files: {e}"
            ));
            0
        }
    };
    let limit = limit_for(reported_use, reserve, room.room_bytes);
    volume.set_host_space(&HostSpace {
        volume_bytes: room.volume_bytes,
        limit_bytes: limit,
        grow_below_bytes: room.grow_below_bytes,
        grow_step_bytes: room.grow_step_bytes,
    })?;
    if reserve > 0 {
        match volume.remove_reserve() {
            Ok(()) => log(&format!(
                "disk: removed the reserve file's {} MiB, which the use limit stands in for",
                reserve >> 20
            )),
            Err(e) => log(&format!(
                "disk: the reserve file could not be removed, so /data has {} MiB less room than \
                 the host gives: {e}",
                reserve >> 20
            )),
        }
    }
    Ok(limit)
}

/// The boot's step ([`DATA_SPACE_MODE`]): hands the host's numbers in `text`, the bootconfig's
/// value, to `/data`'s ext4, counted from what it has in use now. Without numbers it writes
/// nothing: the file system keeps the size fs_mgr made and shows it as it is. Returns the exit
/// status, 0 whatever happened, since Android boots either way.
pub fn data_space(volume: &mut dyn DataVolume, text: &str, say: &dyn Fn(&str)) -> i32 {
    let Some(room) = parse_data_space(text) else {
        if !text.trim().is_empty() {
            say(&format!(
                "disk: the host's numbers for /data ({text:?}) are not four byte counts, so \
                 /data shows its own size"
            ));
        }
        return 0;
    };
    let in_use = match volume.space() {
        Ok(space) => space.used_bytes,
        Err(e) => {
            say(&format!(
                "disk: /data's ext4 could not be read, so it shows its own size: {e}"
            ));
            return 0;
        }
    };
    match set_room(volume, &room, in_use, say) {
        Ok(limit) => say(&format!(
            "disk: /data shows the host volume's {} MiB and may hold {} MiB",
            room.volume_bytes >> 20,
            limit >> 20
        )),
        Err(e) => say(&format!(
            "disk: the host's numbers could not be handed to /data, so it shows its own size: \
             {e}"
        )),
    }
    0
}

/// `/data` itself, through its ext4 files in `/sys/fs/ext4/<device>/`.
#[cfg(any(target_os = "linux", target_os = "android"))]
pub mod system {
    use std::fs::{File, OpenOptions};
    use std::io;
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    use std::path::{Path, PathBuf};

    use super::{DataVolume, FsSpace, HostSpace};
    use crate::app_cgroups::system::{with_capability, CAP_DAC_OVERRIDE};

    /// Opens a file of ext4's sysfs folder. ext4 makes them root's, mode 0600 for those the
    /// daemon writes, and the daemon runs as the system user: `CAP_DAC_OVERRIDE` is in effect
    /// for the open alone (init gives it, `dsa-channeld.rc`).
    pub fn open_sysfs(path: &Path, write: bool) -> io::Result<File> {
        with_capability(CAP_DAC_OVERRIDE, || {
            OpenOptions::new()
                .read(!write)
                .write(write)
                .custom_flags(libc::O_CLOEXEC)
                .open(path)
        })?
    }

    fn read_number(path: &Path) -> io::Result<u64> {
        use std::io::Read;
        let mut text = String::new();
        open_sysfs(path, false)?.read_to_string(&mut text)?;
        text.trim().parse().map_err(|_| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("{} holds {:?}, not a number", path.display(), text.trim()),
            )
        })
    }

    fn write_number(path: &Path, value: u64) -> io::Result<()> {
        use std::io::Write;
        open_sysfs(path, true)?
            .write_all(value.to_string().as_bytes())
            .map_err(|e| io::Error::new(e.kind(), format!("{}: {e}", path.display())))
    }

    /// `/data`, with its ext4 folder found from `dir` (a folder on it), and the reserve file of an
    /// older build at `reserve`.
    pub struct SystemVolume {
        pub dir: PathBuf,
        pub reserve: PathBuf,
        /// `/data`'s folder in `/sys/fs/ext4`, found at the first call ([`ext4_sysfs_dir`]).
        pub sysfs: Option<PathBuf>,
    }

    impl SystemVolume {
        /// The running system's `/data`.
        pub fn of_system() -> SystemVolume {
            SystemVolume {
                dir: PathBuf::from(super::DIR),
                reserve: PathBuf::from(super::RESERVE),
                sysfs: None,
            }
        }

        fn sysfs(&mut self, name: &str) -> io::Result<PathBuf> {
            let dir = match &self.sysfs {
                Some(dir) => dir.clone(),
                None => {
                    let dir = ext4_sysfs_dir(&self.dir)?;
                    self.sysfs = Some(dir.clone());
                    dir
                }
            };
            let path = dir.join(name);
            if !path.exists() {
                return Err(io::Error::new(
                    io::ErrorKind::NotFound,
                    format!(
                        "{} is missing: the kernel does not follow the host's space",
                        path.display()
                    ),
                ));
            }
            Ok(path)
        }
    }

    impl DataVolume for SystemVolume {
        fn space(&mut self) -> io::Result<FsSpace> {
            Ok(FsSpace {
                used_bytes: read_number(&self.sysfs(super::USED)?)?,
                free_bytes: read_number(&self.sysfs(super::FS_FREE)?)?,
                limit_bytes: read_number(&self.sysfs(super::USE_LIMIT)?)?,
            })
        }

        fn set_host_space(&mut self, space: &HostSpace) -> io::Result<()> {
            // The growth first, so the file system is ready to grow before the limit lets
            // Android see the volume's size; the limit last, since it turns the host's view on.
            write_number(&self.sysfs(super::GROW_STEP)?, space.grow_step_bytes)?;
            write_number(&self.sysfs(super::GROW_BELOW)?, space.grow_below_bytes)?;
            write_number(&self.sysfs(super::HOST_VOLUME)?, space.volume_bytes)?;
            write_number(&self.sysfs(super::USE_LIMIT)?, space.limit_bytes)
        }

        fn reserve_bytes(&mut self) -> io::Result<u64> {
            match std::fs::metadata(&self.reserve) {
                Ok(meta) => Ok(meta.blocks() * 512),
                Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(0),
                Err(e) => Err(e),
            }
        }

        fn remove_reserve(&mut self) -> io::Result<()> {
            // Its blocks are freed and discarded (/data is mounted with discard).
            match std::fs::remove_file(&self.reserve) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
                _ => Ok(()),
            }
        }
    }

    /// The ext4 folder in `/sys/fs/ext4` of the file system that holds `on`: ext4 names it after
    /// the block device, which `/sys/dev/block/<major>:<minor>` links to.
    pub fn ext4_sysfs_dir(on: &Path) -> io::Result<PathBuf> {
        let dev = std::fs::metadata(on)?.dev();
        let major = ((dev >> 8) & 0xfff) | ((dev >> 32) & !0xfff);
        let minor = (dev & 0xff) | ((dev >> 12) & !0xff);
        let link = std::fs::read_link(format!("/sys/dev/block/{major}:{minor}"))?;
        let name = link
            .file_name()
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no device name"))?;
        Ok(Path::new(super::SYSFS_EXT4).join(name))
    }
}
