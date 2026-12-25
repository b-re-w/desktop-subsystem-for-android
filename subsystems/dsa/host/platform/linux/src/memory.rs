//! The host's share of each user's Android: its kernel (`dsa-kernel`) and that kernel's
//! processes (`dsa-process`), or its crosvm process where it runs in a VM, and the window
//! manager, the graphics renderer (`dsa-gfx`) and the window processes in the user's session,
//! from `/proc`.
//!
//! crosvm keeps the guest's memory in a memory file that its sandboxed device processes map
//! too, so the guest's pages count as shared in crosvm's own `smaps_rollup`. The VM's share is
//! therefore everything resident or swapped out in the crosvm process, which maps all of it.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use dsa_host_core::memory::breakdown::Shared;
use dsa_host_core::memory::{HostMemory, HostProcessMemory, HostRole};
use dsa_protocol::host_api::types::GuestProcess;

use crate::users::Account;

/// `VmRSS` from a `/proc/<pid>/status`, in KiB.
pub fn resident_kb(status: &str) -> Option<u64> {
    kb_field(status, "VmRSS:")
}

/// The memory only this process has, from a `/proc/<pid>/smaps_rollup`, in KiB: its private
/// pages, resident or swapped out.
pub fn private_kb(smaps_rollup: &str) -> Option<u64> {
    let clean = kb_field(smaps_rollup, "Private_Clean:")?;
    let dirty = kb_field(smaps_rollup, "Private_Dirty:")?;
    let swap = kb_field(smaps_rollup, "Swap:").unwrap_or(0);
    Some(clean + dirty + swap)
}

/// A process's share of the pages of files in RAM, from its `smaps_rollup`, in KiB: a page that
/// several processes show is divided among them, so the shares of all are each page once. None of
/// them is in what [`beside_the_kernels`] says the process has itself.
pub fn share_of_files_kb(smaps_rollup: &str) -> u64 {
    kb_field(smaps_rollup, "Pss_File:").unwrap_or(0)
}

/// The VM's memory from its crosvm process's `/proc/<pid>/status`, in KiB: resident and
/// swapped out, shared with its device processes or not.
pub fn vm_kb(status: &str) -> Option<u64> {
    Some(resident_kb(status)? + kb_field(status, "VmSwap:").unwrap_or(0))
}

fn kb_field(text: &str, name: &str) -> Option<u64> {
    text.lines()
        .find_map(|line| line.strip_prefix(name))
        .and_then(|rest| rest.split_whitespace().next())
        .and_then(|kb| kb.parse().ok())
}

/// The owner's user ID, from a `/proc/<pid>/status`.
pub fn owner_uid(status: &str) -> Option<u32> {
    status
        .lines()
        .find_map(|line| line.strip_prefix("Uid:"))
        .and_then(|rest| rest.split_whitespace().next())
        .and_then(|uid| uid.parse().ok())
}

/// The number a process has where it runs, from its `/proc/<pid>/status`: in a container that
/// numbers its processes itself, another than the host's.
pub fn own_number(status: &str) -> Option<u32> {
    status
        .lines()
        .find_map(|line| line.strip_prefix("NSpid:"))?
        .split_whitespace()
        .last()?
        .parse()
        .ok()
}

/// Gives each of `guests`, numbered as `numbers` says from (own number, the host's), the host's.
/// One that has ended meanwhile goes.
pub fn renumber(guests: &mut Vec<GuestProcess>, numbers: &HashMap<u32, u32>) {
    guests.retain_mut(|guest| match numbers.get(&guest.pid) {
        Some(&host) => {
            guest.pid = host;
            true
        }
        None => false,
    });
}

/// The role of a process of a user's named `name`, if it is one of DSA's.
pub fn role_of(name: &str) -> Option<HostRole> {
    match name {
        "dsa-kernel" => Some(HostRole::Kernel),
        "dsa-process" => Some(HostRole::GuestProcess),
        "dsa-compositor" => Some(HostRole::WindowManager),
        "dsa-gfx" => Some(HostRole::Renderer),
        "dsa-app-window" => Some(HostRole::AppWindow),
        _ => None,
    }
}

/// One process's memory from `/proc`: resident, and only its own.
pub fn process(pid: u32, role: HostRole) -> Option<HostProcessMemory> {
    let dir = format!("/proc/{pid}");
    let status = std::fs::read_to_string(format!("{dir}/status")).ok()?;
    let working_set_kb = resident_kb(&status)?;
    let private_kb = std::fs::read_to_string(format!("{dir}/smaps_rollup"))
        .ok()
        .and_then(|text| private_kb(&text))
        .unwrap_or(working_set_kb);
    Some(HostProcessMemory {
        role,
        pid,
        working_set_kb,
        private_kb,
        private_working_set_kb: None,
    })
}

/// The memory of a VM's crosvm process: all of the guest's, and the pages of the disks it maps,
/// which are files the host drops when it needs the room.
pub fn vm(pid: u32) -> Option<(HostProcessMemory, Shared)> {
    let dir = format!("/proc/{pid}");
    let status = std::fs::read_to_string(format!("{dir}/status")).ok()?;
    let working_set_kb = resident_kb(&status)?;
    // A crosvm started with `--pmem` maps the direct-mapped disks' files; the guest's memory
    // is a memory file, counted as shared memory, not as a file's.
    let with_disks = std::fs::read(format!("{dir}/cmdline")).is_ok_and(|line| maps_disks(&line));
    let files_kb = if with_disks {
        mapped_file_kb(&status).min(working_set_kb)
    } else {
        0
    };
    let memory = HostProcessMemory {
        role: HostRole::Kernel,
        pid,
        working_set_kb,
        private_kb: vm_kb(&status).unwrap_or(working_set_kb),
        private_working_set_kb: Some(working_set_kb - files_kb),
    };
    let shared = Shared {
        kb: Some(0),
        files_kb,
    };
    Some((memory, shared))
}

/// The resident pages a process maps from files (`RssFile` of a `/proc/<pid>/status`), in
/// KiB: for a crosvm process that maps the direct-mapped disks, their pages, and its own
/// program files, a few MiB.
pub fn mapped_file_kb(status: &str) -> u64 {
    kb_field(status, "RssFile:").unwrap_or(0)
}

/// Whether a crosvm command line (`/proc/<pid>/cmdline`, its words NUL-separated) attaches a
/// disk as persistent memory.
pub fn maps_disks(cmdline: &[u8]) -> bool {
    cmdline
        .split(|&b| b == 0)
        .any(|word| word == b"--pmem" || word.starts_with(b"--pmem="))
}

/// A process's memory from its `/proc/<pid>/smaps_rollup`, where the guest's kernel says how much
/// of its own memory takes the host's: a page of that is in a memory file, and counts as private
/// in a process that maps it alone. What a process has itself is what no file has. A page that
/// processes still share after a fork counts in part in each, so that the parts add up to it.
pub fn beside_the_kernels(
    pid: u32,
    role: HostRole,
    smaps_rollup: &str,
) -> Option<HostProcessMemory> {
    let own = kb_field(smaps_rollup, "Pss_Anon:")?;
    Some(HostProcessMemory {
        role,
        pid,
        working_set_kb: kb_field(smaps_rollup, "Rss:")?,
        private_kb: own + kb_field(smaps_rollup, "SwapPss:").unwrap_or(0),
        private_working_set_kb: Some(own),
    })
}

/// The role of a process of an Android whose kernel is a program of this host, from its program
/// and its command line: the guest's programs name their processes themselves, so the name that
/// [`role_of`] goes by is not DSA's. The first process of the container both run in is the
/// kernel's too.
pub fn guests_role(program: Option<&Path>, cmdline: &[u8]) -> Option<HostRole> {
    let name = program
        .and_then(Path::file_name)
        .and_then(|name| name.to_str())
        // The program of a process that was upgraded under it.
        .map(|name| name.strip_suffix(" (deleted)").unwrap_or(name));
    match name {
        Some("dsa-kernel") => Some(HostRole::Kernel),
        Some("dsa-process") => Some(HostRole::GuestProcess),
        _ => (cmdline.split(|&b| b == 0).next() == Some(b"dsx-container-first"))
            .then_some(HostRole::Kernel),
    }
}

/// This thread alone, acting as another user until it is dropped: the host lets a process be
/// looked into by its own user, and by an administrator only with a privilege the service has not.
/// A guest's processes are in a user namespace of their own, which belongs to that user, and the
/// host asks for the effective user there.
struct ThreadAs {
    uid: libc::uid_t,
    gid: libc::gid_t,
}

/// `(real, effective, saved)` that leave the real and the saved one as they are.
fn set_effective(call: libc::c_long, id: u32) -> std::io::Result<()> {
    let keep = u32::MAX;
    // The system call itself: the C library's functions change every thread of the process.
    // SAFETY: plain values.
    match unsafe { libc::syscall(call, keep, id, keep) } {
        0 => Ok(()),
        _ => Err(std::io::Error::last_os_error()),
    }
}

impl ThreadAs {
    /// `None` where this process is that user already.
    fn user(account: &Account) -> std::io::Result<Option<ThreadAs>> {
        // SAFETY: no preconditions.
        let (uid, gid) = unsafe { (libc::geteuid(), libc::getegid()) };
        if uid == account.uid {
            return Ok(None);
        }
        // Dropped on a failure below, which puts the group back.
        let acting = ThreadAs { uid, gid };
        set_effective(libc::SYS_setresgid, account.gid)?;
        set_effective(libc::SYS_setresuid, account.uid)?;
        Ok(Some(acting))
    }
}

impl Drop for ThreadAs {
    fn drop(&mut self) {
        // The thread kept its own user as its real and its saved one. One that could not become it
        // again must do nothing more for the service.
        let back = set_effective(libc::SYS_setresuid, self.uid)
            .and_then(|()| set_effective(libc::SYS_setresgid, self.gid));
        if back.is_err() {
            std::process::abort();
        }
    }
}

/// The processes of the user `uid` that `/proc` lists, each with its number and its folder there.
fn processes_of(uid: u32) -> impl Iterator<Item = (u32, PathBuf)> {
    let entries = std::fs::read_dir("/proc").into_iter().flatten().flatten();
    entries.filter_map(move |entry| {
        let pid = entry.file_name().to_str()?.parse().ok()?;
        let folder = entry.path();
        let status = std::fs::read_to_string(folder.join("status")).ok()?;
        (owner_uid(&status) == Some(uid)).then_some((pid, folder))
    })
}

/// The processes of `account`'s Android whose kernel is a program of this host, and of its windows,
/// and the pages of files that those of Android itself hold, each once.
fn kernel_processes(account: &Account) -> (Vec<HostProcessMemory>, u64) {
    let _acting = match ThreadAs::user(account) {
        Ok(acting) => acting,
        Err(why) => {
            eprintln!("{}: the memory cannot be counted: {why}", account.name);
            return (Vec::new(), 0);
        }
    };
    let mut files_kb = 0;
    let found = processes_of(account.uid)
        .filter_map(|(pid, folder)| {
            let program = std::fs::read_link(folder.join("exe")).ok();
            let cmdline = std::fs::read(folder.join("cmdline")).unwrap_or_default();
            let role = guests_role(program.as_deref(), &cmdline)
                .or_else(|| role_of(std::fs::read_to_string(folder.join("comm")).ok()?.trim()))?;
            let rollup = std::fs::read_to_string(folder.join("smaps_rollup")).ok()?;
            if matches!(role, HostRole::Kernel | HostRole::GuestProcess) {
                files_kb += share_of_files_kb(&rollup);
            }
            beside_the_kernels(pid, role, &rollup)
        })
        .collect();
    (found, files_kb)
}

/// [`HostMemory`] from `/proc`.
pub struct ProcHostMemory {
    /// Whether Android's kernel is a program of this host, in place of a VM.
    pub kernel: bool,
}

impl HostMemory for ProcHostMemory {
    fn measure(&self, user: &str, vm_id: Option<&str>) -> (Vec<HostProcessMemory>, Option<Shared>) {
        if self.kernel {
            let account = crate::users::uid_of(user).and_then(Account::of_uid);
            let (mut found, files_kb) = account
                .map(|account| kernel_processes(&account))
                .unwrap_or_default();
            found.sort_by_key(|process| (process.role.rank(), process.pid));
            // The rest of what they share the kernel's process says: how much of its memory takes
            // the host's, each page once.
            let shared = (files_kb > 0).then_some(Shared { kb: None, files_kb });
            return (found, shared);
        }
        let mut found = Vec::new();
        // A VM's process has all of its guest's memory, so nothing more is shared.
        let mut shared = None;
        if let Some((memory, files)) = vm_id
            .and_then(|cid| cid.parse().ok())
            .and_then(crate::launcher::vm_process)
            .and_then(vm)
        {
            found.push(memory);
            shared = Some(files);
        }
        let Ok(uid) = crate::users::uid_of(user) else {
            return (found, shared);
        };
        found.extend(processes_of(uid).filter_map(|(pid, folder)| {
            let name = std::fs::read_to_string(folder.join("comm")).ok()?;
            process(pid, role_of(name.trim())?)
        }));
        found.sort_by_key(|process| (process.role.rank(), process.pid));
        (found, shared)
    }

    fn number_as_host(&self, measured: &[HostProcessMemory], guests: &mut Vec<GuestProcess>) {
        let numbers = (measured.iter())
            .filter(|process| process.role == HostRole::GuestProcess)
            .filter_map(|process| {
                let status = std::fs::read_to_string(format!("/proc/{}/status", process.pid));
                Some((own_number(&status.ok()?)?, process.pid))
            })
            .collect();
        renumber(guests, &numbers);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nfr1_the_vms_resident_and_private_memory_are_read_from_proc() {
        let status =
            "Name:\tdsa-android-100\nUid:\t1000\t1000\t1000\t1000\nVmRSS:\t  812345 kB\nVmSwap:\t 5 kB\n";
        assert_eq!(resident_kb(status), Some(812_345));
        // The guest's memory is shared with crosvm's device processes, and is all the VM's.
        assert_eq!(vm_kb(status), Some(812_350));
        assert_eq!(owner_uid(status), Some(1000));
        let rollup = "Rss: 9 kB\nPrivate_Clean:  100 kB\nPrivate_Dirty:  700000 kB\nSwap: 20 kB\n";
        assert_eq!(private_kb(rollup), Some(700_120));
        assert_eq!(role_of("dsa-kernel"), Some(HostRole::Kernel));
        assert_eq!(role_of("dsa-process"), Some(HostRole::GuestProcess));
        assert_eq!(role_of("dsa-compositor"), Some(HostRole::WindowManager));
        assert_eq!(role_of("dsa-gfx"), Some(HostRole::Renderer));
        assert_eq!(role_of("bash"), None);
    }

    #[test]
    fn nfr1_the_pages_of_the_disks_crosvm_maps_are_told_apart() {
        let status = "VmRSS:\t  900000 kB\nRssAnon:\t 1000 kB\nRssFile:\t  450000 kB\n\
                      RssShmem:\t  449000 kB\n";
        assert_eq!(mapped_file_kb(status), 450_000);
        assert_eq!(mapped_file_kb("VmRSS:\t 5 kB\n"), 0);
        let mapped = b"crosvm\0run\0--pmem\0path=/var/lib/dsa/direct-mapped/a.img,ro=true\0";
        assert!(maps_disks(mapped));
        assert!(maps_disks(b"crosvm\0run\0--pmem=path=/x.img\0"));
        assert!(!maps_disks(b"crosvm\0run\0--block\0path=/x.img,ro=true\0"));
        // A path that merely names it is not the option.
        assert!(!maps_disks(b"crosvm\0run\0--block\0path=/--pmem.img\0"));
    }

    #[test]
    fn nfr1_the_kernels_memory_is_not_a_guest_processs_own() {
        // 100 kB of its own and 60 kB swapped out, 300 kB of the guest's kernel's memory, half of
        // it in no other process, and 40 kB of a file.
        let rollup = "Rss: 440 kB\nPss: 345 kB\nPss_Anon: 100 kB\nPss_File: 20 kB\n\
                      Pss_Shmem: 225 kB\nPrivate_Clean: 0 kB\nPrivate_Dirty: 250 kB\n\
                      SwapPss: 60 kB\n";
        let one = beside_the_kernels(7, HostRole::GuestProcess, rollup).unwrap();
        assert_eq!(one.working_set_kb, 440);
        assert_eq!(one.private_kb, 160);
        assert_eq!(one.alone_kb(), 100);
        // The file's pages are in the other number alone.
        assert_eq!(share_of_files_kb(rollup), 20);
        assert_eq!(beside_the_kernels(7, HostRole::GuestProcess, ""), None);
    }

    #[test]
    fn nfr1_a_guest_process_is_known_by_its_program_and_not_by_its_name() {
        let role = |program: &str, line: &[u8]| guests_role(Some(Path::new(program)), line);
        let guest = Some(HostRole::GuestProcess);
        assert_eq!(
            role("/usr/lib/dsa/bin/dsa-process", b"system_server\0"),
            guest
        );
        assert_eq!(role("/usr/lib/dsa/bin/dsa-process (deleted)", b""), guest);
        let kernel = Some(HostRole::Kernel);
        assert_eq!(role("/usr/lib/dsa/bin/dsa-kernel", b"dsa-kernel\0"), kernel);
        assert_eq!(guests_role(None, b"dsx-container-first\0"), kernel);
        assert_eq!(role("/usr/bin/bash", b"bash\0"), None);
    }

    #[test]
    fn nfr1_a_guest_process_has_the_hosts_number_and_not_the_containers() {
        assert_eq!(own_number("Pid:\t812\nNSpid:\t812\t45\n"), Some(45));
        assert_eq!(own_number("Pid:\t812\nNSpid:\t812\n"), Some(812));
        assert_eq!(own_number("Pid:\t812\n"), None);
        let guest = |pid| GuestProcess {
            pid,
            ..Default::default()
        };
        let mut guests = vec![guest(45), guest(46)];
        renumber(&mut guests, &HashMap::from([(45, 812)]));
        assert_eq!(guests, [guest(812)]);
    }

    #[test]
    fn nfr1_this_process_is_measured() {
        let me = process(std::process::id(), HostRole::Service).unwrap();
        assert!(me.working_set_kb > 0);
    }
}
