//! What a Linux computer says about itself, from `/proc`.

use super::HostFacts;

/// The memory the computer has and the memory available, in KiB, from `/proc/meminfo`'s
/// text.
pub fn parse_meminfo(text: &str) -> Option<(u64, u64)> {
    let field = |name: &str| {
        text.lines()
            .find_map(|line| line.strip_prefix(name))
            .and_then(|rest| rest.trim().trim_end_matches("kB").trim().parse().ok())
    };
    Some((field("MemTotal:")?, field("MemAvailable:")?))
}

/// What Linux holds for this process: its mappings, the memory of its page tables, and its own.
pub fn held_for_this_process() -> String {
    let (maps, status) = match (
        std::fs::read("/proc/self/maps"),
        std::fs::read_to_string("/proc/self/status"),
    ) {
        (Ok(maps), Ok(status)) => (maps, status),
        (Err(why), _) | (_, Err(why)) => return format!("Linux does not say: {why}"),
    };
    let of = |name: &str| {
        (status.lines())
            .find_map(|line| line.strip_prefix(name))
            .map_or("unknown", str::trim)
    };
    format!(
        "{} mappings, page tables {}, in memory {}",
        maps.iter().filter(|&&byte| byte == b'\n').count(),
        of("VmPTE:"),
        of("VmRSS:"),
    )
}

/// What this computer says about itself, from `/proc`.
pub struct ProcFacts;

impl HostFacts for ProcFacts {
    fn physical_memory_kb(&self) -> Option<u64> {
        let text = std::fs::read_to_string("/proc/meminfo").ok()?;
        parse_meminfo(&text).map(|(total_kb, _)| total_kb)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nfr2_meminfo_gives_the_total_and_the_available_memory() {
        let text = "MemTotal:       16314280 kB\nMemFree:  1 kB\nMemAvailable:    8123456 kB\n";
        assert_eq!(parse_meminfo(text), Some((16_314_280, 8_123_456)));
        assert_eq!(parse_meminfo("MemTotal: 1 kB\n"), None);
    }
}
