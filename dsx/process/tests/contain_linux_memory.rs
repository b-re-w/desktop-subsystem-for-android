//! The container's folder for the kernel's memory on Linux: there with a device whose driver uses
//! programs' memory by its address, and only then.
#![cfg(target_os = "linux")]

use dsx_memory::{Pool, PAGE, VIEW};
use dsx_process::contain::{Container, KERNEL_MEMORY};
use std::path::Path;

/// Set for the run of the test that is inside the container.
const INSIDE: &str = "DSX_TEST_INSIDE_WITH_A_DEVICE";
/// A device every host has, which the container does not show by itself.
const DEVICE: &str = "/dev/tty";

/// The run of the test `name` in a container that was let into `device`.
fn run(name: &str, device: Option<&str>) {
    let container = Container::open("dsx-test-memory").unwrap();
    if let Some(device) = device {
        container.admit_writing(Path::new(device)).unwrap();
    }
    let run = container
        .start(
            &std::env::current_exe().unwrap(),
            &[name, "--exact", "--nocapture", "--test-threads=1"],
        )
        .unwrap_or_else(|why| panic!("the container did not start: {why}"));
    assert_eq!(run.wait().unwrap(), 0, "the run inside failed");
}

#[test]
fn lfr8_the_kernels_memory_is_page_by_page_where_a_device_uses_it() {
    if std::env::var_os(INSIDE).is_none() {
        std::env::set_var(INSIDE, "1");
        // Each of its runs says by its device which it is.
        run(
            "lfr8_the_kernels_memory_is_page_by_page_where_a_device_uses_it",
            Some(DEVICE),
        );
        return run(
            "lfr8_the_kernels_memory_is_page_by_page_where_a_device_uses_it",
            None,
        );
    }
    let folder = Path::new(KERNEL_MEMORY);
    if !Path::new(DEVICE).exists() {
        assert!(!folder.exists(), "a folder nobody uses was made");
        return;
    }
    // More than any host has: the folder has no limit of its own.
    let len = 1 << 40;
    let pool = Pool::for_kernel_in(len, 0, VIEW, folder).unwrap();
    pool.write(len - PAGE, &[7; PAGE as usize]).unwrap();
    let mounts = std::fs::read_to_string("/proc/self/mounts").unwrap();
    let mount = (mounts.lines())
        .find(|line| line.split(' ').nth(1) == Some(KERNEL_MEMORY))
        .expect("the folder is a file system of its own");
    assert!(mount.contains(" tmpfs "), "{mount}");
    assert!(!mount.contains("noexec"), "code of the guest's runs in it");
    assert!(!mount.contains("huge="), "it has large pages: {mount}");
}
