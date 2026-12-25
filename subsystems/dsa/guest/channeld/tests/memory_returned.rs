//! The guest keeps no memory policy of its own. Its programs' memory is the host's own, which
//! the host compresses and pages out itself, and its files are in the host's cache, which the
//! host trims by its own rule. So the daemon starts no reclaim, no pageout and no zram writeback,
//! and watches neither the guest's memory nor its apps' for the host.

/// The daemon's source with its line ends as git stores them. A Windows checkout
/// (`core.autocrlf`) ends every line with CR LF, and the searches below look for whole lines.
fn daemon() -> String {
    include_str!("../src/main.rs").replace("\r\n", "\n")
}

#[test]
fn nfr2_the_daemon_starts_no_reclaim_pageout_or_zram_writeback() {
    let daemon = daemon();
    for gone in [
        "reclaim_idle_memory",
        "page_out_after_wakes",
        "write_back_cold_zram",
        "vendor.dsa.memory.reclaim",
        "vendor.dsa.memory.writeback",
        "zram",
        "MADV_PAGEOUT",
        "/proc/pressure",
        "/sys/fs/cgroup",
    ] {
        assert!(
            !daemon.contains(gone),
            "the daemon must keep no memory policy of its own, but it names {gone}"
        );
    }
}
