//! `/data` on the real image, in the host's room: Android's data is on the host's own volume, so
//! what Android shows of it is the volume's, and what Android writes stops where the volume has
//! no more to give.
//!
//! Each step is named as the check it is:
//! - `statfs` shows the host volume's size and what the volume has free
//!   (`nfr9_statfs_shows_the_host_volume`), also right after a program of the host took most
//!   of it (`nfr9_statfs_follows_the_hosts_free_space`);
//! - writes past the room end with "no space left", for the shell the reserved blocks before
//!   it and for root at it, the kernel logs no file system or I/O error, and the host keeps
//!   some of its volume (`nfr9_writes_stop_at_the_host_room`);
//! - once the host's program gave the room back, Android writes again
//!   (`nfr9_android_writes_again_once_the_host_has_room`).
//!
//! The user's DSA folder is on a volume of its own, which the script that starts Android makes,
//! so that the check can fill it without filling the computer's disk: a program of the host
//! that takes room is a file that has blocks and no contents (`fallocate`).
//!
//! Root elevation is on, for root's write past the room.
#![cfg(target_os = "linux")]

mod boot_check;

use std::os::fd::AsRawFd as _;
use std::path::{Path, PathBuf};
use std::time::Duration;

use boot_check::adb::Adb;
use boot_check::host::Booted;

const GIB: u64 = 1 << 30;
const MIB: u64 = 1 << 20;

/// What the check leaves the volume, once it took the rest: what DSA keeps free for the host's
/// own programs, and a gigabyte for Android.
const LEFT: u64 = HOST_KEEPS + GIB;
/// What Android's kernel leaves of the volume to the host's own programs.
const HOST_KEEPS: u64 = 512 * MIB;
/// The reserved blocks the image's fstab gives `/data` (`reservedsize=128M`).
const RESERVED: u64 = 128 * MIB;

/// What the kernel log must never say while `/data` fills.
const FAULTS: [&str; 4] = [
    "EXT4-fs error",
    "I/O error",
    "Delayed block allocation failed",
    "This should not happen",
];

/// How a line begins with which a kernel made to be tested repeats what a program wrote to its own log
/// (`CONFIG_HOSTED_TEST_ANSWERS`): a program says "Remote I/O error" of a device it does not have.
const ANSWERS: &str = "hosted_answers: ";

/// Where the check writes: the shell's own folder on `/data`.
const SCRATCH: &str = "/data/local/tmp/disk-check";

const BUDGET: Duration = Duration::from_secs(900);

/// The user's DSA folder, whose volume Android's data is on.
fn data_folder() -> PathBuf {
    PathBuf::from(std::env::var_os("HOME").expect("a home folder")).join(".local/share/dsa")
}

/// The host volume's size and what of it a user's program may take, in bytes.
fn host_volume(path: &Path) -> (u64, u64) {
    use std::os::unix::ffi::OsStrExt as _;
    let path = std::ffi::CString::new(path.as_os_str().as_bytes()).unwrap();
    // SAFETY: the structure is plain data, and zero is a valid value of it.
    let mut space: libc::statvfs = unsafe { std::mem::zeroed() };
    // SAFETY: a path that ends in zero, and a structure the call fills.
    let said = unsafe { libc::statvfs(path.as_ptr(), &mut space) };
    assert_eq!(said, 0, "{}", std::io::Error::last_os_error());
    (
        space.f_blocks * space.f_frsize,
        space.f_bavail * space.f_frsize,
    )
}

/// The room a program of the host took of Android's volume, which it has until this goes.
struct Taken(PathBuf);

impl Taken {
    /// Takes all but [`LEFT`] of what the volume `folder` is on has free.
    fn all_but_a_little(folder: &Path) -> Result<Taken, String> {
        let path = folder.join("taken-by-a-program-of-the-host");
        let (_, free) = host_volume(folder);
        let bytes = free
            .checked_sub(LEFT)
            .ok_or_else(|| format!("the volume has only {free} bytes free"))?;
        let file = std::fs::File::create(&path).map_err(|why| format!("{path:?}: {why}"))?;
        let taken = Taken(path);
        // SAFETY: an open file and plain numbers.
        let said = unsafe { libc::fallocate(file.as_raw_fd(), 0, 0, bytes as libc::off_t) };
        if said != 0 {
            return Err(format!(
                "taking {bytes} bytes of the volume: {}",
                std::io::Error::last_os_error()
            ));
        }
        Ok(taken)
    }
}

impl Drop for Taken {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// `/data` as `statfs` shows it to an app, in bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Statfs {
    total: u64,
    free: u64,
    available: u64,
}

impl Statfs {
    /// What `stat -f -c '%s %b %f %a'` printed: the block size, then the total, free and
    /// available blocks.
    fn parse(printed: &str) -> Result<Statfs, String> {
        let numbers: Vec<u64> = printed
            .split_whitespace()
            .map(str::parse)
            .collect::<Result<_, _>>()
            .map_err(|_| format!("stat -f printed no numbers: {printed:?}"))?;
        let [block, total, free, available] = numbers[..] else {
            return Err(format!("stat -f printed no four numbers: {printed:?}"));
        };
        Ok(Statfs {
            total: block * total,
            free: block * free,
            available: block * available,
        })
    }

    /// The blocks only root may use: what is free less what is available.
    fn reserved(&self) -> u64 {
        self.free.saturating_sub(self.available)
    }
}

fn statfs(adb: &Adb) -> Result<Statfs, String> {
    Statfs::parse(&adb.shell("stat -f -c '%s %b %f %a' /data/local/tmp")?)
}

fn kernel_log(adb: &Adb) -> String {
    adb.shell("logcat -d -b kernel").unwrap_or_default()
}

/// The kernel log's lines that say a file system or I/O error. Those that begin with [`ANSWERS`] are
/// no word of the kernel's.
fn faults(kernel_log: &str) -> Vec<String> {
    let says = |line: &str, fault: &str| {
        line.find(fault)
            .is_some_and(|at| !line[..at].contains(ANSWERS))
    };
    kernel_log
        .lines()
        .filter(|line| FAULTS.iter().any(|fault| says(line, fault)))
        .map(|line| line.trim().to_string())
        .collect()
}

/// `fallocate` of `bytes` at `file`, as the shell or (with `root`) as root through su: its
/// output and whether it succeeded. adb ends with the last command's status, so `true` keeps
/// a refused `fallocate` from looking like an adb that failed.
fn fallocate(adb: &Adb, file: &str, bytes: u64, root: bool) -> Result<(bool, String), String> {
    let command = format!("fallocate -l {bytes} {file} 2>&1 && echo allocated");
    let output = if root {
        adb.shell(&format!("su -c '{command}'; true"))?
    } else {
        adb.shell(&format!("{command}; true"))?
    };
    Ok((output.contains("allocated"), output))
}

fn no_space(output: &str) -> bool {
    output.contains("No space left on device")
}

/// Runs `script` in the shell, failing the check with `check`'s name when it did not print
/// `done`.
fn run(booted: &Booted, check: &str, script: &str) -> String {
    match booted.adb.shell(&format!("{script} && echo done")) {
        Ok(output) if output.lines().any(|l| l.trim() == "done") => output,
        Ok(output) => booted.fail(format!("{check}: {script} failed: {output}")),
        Err(why) => booted.fail(format!("{check}: {script}: {why}")),
    }
}

fn read_statfs(booted: &Booted, check: &str) -> Statfs {
    statfs(&booted.adb).unwrap_or_else(|why| booted.fail(format!("{check}: {why}")))
}

/// Fails the check unless `/data` shows the volume its files are on: within a gigabyte, since
/// both the host and Android write meanwhile, less what is kept for the host's programs.
fn shows_the_volume(booted: &Booted, check: &str, folder: &Path) -> Statfs {
    let shown = read_statfs(booted, check);
    let (total, free) = host_volume(folder);
    let for_android = free.saturating_sub(HOST_KEEPS);
    if shown.total.abs_diff(total) > GIB || shown.free.abs_diff(for_android) > GIB / 4 {
        booted.fail(format!(
            "{check}: /data shows {shown:?}, and the host volume has {total} bytes with {free} \
             free, {HOST_KEEPS} of which are kept for the host's programs"
        ));
    }
    shown
}

#[test]
fn nfr9_data_lives_in_the_host_room() {
    let Some(booted) = Booted::attach("disk", BUDGET) else {
        return;
    };
    let adb = &booted.adb;
    let folder = data_folder();
    if let Err(why) = booted.answer_root_requests(Some("approve")) {
        booted.fail(why);
    }
    run(
        &booted,
        "setup",
        &format!("rm -rf {SCRATCH} && mkdir -p {SCRATCH}"),
    );

    let check = "nfr9_statfs_shows_the_host_volume";
    let first = shows_the_volume(&booted, check, &folder);
    eprintln!("{check}: passed ({first:?})");

    let check = "nfr9_statfs_follows_the_hosts_free_space";
    let taken = Taken::all_but_a_little(&folder)
        .unwrap_or_else(|why| booted.fail(format!("{check}: {why}")));
    let left = shows_the_volume(&booted, check, &folder);
    if !(RESERVED..=RESERVED + 16 * MIB).contains(&left.reserved()) {
        booted.fail(format!(
            "{check}: /data keeps {} bytes for root, not the fstab's {RESERVED}: {left:?}",
            left.reserved()
        ));
    }
    eprintln!("{check}: passed ({left:?})");

    let check = "nfr9_writes_stop_at_the_host_room";
    for (who, bytes, root) in [
        // Within the reserved blocks, which are not the shell's to take.
        ("the shell", left.available + RESERVED / 2, false),
        ("root", left.free + 256 * MIB, true),
    ] {
        let file = format!("{SCRATCH}/past-{who}").replace(' ', "-");
        match fallocate(adb, &file, bytes, root) {
            Ok((false, output)) if no_space(&output) => {}
            Ok((_, output)) => booted.fail(format!(
                "{check}: fallocate of {bytes} bytes as {who}, past the room, did not end with \
                 no space left: {output}"
            )),
            Err(why) => booted.fail(format!("{check}: {why}")),
        }
        // What it took before it was refused, so the room is there for the next.
        run(&booted, check, &format!("rm -f {file} && sync"));
    }
    // Writes, through the page cache, until the room is full: they must end with no space,
    // and the kernel must not lose any of them on the way.
    let written = adb
        .shell(&format!(
            "dd if=/dev/urandom of={SCRATCH}/fill bs=1048576 2>&1; sync; echo synced"
        ))
        .unwrap_or_else(|why| booted.fail(format!("{check}: {why}")));
    if !no_space(&written) || !written.contains("synced") {
        booted.fail(format!(
            "{check}: writing until the room is full did not end with no space left: {written}"
        ));
    }
    let full = read_statfs(&booted, check);
    if full.available > 64 * MIB {
        booted.fail(format!(
            "{check}: the writes stopped with {} bytes still shown available: {full:?}",
            full.available
        ));
    }
    let (_, kept) = host_volume(&folder);
    if kept < HOST_KEEPS / 2 {
        booted.fail(format!(
            "{check}: Android left the host's programs {kept} bytes of the volume, not about \
             {HOST_KEEPS}"
        ));
    }
    eprintln!("{check}: passed (the host keeps {kept} bytes)");

    let check = "nfr9_android_writes_again_once_the_host_has_room";
    drop(taken);
    run(
        &booted,
        check,
        &format!("dd if=/dev/urandom of={SCRATCH}/again bs=1048576 count=512 2>&1 && sync"),
    );
    run(&booted, check, &format!("rm -rf {SCRATCH} && sync"));
    let log = kernel_log(adb);
    let _ = std::fs::write(booted.dir.join("kernel.log"), &log);
    let problems = faults(&log);
    if !problems.is_empty() {
        booted.fail(format!(
            "{check}: the kernel logged errors while /data was full:\n{}",
            problems.join("\n")
        ));
    }
    eprintln!("{check}: passed");
}

#[test]
fn nfr9_the_check_reads_statfs_and_the_kernels_faults() {
    let shown = Statfs::parse("4096 1000 300 200\n").unwrap();
    assert_eq!(
        shown,
        Statfs {
            total: 4_096_000,
            free: 1_228_800,
            available: 819_200
        }
    );
    assert_eq!(shown.reserved(), 409_600);
    assert!(Statfs::parse("4096 1000 300").is_err());
    assert!(Statfs::parse("stat: /data: Permission denied").is_err());
    let log = "\
[  10.1] EXT4-fs (dm-5): resized filesystem to 4194304
[  11.2] EXT4-fs error (device dm-5): ext4_mb_generate_buddy:1218: group 3
[  12.3] blk_update_request: I/O error, dev vdc, sector 8
";
    assert_eq!(faults(log).len(), 2);
    assert!(faults("[  10.1] EXT4-fs (dm-5): mounted filesystem").is_empty());
    // What a program wrote, as the kernel's log and as logcat show it.
    let program = "logs vold: ioctl failed: Remote I/O error";
    for begins in ["[  13.4] ", "12-26 10:31:34.000     0     0 I "] {
        let line = format!("{begins}hosted_answers: vold[350] of 350 {program}");
        assert!(faults(&line).is_empty(), "{line}");
    }
    assert!(no_space("fallocate: big: No space left on device"));
}
