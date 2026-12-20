//! `/data`'s file system as large as its partition, when nothing grows it as it fills.
//!
//! A host that follows its volume gives its numbers for `/data` in the bootconfig
//! (`androidboot.dsa.data_space`, [`crate::data_disk`]): its kernel grows `/data`'s ext4 online
//! as it fills, so the file system stays as small as what Android wrote. Without those numbers
//! nothing grows it, so the file system has to be as large as its partition from the start.
//! fs_mgr's format makes a new `/data` that large, but a file system that came from elsewhere
//! can be smaller: Android's data carried from a VM's disk keeps the size the VM's ext4 had,
//! though the partition it is carried into is larger. Android's fs_mgr has no step that grows
//! a file system to its partition, so this does it.
//!
//! After `/data` is mounted, init starts [`MODE`] ([`run`]): when the host gave no numbers and
//! the file system has fewer blocks than its partition holds, it asks ext4 to grow online
//! (`EXT4_IOC_RESIZE_FS`) to the partition's end. The kernel's own resize does the work in its
//! journal, a group at a time, and writes the new block count last, so a stop at any moment
//! leaves a file system that mounts with every file in it: either the old size, or a larger
//! one. Nothing is copied, and the new groups' inode tables are zeroed with the disk's "write
//! zeroes", which a disk that is a sparse file keeps as holes.
//!
//! Where the kernel is a program of the host, `/data` is the kernel's `hosted_data` over the
//! ext4, which is mounted under `/mnt/vendor` ([`system::HOSTED_DATA_FOLDER`]): `/data` there
//! reports the host's volume, not the ext4's blocks, and is not the ext4's device. So the
//! helper reads and grows the ext4 through its own vendor folder there when it is mounted, and
//! through `/data/vendor` otherwise.
//!
//! While an update is on trial, fs_mgr mounts `/data` through a checkpoint device (dm-bow)
//! that keeps a copy of every block written over, to roll back to. A growth then would write
//! its zeros as data and make the checkpoint keep the old blocks too, so `/data` is not grown
//! while it is mounted from any device but its partition: the next start, with the checkpoint
//! committed, mounts it from the partition again and grows it then.

use std::io;

/// The command line mode init runs after `/data` is mounted, with the host's numbers for
/// `/data` from the boot's bootconfig (empty when the host gave none) as its argument.
pub const MODE: &str = "--data-fill";

/// What [`plan`] decided.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fill {
    /// The host gave its numbers for `/data`: the kernel grows it as it fills.
    HostGrowsIt,
    /// `/data` is mounted from a device other than its partition (a checkpoint): not now.
    NotOnItsPartition,
    /// The file system holds the whole partition already.
    Full,
    /// Grow the file system to `blocks` blocks, from `from`.
    Grow { from: u64, blocks: u64 },
}

/// How `/data` stands, as [`run`] reads it.
pub trait DataVolume {
    /// The device `/data` is mounted from.
    fn mounted_from(&mut self) -> io::Result<u64>;
    /// `/data`'s partition: its device number and its size in bytes.
    fn partition(&mut self) -> io::Result<(u64, u64)>;
    /// The file system's block size and its blocks.
    fn blocks(&mut self) -> io::Result<(u64, u64)>;
    /// Grows the mounted file system to `blocks` blocks.
    fn grow(&mut self, blocks: u64) -> io::Result<()>;
}

/// What to do with `/data`, from the host's numbers `numbers` (the bootconfig's value, empty
/// when there are none), the device it is mounted from, its partition's device and size, and
/// the file system's block size and blocks.
pub fn plan(
    numbers: &str,
    mounted_from: u64,
    partition: (u64, u64),
    blocks: (u64, u64),
) -> Result<Fill, String> {
    if crate::data_disk::parse_data_space(numbers).is_some() {
        return Ok(Fill::HostGrowsIt);
    }
    let (device, partition_bytes) = partition;
    if mounted_from != device {
        return Ok(Fill::NotOnItsPartition);
    }
    let (block_bytes, from) = blocks;
    if !block_bytes.is_power_of_two() || !(1024..=65536).contains(&block_bytes) {
        return Err(format!(
            "its file system says its blocks are {block_bytes} bytes, which ext4's are not"
        ));
    }
    let whole = partition_bytes / block_bytes;
    if whole <= from {
        return Ok(Fill::Full);
    }
    Ok(Fill::Grow {
        from,
        blocks: whole,
    })
}

/// Grows `/data`'s file system to its partition when [`plan`] says so, and logs what it did
/// with `say`. Always 0: a file system left as it is still mounts, so the boot goes on.
pub fn run(numbers: &str, volume: &mut dyn DataVolume, say: &dyn Fn(&str)) -> i32 {
    let planned = (|| {
        let mounted_from = volume
            .mounted_from()
            .map_err(|e| format!("where /data is mounted from could not be read: {e}"))?;
        let partition = volume
            .partition()
            .map_err(|e| format!("its partition could not be read: {e}"))?;
        let blocks = volume
            .blocks()
            .map_err(|e| format!("its size could not be read: {e}"))?;
        plan(numbers, mounted_from, partition, blocks).map(|fill| (fill, blocks.0))
    })();
    match planned {
        Ok((Fill::Grow { from, blocks }, block_bytes)) => match volume.grow(blocks) {
            Ok(()) => say(&format!(
                "disk: grew /data's file system from {} to {} MiB, its partition's size",
                (from * block_bytes) >> 20,
                (blocks * block_bytes) >> 20
            )),
            Err(e) => say(&format!(
                "disk: /data's file system stays at {} MiB, smaller than its partition: it \
                 could not grow: {e}",
                (from * block_bytes) >> 20
            )),
        },
        Ok((Fill::NotOnItsPartition, _)) => say(
            "disk: /data is mounted through a checkpoint, so its file system grows to its \
             partition at the next start",
        ),
        Ok(_) => {}
        Err(e) => say(&format!("disk: /data's file system is left as it is: {e}")),
    }
    0
}

/// `/data` on Android.
#[cfg(any(target_os = "linux", target_os = "android"))]
pub mod system {
    use std::ffi::CString;
    use std::fs::File;
    use std::io;
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    use std::os::unix::io::AsRawFd;

    use super::DataVolume;
    use crate::ext4_groups::system::{BLKGETSIZE64, USERDATA};

    /// A folder of `/data` that is the vendor's, which the helper may open: the resize asks
    /// for a file of the file system, any one, and the size and device are the same for all.
    pub const DATA_FOLDER: &str = "/data/vendor";
    /// The vendor's folder of `/data`'s ext4 on a boot on the kernel process, which mounts the
    /// ext4 at `/mnt/vendor/dsa-data` (fstab.dsa_hosted) and the kernel's `hosted_data` over it
    /// at `/data`: the same folder as `/data/vendor`, on the ext4 itself.
    pub const HOSTED_DATA_FOLDER: &str = "/mnt/vendor/dsa-data/vendor";

    /// The vendor's folder on `/data`'s ext4: the one under the kernel's `hosted_data` when
    /// there is one, else `/data`'s own.
    fn folder() -> &'static str {
        if std::fs::symlink_metadata(HOSTED_DATA_FOLDER).is_ok_and(|m| m.is_dir()) {
            HOSTED_DATA_FOLDER
        } else {
            DATA_FOLDER
        }
    }

    /// `EXT4_IOC_RESIZE_FS`, `_IOW('f', 16, __u64)`: grows a mounted ext4 to a block count.
    pub const EXT4_IOC_RESIZE_FS: u32 = 0x4008_6610;

    /// `/data` as the system has it.
    pub struct SystemData;

    impl DataVolume for SystemData {
        fn mounted_from(&mut self) -> io::Result<u64> {
            Ok(std::fs::metadata(folder())?.dev())
        }

        fn partition(&mut self) -> io::Result<(u64, u64)> {
            let device = std::fs::metadata(USERDATA)?.rdev();
            let file = File::open(USERDATA)?;
            let mut bytes: u64 = 0;
            // SAFETY: an open block device and a pointer to the u64 the kernel fills.
            let done =
                unsafe { libc::ioctl(file.as_raw_fd(), BLKGETSIZE64 as _, &mut bytes as *mut u64) };
            if done != 0 {
                return Err(io::Error::last_os_error());
            }
            Ok((device, bytes))
        }

        fn blocks(&mut self) -> io::Result<(u64, u64)> {
            let path = CString::new(folder()).expect("a path without a NUL");
            // SAFETY: zeroes are a valid statfs, which the call fills.
            let mut stat: libc::statfs = unsafe { std::mem::zeroed() };
            // SAFETY: a NUL-terminated path and a pointer to a statfs.
            if unsafe { libc::statfs(path.as_ptr(), &mut stat) } != 0 {
                return Err(io::Error::last_os_error());
            }
            // /data is mounted with minixdf, so the blocks statfs gives are all of the file
            // system's, its own metadata's too.
            Ok((stat.f_bsize as u64, stat.f_blocks as u64))
        }

        fn grow(&mut self, blocks: u64) -> io::Result<()> {
            let folder = std::fs::OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_DIRECTORY | libc::O_CLOEXEC)
                .open(folder())?;
            // SAFETY: an open folder of the file system and a pointer to the block count.
            let done = unsafe {
                libc::ioctl(
                    folder.as_raw_fd(),
                    EXT4_IOC_RESIZE_FS as _,
                    &blocks as *const u64,
                )
            };
            if done != 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        }
    }
}
