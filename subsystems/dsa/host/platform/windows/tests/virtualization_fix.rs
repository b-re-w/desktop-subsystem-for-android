//! Where `dsa virtualization fix` keeps its log. What it changes is tested in the shared core.
#![cfg(windows)]

use dsa_host_windows::paths::MachineRoot;
use dsa_host_windows::virtualization_fix::{log_file, LOG_FILE};

#[test]
fn fr1_the_helper_logs_beside_the_service() {
    let root = MachineRoot::at(r"D:\DSA data");
    assert_eq!(log_file(&root), root.logs().join(LOG_FILE));
    assert_eq!(LOG_FILE, "virtualization-fix.log");
}
