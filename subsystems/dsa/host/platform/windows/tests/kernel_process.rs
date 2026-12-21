//! Android's kernel as a program of this host, started and followed by the session's launcher.
//!
//! The program here is this test itself, which does not know the kernel's arguments: it says so
//! and ends, as a kernel does that cannot start.
#![cfg(windows)]

use std::sync::mpsc;
use std::time::Duration;

use dsa_host_core::session::{GuestExit, GuestLauncher};
use dsa_host_windows::guest_address::GuestAddress;
use dsa_host_windows::host_config::{HostConfig, KernelProcess};
use dsa_host_windows::kernel_process::{KernelBoot, KernelFolder, KernelLauncher};
use dsa_protocol::auth::BootSecret;

#[test]
fn nfr5_a_kernel_that_ends_is_told_with_what_it_printed() {
    let folder = std::env::temp_dir().join(format!("dsa-kernel-process-{}", std::process::id()));
    let (disks, boots) = (folder.join("disks"), folder.join("boots"));
    std::fs::create_dir_all(&disks).unwrap();
    std::fs::write(folder.join("vmlinux"), "kernel").unwrap();
    std::fs::write(folder.join("initrd"), "first files").unwrap();
    let mut config: HostConfig = serde_json::from_value(serde_json::json!({
        "kernel": folder.join("vmlinux"),
        "initrd": folder.join("initrd"),
        "data_dir": &folder,
        "memory_mb": 1024,
    }))
    .unwrap();
    config.pipe_name = "dsa.test.kernel.process".into();
    let vm = config.user_vm("S-1-5-21-1-2-3-1001").unwrap().config;
    let console = folder.join("console.log");
    let mut launcher = KernelLauncher::new(
        "test",
        &dsa_host_windows::pipe::current_user_sid().unwrap(),
        &KernelProcess {
            program: std::env::current_exe().unwrap(),
        },
        console.clone(),
        boots.clone(),
        Box::new(move || {
            Ok(KernelBoot {
                guest: vm.clone(),
                folders: vec![KernelFolder {
                    name: "user",
                    path: disks.clone(),
                    writable: true,
                }],
                bootconfig: String::new(),
                properties: None,
            })
        }),
        Box::new(|_| String::new()),
    );
    let guest = launcher.vm_id_slot();
    let mut addresses = Vec::new();
    for _ in 0..2 {
        launcher.start(&BootSecret::generate().unwrap()).unwrap();
        let address = guest.get().expect("whoever listens is told where it is");
        assert!(matches!(address, GuestAddress::Kernel(..)));
        assert_eq!(launcher.vm_id(), Some(address.to_string()));
        addresses.push(address);
        let (tell, told) = mpsc::channel();
        assert!(launcher.notify_exit(GuestExit::new(move || tell.send(()).unwrap())));
        told.recv_timeout(Duration::from_secs(30)).unwrap();
        assert!(launcher.exited().unwrap().contains("ended by itself"));
        launcher.stop(Duration::from_secs(10)).unwrap();
        assert_eq!(guest.get(), None);
        assert_eq!(launcher.exited(), None);
        let said = launcher.diagnostics().unwrap();
        assert!(said.contains("Unrecognized option"), "{said}");
        // Nothing of the boot's secret stays.
        assert_eq!(std::fs::read_dir(&boots).unwrap().count(), 0);
    }
    assert_ne!(addresses[0], addresses[1]);
    let console = std::fs::read_to_string(console).unwrap();
    assert!(console.contains("maxcpus="), "{console}");
    std::fs::remove_dir_all(&folder).unwrap();
}
