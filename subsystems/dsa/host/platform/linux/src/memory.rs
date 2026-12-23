//! The host's share of each user's Android: its crosvm process, and the window manager, the
//! graphics renderer (`dsa-gfx`) and the window processes in the user's session, from
//! `/proc`.
//!
//! Where Android's kernel is a program of this host, its process and every process of the guest are
//! the host's own, and they show the same pages of memory: each counts its part of a page that
//! others have too (the kernel's proportional set size), so a page counts once over all of them.
//!
//! crosvm keeps the guest's memory in a memory file that its sandboxed device processes map
//! too, so the guest's pages count as shared in crosvm's own `smaps_rollup`. The VM's share is
//! therefore everything resident or swapped out in the crosvm process, which maps all of it.

use std::path::{Path, PathBuf};

use dsa_host_core::memory::{HostMemory, HostProcessMemory, HostRole};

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

/// The role of a process named `name` in a user's session, if it is one of DSA's windows.
pub fn window_role(name: &str) -> Option<HostRole> {
    match name {
        "dsa-compositor" => Some(HostRole::WindowManager),
        "dsa-gfx" => Some(HostRole::Renderer),
        "dsa-app-window" => Some(HostRole::AppWindow),
        _ => None,
    }
}

/// One process's memory from `/proc`: resident, and only its own (for the VM, all of the
/// guest's).
pub fn process(pid: u32, role: HostRole) -> Option<HostProcessMemory> {
    let dir = format!("/proc/{pid}");
    let status = std::fs::read_to_string(format!("{dir}/status")).ok()?;
    let working_set_kb = resident_kb(&status)?;
    let private = if role == HostRole::Vm {
        vm_kb(&status).unwrap_or(working_set_kb)
    } else {
        std::fs::read_to_string(format!("{dir}/smaps_rollup"))
            .ok()
            .and_then(|text| private_kb(&text))
            .unwrap_or(working_set_kb)
    };
    // A crosvm started with `--pmem` maps the direct-mapped disks' files; the guest's memory
    // is a memory file, counted as shared memory, not as a file's.
    let with_disks = role == HostRole::Vm
        && std::fs::read(format!("{dir}/cmdline")).is_ok_and(|line| maps_disks(&line));
    let mapped_kb = if with_disks {
        mapped_file_kb(&status).min(working_set_kb)
    } else {
        0
    };
    Some(HostProcessMemory {
        role,
        pid,
        working_set_kb,
        private_kb: private,
        mapped_kb,
        private_working_set_kb: None,
        section_kb: 0,
    })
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

/// A process's memory from its `/proc/<pid>/smaps_rollup`, with each page it shares counted in
/// part, so that the parts of all who have it add up to the page.
pub fn counted_once(pid: u32, role: HostRole, smaps_rollup: &str) -> Option<HostProcessMemory> {
    let resident = kb_field(smaps_rollup, "Rss:")?;
    let part = kb_field(smaps_rollup, "Pss:")?.min(resident);
    let clean = kb_field(smaps_rollup, "Private_Clean:")?;
    let dirty = kb_field(smaps_rollup, "Private_Dirty:")?;
    let swapped = kb_field(smaps_rollup, "SwapPss:").unwrap_or(0);
    Some(HostProcessMemory {
        role,
        pid,
        working_set_kb: resident,
        private_kb: clean + dirty + swapped,
        mapped_kb: kb_field(smaps_rollup, "Pss_File:").unwrap_or(0).min(part),
        private_working_set_kb: Some(clean + dirty),
        section_kb: resident - part,
    })
}

/// Whether a process whose program is `program` and whose command line is `cmdline` is one of an
/// Android whose kernel is a program of this host: the kernel's, a guest process's, or the first
/// of the container both run in.
pub fn is_guests(program: Option<&Path>, cmdline: &[u8]) -> bool {
    let name = program
        .and_then(Path::file_name)
        .and_then(|name| name.to_str())
        // The program of a process that was upgraded under it.
        .map(|name| name.strip_suffix(" (deleted)").unwrap_or(name));
    matches!(name, Some("dsa-kernel" | "dsa-process"))
        || cmdline.split(|&b| b == 0).next() == Some(b"dsx-container-first")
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

/// The processes of `account`'s Android whose kernel is a program of this host, and of its windows.
fn kernel_processes(account: &Account) -> Vec<HostProcessMemory> {
    let _acting = match ThreadAs::user(account) {
        Ok(acting) => acting,
        Err(why) => {
            eprintln!("{}: the memory cannot be counted: {why}", account.name);
            return Vec::new();
        }
    };
    processes_of(account.uid)
        .filter_map(|(pid, folder)| {
            let name = std::fs::read_to_string(folder.join("comm")).ok()?;
            let role = window_role(name.trim()).or_else(|| {
                let program = std::fs::read_link(folder.join("exe")).ok();
                let cmdline = std::fs::read(folder.join("cmdline")).unwrap_or_default();
                is_guests(program.as_deref(), &cmdline).then_some(HostRole::Vm)
            })?;
            counted_once(
                pid,
                role,
                &std::fs::read_to_string(folder.join("smaps_rollup")).ok()?,
            )
        })
        .collect()
}

/// [`HostMemory`] from `/proc`.
pub struct ProcHostMemory {
    /// Whether Android's kernel is a program of this host, in place of a VM.
    pub kernel: bool,
}

impl HostMemory for ProcHostMemory {
    fn processes(&self, user: &str, vm_id: Option<&str>) -> Vec<HostProcessMemory> {
        if self.kernel {
            return crate::users::uid_of(user)
                .and_then(Account::of_uid)
                .map(|account| kernel_processes(&account))
                .unwrap_or_default();
        }
        let mut found = Vec::new();
        if let Some(pid) = vm_id
            .and_then(|cid| cid.parse().ok())
            .and_then(crate::launcher::vm_process)
        {
            found.extend(process(pid, HostRole::Vm));
        }
        let Ok(uid) = crate::users::uid_of(user) else {
            return found;
        };
        found.extend(processes_of(uid).filter_map(|(pid, folder)| {
            let name = std::fs::read_to_string(folder.join("comm")).ok()?;
            process(pid, window_role(name.trim())?)
        }));
        found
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
        assert_eq!(window_role("dsa-compositor"), Some(HostRole::WindowManager));
        assert_eq!(window_role("dsa-gfx"), Some(HostRole::Renderer));
        assert_eq!(window_role("bash"), None);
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
    fn nfr1_a_page_that_guest_processes_share_is_counted_once() {
        // Two processes with 100 kB of their own and the same 300 kB of the guest's memory, and
        // the same 40 kB of a file.
        let rollup = "Rss: 440 kB\nPss: 270 kB\nPss_Anon: 100 kB\nPss_File: 20 kB\n\
                      Pss_Shmem: 150 kB\nPrivate_Clean: 0 kB\nPrivate_Dirty: 100 kB\n\
                      Swap: 9 kB\nSwapPss: 7 kB\n";
        let one = counted_once(7, HostRole::Vm, rollup).unwrap();
        assert_eq!((one.working_set_kb, one.section_kb), (440, 170));
        assert_eq!(
            (one.private_kb, one.private_working_set_kb),
            (107, Some(100))
        );
        assert_eq!(one.mapped_kb, 20);
        // Both together: 200 of their own, the 300 once, and the file apart from them.
        assert_eq!(2 * one.own_kb(), 200 + 300);
        assert_eq!(2 * one.mapped_kb, 40);
        // What the host did not let be read is no measurement.
        assert_eq!(counted_once(7, HostRole::Vm, ""), None);
    }

    #[test]
    fn nfr1_the_guests_processes_are_known_by_their_program() {
        let program = |path: &str| is_guests(Some(Path::new(path)), b"");
        assert!(program("/usr/lib/dsa/bin/dsa-kernel"));
        assert!(program("/usr/lib/dsa/bin/dsa-process"));
        assert!(program("/dsa-process (deleted)"));
        assert!(!program("/usr/bin/dsa-processor"));
        assert!(is_guests(None, b"dsx-container-first\0"));
        assert!(!is_guests(None, b"sh\0dsx-container-first\0"));
    }

    #[test]
    fn nfr1_this_process_is_measured() {
        let me = process(std::process::id(), HostRole::Vm).unwrap();
        assert!(me.working_set_kb > 0);
    }
}
