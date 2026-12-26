//! The host's own function for the time in a guest process on Linux: `clock_gettime` of the vDSO
//! that the host's kernel puts into every process.
//!
//! The guest's code reads the host's clocks as its own here, so it can read them where every
//! program of the host does, without a call. The host's kernel put the function somewhere among
//! the process's addresses; the process moves it, with the pages it reads, to the end of the
//! host's own pages of the process ([`crate::layout`]). The function finds those pages by their
//! distance from itself, so all of them move together. It is then as far before the end of the
//! host's pages in every process, and the guest's kernel tells its programs how far.
//!
//! What it reads and how it is called is the host's own: the same bytes every program of the
//! host has. It is outside what the process's trap takes for the host's code, so a call to the
//! host's kernel it makes itself is judged as one of the guest's.

use crate::layout::CLOCK;
use std::ops::Range;

/// The function's name in the vDSO of the processor this is built for.
#[cfg(target_arch = "x86_64")]
const NAME: &[u8] = b"__vdso_clock_gettime";
#[cfg(target_arch = "aarch64")]
const NAME: &[u8] = b"__kernel_clock_gettime";

/// Where the vDSO and the pages it reads are in this process.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct HostClock {
    /// Each run of pages the host's kernel mapped, side by side, the vDSO last.
    pub maps: Vec<Range<u64>>,
    /// Where the function is.
    function: u64,
}

impl HostClock {
    /// `None` when the host has no such function, or its pages cannot be moved: a kernel may
    /// seal them (`CONFIG_MSEAL_SYSTEM_MAPPINGS`). Every process of the host is alike in that.
    pub(crate) fn find() -> Option<Self> {
        let maps = std::fs::read_to_string("/proc/self/smaps").ok()?;
        let maps = pages(&maps)?;
        let vdso = maps.last()?.clone();
        // SAFETY: the host's kernel keeps these pages, readable, for as long as the process does
        // not move them, and no guest process is told of them before this returned.
        let image = unsafe {
            std::slice::from_raw_parts(vdso.start as *const u8, (vdso.end - vdso.start) as usize)
        };
        let function = vdso.start + symbol(image, NAME)?;
        Some(HostClock { maps, function })
    }

    /// How far before the end of the pages the function is.
    pub(crate) fn before_end(&self) -> u64 {
        self.maps.last().map_or(0, |vdso| vdso.end) - self.function
    }
}

/// The runs of pages from the first the vDSO reads (`[vvar]` and those after it) to the vDSO
/// itself, out of `/proc/<pid>/smaps`. `None` when they are not side by side, take more room than
/// there is for them, or one is sealed.
fn pages(smaps: &str) -> Option<Vec<Range<u64>>> {
    let mut found: Vec<Range<u64>> = Vec::new();
    // Whether the lines that follow are of one of them.
    let mut of_one = false;
    let mut over = false;
    for line in smaps.lines() {
        let mut words = line.split_ascii_whitespace();
        let first = words.next()?;
        if let Some((from, to)) = first.split_once('-') {
            let range = u64::from_str_radix(from, 16).ok()?..u64::from_str_radix(to, 16).ok()?;
            let name = words.nth(4).unwrap_or("");
            of_one = !over && (name.starts_with("[vvar") || name == "[vdso]");
            if of_one {
                if found.last().is_some_and(|last| last.end != range.start) {
                    return None;
                }
                found.push(range);
                over = name == "[vdso]";
            }
        } else if of_one && first == "VmFlags:" && words.any(|flag| flag == "sl") {
            return None;
        }
    }
    let len = found.last()?.end - found.first()?.start;
    (over && len <= CLOCK).then_some(found)
}

/// Where the function `name` is in the shared library `image`, which begins at its address 0.
fn symbol(image: &[u8], name: &[u8]) -> Option<u64> {
    let word = |at: u64, len: usize| -> Option<u64> {
        let at = usize::try_from(at).ok()?;
        let mut value = [0u8; 8];
        value[..len].copy_from_slice(image.get(at..at.checked_add(len)?)?);
        Some(u64::from_le_bytes(value))
    };
    if image.get(..6)? != b"\x7fELF\x02\x01" {
        return None;
    }
    // The section of its dynamic symbols (SHT_DYNSYM), and the names its header links to.
    let (sections, size, count) = (word(40, 8)?, word(58, 2)?, word(60, 2)?);
    let mut headers = (0..count).map(|index| sections + index * size);
    let table = headers.find(|&at| word(at + 4, 4) == Some(11))?;
    let names = word(sections + word(table + 40, 4)? * size + 24, 8)?;
    let (from, len) = (word(table + 24, 8)?, word(table + 32, 8)?);
    (0..len / 24).map(|index| from + index * 24).find_map(|at| {
        let from = usize::try_from(names + word(at, 4)?).ok()?;
        let found = image.get(from..)?;
        (found.starts_with(name) && found.get(name.len()) == Some(&0))
            .then(|| word(at + 8, 8))
            .flatten()
            .filter(|&value| value != 0)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const SMAPS: &str = "\
7f0000000000-7f0000004000 r--p 00000000 00:00 0                          [vvar]
Size:                 16 kB
VmFlags: rd mr pf io de dd
7f0000004000-7f0000006000 r--p 00000000 00:00 0                          [vvar_vclock]
VmFlags: rd mr pf io de dd
7f0000006000-7f0000008000 r-xp 00000000 00:00 0                          [vdso]
VmFlags: rd ex mr mw me de
7ffff0000000-7ffff0021000 rw-p 00000000 00:00 0                          [stack]
VmFlags: rd wr mr mw me gd ac
";

    #[test]
    fn fr49_the_pages_of_the_hosts_time_are_found_together() {
        assert_eq!(
            pages(SMAPS),
            Some(vec![
                0x7f00_0000_0000..0x7f00_0000_4000,
                0x7f00_0000_4000..0x7f00_0000_6000,
                0x7f00_0000_6000..0x7f00_0000_8000,
            ])
        );
        assert_eq!(
            pages(&SMAPS.replace("ex mr mw me de", "ex mr mw me de sl")),
            None
        );
        assert_eq!(
            pages(&SMAPS.replace("7f0000006000-", "7f0000007000-")),
            None
        );
        assert_eq!(pages(&SMAPS.replace("[vdso]", "")), None);
    }

    #[test]
    fn fr49_the_hosts_function_gives_the_time_a_call_gives() {
        let Some(clock) = HostClock::find() else {
            eprintln!("skipped: this host's own function for the time cannot be moved");
            return;
        };
        assert!(clock.before_end() <= clock.maps.last().unwrap().end - clock.maps[0].start);
        type Gettime = extern "C" fn(libc::clockid_t, *mut libc::timespec) -> libc::c_int;
        // SAFETY: the vDSO's function has this signature.
        let function: Gettime = unsafe { std::mem::transmute(clock.function as usize) };
        let mut time = [libc::timespec {
            tv_sec: 0,
            tv_nsec: 0,
        }; 3];
        // SAFETY: the calls fill the structures they are given.
        unsafe {
            libc::syscall(libc::SYS_clock_gettime, libc::CLOCK_MONOTONIC, &mut time[0]);
            assert_eq!(function(libc::CLOCK_MONOTONIC, &mut time[1]), 0);
            libc::syscall(libc::SYS_clock_gettime, libc::CLOCK_MONOTONIC, &mut time[2]);
        }
        let [before, inside, after] = time.map(|time| (time.tv_sec, time.tv_nsec));
        assert!(before <= inside && inside <= after);
    }
}
