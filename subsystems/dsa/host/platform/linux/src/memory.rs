//! The host's share of each user's Android: its kernel (`dsa-kernel`) and that kernel's
//! processes (`dsa-process`), or its crosvm process where it runs in a VM, and the window
//! manager, the graphics renderer (`dsa-gfx`) and the window processes in the user's session,
//! from `/proc`.
//!
//! crosvm keeps the guest's memory in a memory file that its sandboxed device processes map
//! too, so the guest's pages count as shared in crosvm's own `smaps_rollup`. The VM's share is
//! therefore everything resident or swapped out in the crosvm process, which maps all of it.

use dsa_host_core::memory::breakdown::Shared;
use dsa_host_core::memory::{HostMemory, HostProcessMemory, HostRole};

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

/// The memory only a process of a hosted kernel's has, from its `smaps_rollup`, in KiB, and its
/// share of the pages of files in RAM: a page that several processes show is divided among them, so
/// the shares of all are each page once. Its clean pages are of files, so they are in the second
/// alone.
pub fn hosted_kb(smaps_rollup: &str) -> Option<(u64, u64)> {
    let private = private_kb(smaps_rollup)? - kb_field(smaps_rollup, "Private_Clean:")?;
    Some((private, kb_field(smaps_rollup, "Pss_File:")?))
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

/// [`HostMemory`] from `/proc`.
pub struct ProcHostMemory;

impl HostMemory for ProcHostMemory {
    fn measure(&self, user: &str, vm_id: Option<&str>) -> (Vec<HostProcessMemory>, Option<Shared>) {
        let mut found = Vec::new();
        // A VM's process has all of its guest's memory, so nothing more is shared. Where the
        // kernel is a process of the host, it says what is.
        let mut shared = None;
        let mut hosted_files_kb = 0;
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
        let Ok(entries) = std::fs::read_dir("/proc") else {
            return (found, shared);
        };
        for entry in entries.flatten() {
            let Some(pid) = entry
                .file_name()
                .to_str()
                .and_then(|n| n.parse::<u32>().ok())
            else {
                continue;
            };
            let Ok(name) = std::fs::read_to_string(entry.path().join("comm")) else {
                continue;
            };
            let Some(role) = role_of(name.trim()) else {
                continue;
            };
            let owned = std::fs::read_to_string(entry.path().join("status"))
                .ok()
                .and_then(|status| owner_uid(&status));
            if owned != Some(uid) {
                continue;
            }
            let Some(mut memory) = process(pid, role) else {
                continue;
            };
            if matches!(role, HostRole::Kernel | HostRole::GuestProcess) {
                let rollup = std::fs::read_to_string(entry.path().join("smaps_rollup"));
                if let Some((private_kb, files_kb)) = rollup.ok().as_deref().and_then(hosted_kb) {
                    memory.private_kb = private_kb;
                    hosted_files_kb += files_kb;
                }
            }
            found.push(memory);
        }
        found.sort_by_key(|process| (process.role.rank(), process.pid));
        // The rest of what its processes share the kernel's process says.
        let hosted = (hosted_files_kb > 0).then_some(Shared {
            kb: None,
            files_kb: hosted_files_kb,
        });
        (found, shared.or(hosted))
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
        // A page of a file is in one of the two numbers of a hosted kernel's process.
        let rollup = format!("{rollup}Pss_File:  60 kB\n");
        assert_eq!(hosted_kb(&rollup), Some((700_020, 60)));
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
    fn nfr1_this_process_is_measured() {
        let me = process(std::process::id(), HostRole::Service).unwrap();
        assert!(me.working_set_kb > 0);
    }
}
