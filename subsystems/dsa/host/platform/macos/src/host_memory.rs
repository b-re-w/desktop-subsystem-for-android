//! The host's share of the user's Android on macOS.
//!
//! Android is its kernel's process (`dsa-kernel`) and a process for each of Android's own
//! (`dsa-process`), all the user's. They, the user's window manager (`dsa-wm`) and the graphics
//! renderer it starts (`dsa-gfx`) are found by name among the user's processes.
//!
//! These processes show each other a lot of the same memory: the kernel's memory is in the kernel's
//! process and in every process of the guest, and the renderer has the part it was lent. The host's
//! own number of a process (its footprint) has such a page in it once for each of them, so a sum
//! of footprints is far more than the Mac gives up. macOS says of each region of a process which
//! memory object it shows and from where, so what only one process shows is that
//! process's own, and what several show is counted once beside them.

use std::collections::HashMap;

use dsa_host_core::memory::breakdown::Shared;
use dsa_host_core::memory::{HostMemory, HostProcessMemory, HostRole};
use dsa_protocol::host_api::types::GuestProcess;

/// The program Android's kernel runs as.
pub const KERNEL_PROGRAM: &str = "dsa-kernel";
/// The program each of Android's processes runs as.
pub const GUEST_PROGRAM: &str = "dsa-process";

/// Every process of this user, by process ID.
fn own_processes() -> Vec<i32> {
    // SAFETY: a null buffer asks for the count.
    let count = unsafe { libc::proc_listallpids(std::ptr::null_mut(), 0) };
    if count <= 0 {
        return Vec::new();
    }
    let mut pids = vec![0i32; count as usize + 64];
    let bytes = (pids.len() * std::mem::size_of::<i32>()) as libc::c_int;
    // SAFETY: the buffer holds `bytes` bytes.
    let filled = unsafe { libc::proc_listallpids(pids.as_mut_ptr().cast(), bytes) };
    if filled <= 0 {
        return Vec::new();
    }
    pids.truncate(filled as usize);
    // SAFETY: no preconditions.
    let me = unsafe { libc::getuid() };
    pids.into_iter()
        .filter(|&pid| pid > 0 && process_uid(pid) == Some(me))
        .collect()
}

/// What a process of the user's session named `name` does for their Android: it is
/// Android's kernel or one of Android's processes, the window manager, or the graphics renderer it
/// starts.
pub fn role_of(name: &str) -> Option<HostRole> {
    match name {
        KERNEL_PROGRAM => Some(HostRole::Kernel),
        GUEST_PROGRAM => Some(HostRole::GuestProcess),
        "dsa-wm" => Some(HostRole::WindowManager),
        "dsa-gfx" => Some(HostRole::Renderer),
        _ => None,
    }
}

fn process_name(pid: i32) -> Option<String> {
    let mut name = [0u8; 256];
    // SAFETY: the buffer holds its length in bytes.
    let len = unsafe { libc::proc_name(pid, name.as_mut_ptr().cast(), name.len() as u32) };
    (len > 0).then(|| String::from_utf8_lossy(&name[..len as usize]).into_owned())
}

fn process_uid(pid: i32) -> Option<u32> {
    // SAFETY: zero is a valid proc_bsdinfo; proc_pidinfo fills it.
    let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
    let size = std::mem::size_of::<libc::proc_bsdinfo>() as libc::c_int;
    // SAFETY: the buffer holds one proc_bsdinfo.
    let got = unsafe {
        libc::proc_pidinfo(
            pid,
            libc::PROC_PIDTBSDINFO,
            0,
            (&mut info as *mut libc::proc_bsdinfo).cast(),
            size,
        )
    };
    (got == size).then_some(info.pbi_uid)
}

/// What a process holds: resident in RAM, and its own footprint (what Activity Monitor
/// shows as its memory), in KiB.
pub fn process_memory_kb(pid: i32) -> Option<(u64, u64)> {
    // SAFETY: zero is a valid rusage_info_v2; proc_pid_rusage fills it.
    let mut info: libc::rusage_info_v2 = unsafe { std::mem::zeroed() };
    // SAFETY: the flavour matches the structure passed.
    let result = unsafe {
        libc::proc_pid_rusage(
            pid,
            libc::RUSAGE_INFO_V2,
            (&mut info as *mut libc::rusage_info_v2).cast(),
        )
    };
    (result == 0).then_some((info.ri_resident_size / 1024, info.ri_phys_footprint / 1024))
}

/// A part of a memory object that a process shows, and how much of it is in RAM.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Region {
    /// The object, by a number that is the same in every process that shows it.
    pub object: u32,
    /// Where the part begins in the object, and its length, in bytes.
    pub offset: u64,
    pub length: u64,
    /// In RAM now, in KiB.
    pub resident_kb: u64,
    /// Of `resident_kb`, the clean pages of a file.
    pub file_kb: u64,
}

/// The parts of memory objects that were counted: for each object its ranges, in order and apart.
#[derive(Default)]
struct Counted(HashMap<u32, Vec<(u64, u64)>>);

impl Counted {
    /// Counts `region`, and returns how many of its bytes were not counted before.
    fn add(&mut self, region: &Region) -> u64 {
        let ranges = self.0.entry(region.object).or_default();
        let (mut from, mut to) = (region.offset, region.offset.saturating_add(region.length));
        // The ranges that touch it: it grows over them and takes their place.
        let first = ranges.partition_point(|&(_, end)| end < from);
        let last = first + ranges[first..].partition_point(|&(start, _)| start <= to);
        let known: u64 = (ranges[first..last].iter())
            .map(|&(start, end)| end.min(to).saturating_sub(start.max(from)))
            .sum();
        let new = (to - from).saturating_sub(known);
        if let (Some(&(start, _)), Some(&(_, end))) =
            (ranges[first..last].first(), ranges[first..last].last())
        {
            from = from.min(start);
            to = to.max(end);
        }
        ranges.splice(first..last, [(from, to)]);
        new
    }
}

/// The parts of memory objects that more than one of `processes` show.
fn shown_by_several(processes: &[Vec<Region>]) -> Counted {
    // Where a process begins and ceases to show an object, each process each part once.
    let mut edges = HashMap::<u32, Vec<(u64, i32)>>::new();
    for regions in processes {
        let mut own = Counted::default();
        for region in regions.iter().filter(|region| region.length > 0) {
            own.add(region);
        }
        for (object, ranges) in own.0 {
            let edges = edges.entry(object).or_default();
            edges.extend(ranges.iter().flat_map(|&(from, to)| [(from, 1), (to, -1)]));
        }
    }
    let mut several = Counted::default();
    for (object, mut edges) in edges {
        // One that ceases where another begins shares nothing with it.
        edges.sort_unstable();
        let (mut showing, mut from) = (0, 0);
        for (at, change) in edges {
            let before = showing;
            showing += change;
            if before < 2 && showing >= 2 {
                from = at;
            } else if before >= 2 && showing < 2 && at > from {
                several.0.entry(object).or_default().push((from, at));
            }
        }
    }
    several
}

impl Counted {
    /// How many of `region`'s bytes are among these.
    fn has(&self, region: &Region) -> u64 {
        let end = region.offset.saturating_add(region.length);
        (self.0.get(&region.object).into_iter().flatten())
            .map(|&(from, to)| to.min(end).saturating_sub(from.max(region.offset)))
            .sum()
    }
}

/// What a process has in RAM, in KiB.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct InRam {
    /// All of it, each page once.
    pub all_kb: u64,
    /// Of it, what no other process shows, without clean pages of files.
    pub alone_kb: u64,
}

/// What each of `processes` has in RAM, by the regions it shows, and what several of them show,
/// each part of an object once.
pub fn count_once(processes: &[Vec<Region>]) -> (Vec<InRam>, Shared) {
    let several = shown_by_several(processes);
    let mut counted = Counted::default();
    let (mut shared_kb, mut files_kb) = (0, 0);
    let each = (processes.iter())
        .map(|regions| {
            // A process that shows the same part twice has it once.
            let mut own = Counted::default();
            let mut has = InRam::default();
            for region in regions.iter().filter(|region| region.length > 0) {
                // macOS says how many of a region's pages are in RAM and not which, so a region
                // that is counted in part has the same share of them counted.
                let share = |kb: u64, bytes: u64| {
                    (u128::from(kb) * u128::from(bytes) / u128::from(region.length)) as u64
                };
                let memory_kb = region.resident_kb.saturating_sub(region.file_kb);
                let shown = own.add(region);
                let first = counted.add(region);
                has.all_kb += share(region.resident_kb, shown);
                files_kb += share(region.file_kb, first);
                // What several show is counted at the first of them, and in none of them.
                let others = several.has(region);
                let alone = shown.min(region.length.saturating_sub(others));
                has.alone_kb += share(memory_kb, alone);
                shared_kb += share(memory_kb, first.saturating_sub(alone));
            }
            has
        })
        .collect();
    let shared = Shared {
        kb: Some(shared_kb),
        files_kb,
    };
    (each, shared)
}

/// `PROC_PIDREGIONPATHINFO`: the region of a process at an address or after it, and its file.
const PROC_PIDREGIONPATHINFO: libc::c_int = 8;

/// `struct proc_regionwithpathinfo` of macOS' `sys/proc_info.h`, which libc does not have.
#[repr(C)]
#[allow(dead_code)] // The layout is macOS'; only some of it is read.
struct RegionInfo {
    protection: u32,
    max_protection: u32,
    inheritance: u32,
    flags: u32,
    offset: u64,
    behavior: u32,
    user_wired_count: u32,
    user_tag: u32,
    pages_resident: u32,
    pages_shared_now_private: u32,
    pages_swapped_out: u32,
    pages_dirtied: u32,
    ref_count: u32,
    shadow_depth: u32,
    share_mode: u32,
    private_pages_resident: u32,
    shared_pages_resident: u32,
    object_id: u32,
    depth: u32,
    address: u64,
    size: u64,
    file: libc::vnode_info_path,
}

/// The regions of the process `pid` that show memory, as macOS lists them. A process of the same
/// user may ask. The code macOS' own libraries share with every program is a map of its own that
/// is not in the list: no process of Android's holds it.
fn regions(pid: i32) -> Vec<Region> {
    // SAFETY: a plain query.
    let page_kb = unsafe { libc::sysconf(libc::_SC_PAGESIZE) } as u64 / 1024;
    let size = std::mem::size_of::<RegionInfo>() as libc::c_int;
    let mut found = Vec::new();
    let mut address = 0u64;
    loop {
        // SAFETY: zero is a valid RegionInfo; proc_pidinfo fills it.
        let mut info: RegionInfo = unsafe { std::mem::zeroed() };
        // SAFETY: the buffer holds one RegionInfo.
        let got = unsafe {
            libc::proc_pidinfo(
                pid,
                PROC_PIDREGIONPATHINFO,
                address,
                (&mut info as *mut RegionInfo).cast(),
                size,
            )
        };
        if got != size {
            // No region from here on, or the process ended.
            return found;
        }
        let resident = u64::from(info.pages_resident) * page_kb;
        let written = info.pages_shared_now_private.max(info.pages_dirtied);
        let of_file = info.file.vip_vi.vi_stat.vst_ino != 0;
        if info.object_id != 0 && resident > 0 {
            found.push(Region {
                object: info.object_id,
                offset: info.offset,
                length: info.size,
                resident_kb: resident,
                file_kb: if of_file {
                    resident.saturating_sub(u64::from(written) * page_kb)
                } else {
                    0
                },
            });
        }
        let Some(next) = (info.address.checked_add(info.size)).filter(|n| *n > address) else {
            return found;
        };
        address = next;
    }
}

/// The host memory of this agent's user: their Android's processes.
pub struct MacHostMemory;

impl HostMemory for MacHostMemory {
    fn measure(
        &self,
        _user: &str,
        _vm_id: Option<&str>,
    ) -> (Vec<HostProcessMemory>, Option<Shared>) {
        // The agent runs as the user, so all of the user's Android is among its processes.
        let mut running: Vec<(HostRole, i32)> = (own_processes().into_iter())
            .filter_map(|pid| Some((role_of(&process_name(pid)?)?, pid)))
            .collect();
        running.sort_by_key(|&(role, pid)| (role.rank(), pid));
        let shown: Vec<Vec<Region>> = running.iter().map(|&(_, pid)| regions(pid)).collect();
        let (each, shared) = count_once(&shown);
        let processes = (running.iter().zip(each))
            .filter_map(|(&(role, pid), has)| {
                let (_, footprint) = process_memory_kb(pid)?;
                Some(HostProcessMemory {
                    role,
                    pid: pid as u32,
                    working_set_kb: has.all_kb,
                    private_kb: footprint,
                    private_working_set_kb: Some(has.alone_kb),
                    elsewhere: None,
                })
            })
            .collect();
        (processes, Some(shared))
    }

    /// The kernel's process numbers Android's processes as macOS does: it starts each itself, and
    /// macOS has one numbering for all.
    fn number_as_host(&self, _: &[HostProcessMemory], _: &mut Vec<GuestProcess>) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nfr1_the_kernel_and_androids_processes_are_the_guests_memory() {
        assert_eq!(role_of("dsa-kernel"), Some(HostRole::Kernel));
        assert_eq!(role_of("dsa-process"), Some(HostRole::GuestProcess));
    }

    fn region(object: u32, offset: u64, length: u64, resident_kb: u64) -> Region {
        Region {
            object,
            offset,
            length,
            resident_kb,
            file_kb: 0,
        }
    }

    #[test]
    fn nfr1_memory_that_processes_share_is_counted_once() {
        const MIB: u64 = 1 << 20;
        // The kernel shows its memory in two pieces, one of them twice, and has memory of its own.
        let kernel = vec![
            region(1, 0, 4 * MIB, 4096),
            region(1, 4 * MIB, 4 * MIB, 1024),
            region(1, 0, 4 * MIB, 4096),
            region(2, 0, MIB, 512),
        ];
        // An app shows a part across both pieces, and has memory of its own.
        let app = vec![region(1, 3 * MIB, 2 * MIB, 1280), region(3, 0, MIB, 256)];
        // The renderer has a file the app has not, and half of a part nobody else shows.
        let renderer = vec![
            Region {
                file_kb: 64,
                ..region(4, 0, MIB, 64)
            },
            region(3, 0, 2 * MIB, 512),
        ];
        let (has, shared) = count_once(&[kernel, app, renderer]);
        let in_ram = |all_kb, alone_kb| InRam { all_kb, alone_kb };
        // The app shares 1 MiB of each piece of the kernel's, and all of its own with the renderer.
        assert_eq!(has[0], in_ram(4096 + 1024 + 512, 3072 + 768 + 512));
        assert_eq!(has[1], in_ram(1280 + 256, 0));
        assert_eq!(has[2], in_ram(64 + 512, 256));
        let once = Shared {
            kb: Some(1024 + 256 + 256),
            files_kb: 64,
        };
        assert_eq!(shared, once);
    }

    #[test]
    fn nfr1_a_file_two_processes_show_is_one_files_pages() {
        let code = Region {
            file_kb: 100,
            ..region(7, 0, 1 << 20, 100)
        };
        let (has, shared) = count_once(&[vec![code], vec![code]]);
        assert_eq!((has[0].alone_kb, has[1].alone_kb), (0, 0));
        assert_eq!((shared.kb, shared.files_kb), (Some(0), 100));
    }

    /// Two views of one piece of shared memory are one object to macOS, at the same place.
    #[test]
    fn nfr1_macos_names_shared_memory_the_same_wherever_it_is_shown() {
        const LENGTH: usize = 1 << 20;
        let me = std::process::id() as i32;
        let before = count_once(&[regions(me)]).0[0].all_kb;
        assert!(before > 0, "macOS listed none of this process's memory");
        let name = std::ffi::CString::new(format!("/dsa-count-{me}")).unwrap();
        // SAFETY: plain calls on a shared memory object this test makes; the views are written
        // inside their length and unmapped at the end of the process.
        let views = unsafe {
            let object = libc::shm_open(name.as_ptr(), libc::O_RDWR | libc::O_CREAT, 0o600);
            assert!(object >= 0, "{}", std::io::Error::last_os_error());
            libc::shm_unlink(name.as_ptr());
            assert_eq!(libc::ftruncate(object, LENGTH as libc::off_t), 0);
            [0, 1].map(|_| {
                let view = libc::mmap(
                    std::ptr::null_mut(),
                    LENGTH,
                    libc::PROT_READ | libc::PROT_WRITE,
                    libc::MAP_SHARED,
                    object,
                    0,
                );
                assert_ne!(view, libc::MAP_FAILED);
                view.cast::<u8>().write_bytes(1, LENGTH);
                view as u64
            })
        };
        let regions = regions(me);
        // Only the pages the test wrote are asked of: other threads' memory comes and goes.
        let object = |resident: u64| {
            let mut objects = HashMap::<u32, usize>::new();
            for region in regions.iter().filter(|r| r.resident_kb == resident) {
                *objects.entry(region.object).or_default() += 1;
            }
            objects.values().any(|count| *count == views.len())
        };
        assert!(
            object(LENGTH as u64 / 1024),
            "the two views are not one object"
        );
    }

    #[test]
    fn nfr5_the_renderers_memory_shows_under_its_own_process() {
        assert_eq!(role_of("dsa-gfx"), Some(HostRole::Renderer));
        assert_eq!(role_of("dsa-wm"), Some(HostRole::WindowManager));
        assert_eq!(role_of("Finder"), None);
    }
}
