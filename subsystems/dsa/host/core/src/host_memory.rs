//! The memory the computer is installed with, which the host tells Android at each start.
//!
//! Android's kernel is a program of the host, so `/proc/meminfo`, `sysinfo()` and
//! `ActivityManager.MemoryInfo.totalMem` say the computer's own memory by themselves, to every
//! app and to Android alike. `MemoryInfo.advertisedMem`, the figure a device is sold with, is the
//! one the kernel cannot say: Android takes it from `ro.boot.ddr_size`, or else rounds the total
//! up to the next power of two in decimal units, which turns a computer of 32 GB (33.8 GB of
//! memory) into one of 64 GB. Google Play uploads it next to the total.

/// The bootconfig key Android reads the memory of the device from, as `ro.boot.ddr_size`.
pub const DDR_SIZE_KEY: &str = "androidboot.ddr_size";

/// The bootconfig line that names the memory the computer is installed with, `installed_kb`: in
/// whole GiB, the way memory is sold, since what an operating system can use of it is a little
/// less (the firmware and the graphics hardware keep some). Android counts the unit in decimal,
/// as it does for a phone. Nothing when the host could not read it (`None`, or 0): Android then
/// rounds the total itself.
pub fn bootconfig(installed_kb: Option<u64>) -> String {
    const GIB_KB: u64 = 1024 * 1024;
    match installed_kb {
        Some(kb) if kb > 0 => {
            let gib = (kb.saturating_add(GIB_KB / 2) / GIB_KB).max(1);
            format!("{DDR_SIZE_KEY} = \"{gib}GB\"\n")
        }
        _ => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GIB_KB: u64 = 1024 * 1024;

    #[test]
    fn fr32_the_bootconfig_names_the_memory_the_computer_is_sold_with() {
        assert_eq!(
            bootconfig(Some(32 * GIB_KB)),
            "androidboot.ddr_size = \"32GB\"\n"
        );
        // 31.5 GiB, what Windows can use of 32.
        assert_eq!(
            bootconfig(Some(33_043_084)),
            "androidboot.ddr_size = \"32GB\"\n"
        );
        // Not a power of two, which Android would round up to 64.
        assert_eq!(
            bootconfig(Some(48 * GIB_KB)),
            "androidboot.ddr_size = \"48GB\"\n"
        );
        assert_eq!(bootconfig(Some(1)), "androidboot.ddr_size = \"1GB\"\n");
    }

    #[test]
    fn fr32_a_size_the_host_cannot_read_is_left_out() {
        assert_eq!(bootconfig(None), "");
        assert_eq!(bootconfig(Some(0)), "");
    }
}
