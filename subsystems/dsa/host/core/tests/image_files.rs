//! Reading an image folder: the same rules for every host, with each host's data.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use dsa_host_core::image_files::{read_image, GuestArch, ImageRules};

/// The rules a host that reads the published format passes.
fn published(extra: &str) -> ImageRules<'_> {
    ImageRules {
        kernel: Path::new("/host/kernel"),
        disk_extensions: &["vhdx"],
        arch: Some(GuestArch::HOST),
        extra_cmdline: extra,
    }
}

/// The rules of a host that runs `arch` and prefers a raw disk.
fn raw(arch: GuestArch) -> ImageRules<'static> {
    ImageRules {
        disk_extensions: &["img", "vhdx"],
        arch: Some(arch),
        ..published("")
    }
}

fn folder(name: &str, manifest: Option<&str>, files: &[&str]) -> PathBuf {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!(
        "image-files-{name}-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    if let Some(manifest) = manifest {
        std::fs::write(dir.join("image.json"), manifest).unwrap();
    }
    for file in files {
        std::fs::write(dir.join(file), b"").unwrap();
    }
    dir
}

#[test]
fn d9_a_start_takes_the_images_system_disk_initrd_and_words() {
    let dir = folder(
        "listed",
        Some(
            r#"{"version": "17.0.0-1", "kernel_cmdline": "init=/init androidboot.fstab_suffix=dsa",
                "files": {"system.vhdx": {}, "data.vhdx": {}}}"#,
        ),
        &[],
    );
    let files = read_image(&dir, &published("")).unwrap();
    // Named from the list, before either is extracted.
    assert_eq!(files.system_disk, dir.join("system.vhdx"));
    assert_eq!(files.initrd, Some(dir.join("initrd.img")));
    assert_eq!(
        files.kernel_cmdline,
        "init=/init androidboot.fstab_suffix=dsa"
    );
    // The words of the host's configuration follow the image's.
    let files = read_image(&dir, &published("androidboot.dsa.x=1")).unwrap();
    assert_eq!(
        files.kernel_cmdline,
        "init=/init androidboot.fstab_suffix=dsa androidboot.dsa.x=1"
    );
}

#[test]
fn d9_the_kernel_is_the_hosts_own_whatever_the_image_holds() {
    let dir = folder(
        "kernel",
        Some(r#"{"files": {"system.vhdx": {}}}"#),
        &["bzImage", "Image", "vmlinux"],
    );
    let files = read_image(&dir, &published("")).unwrap();
    assert_eq!(files.kernel, Path::new("/host/kernel"));
}

#[test]
fn d9_raw_disks_are_preferred_when_rules_say_so() {
    let manifest = Some(r#"{"version": "16.0.0-1", "files": {"system.vhdx": {}}}"#);
    let dir = folder("raw", manifest, &["system.img", "system.vhdx"]);
    let files = read_image(&dir, &raw(GuestArch::HOST)).unwrap();
    assert_eq!(files.system_disk, dir.join("system.img"));
    // A host that reads VHDX only takes the published disk.
    let files = read_image(&dir, &published("")).unwrap();
    assert_eq!(files.system_disk, dir.join("system.vhdx"));
    // With no raw one there, the published one is it.
    let dir = folder("raw-missing", manifest, &[]);
    let files = read_image(&dir, &raw(GuestArch::HOST)).unwrap();
    assert_eq!(files.system_disk, dir.join("system.vhdx"));
}

#[test]
fn d9_wrong_arch_image_is_refused() {
    let dir = folder(
        "arch",
        Some(r#"{"arch": "arm64", "files": {"system.vhdx": {}}}"#),
        &[],
    );
    let why = read_image(&dir, &raw(GuestArch::X86_64)).unwrap_err();
    assert!(
        why.contains("is for arm64") && why.contains("runs x86_64 guests only"),
        "{why}"
    );
    // An image naming no architecture is taken as it is, and `aarch64` names arm64.
    let dir = folder("no-arch", Some(r#"{"files": {"system.vhdx": {}}}"#), &[]);
    assert!(read_image(&dir, &raw(GuestArch::Arm64)).is_ok());
    let dir = folder("aarch64", Some(r#"{"arch": "aarch64"}"#), &[]);
    assert!(read_image(&dir, &raw(GuestArch::Arm64)).is_ok());
    let dir = folder("riscv", Some(r#"{"arch": "riscv64"}"#), &[]);
    assert!(read_image(&dir, &raw(GuestArch::Arm64)).is_err());
}

#[test]
fn d9_the_arch_is_not_checked_when_the_rules_name_none() {
    let dir = folder("unchecked", Some(r#"{"arch": "riscv64"}"#), &[]);
    let mut rules = published("");
    rules.arch = None;
    assert!(read_image(&dir, &rules).is_ok());
}

#[test]
fn d9_image_without_manifest_falls_back_to_system_vhdx() {
    let dir = folder("legacy", None, &[]);
    let files = read_image(&dir, &published("console=hvc0")).unwrap();
    assert_eq!(files.system_disk, dir.join("system.vhdx"));
    assert_eq!(files.initrd, None);
    assert_eq!(files.kernel_cmdline, "console=hvc0");
}

#[test]
fn d9_a_manifest_that_is_not_json_is_refused() {
    let dir = folder("broken", Some("{ not json"), &[]);
    let why = read_image(&dir, &published("")).unwrap_err();
    assert!(
        why.contains("image.json") && why.contains("not valid"),
        "{why}"
    );
}
