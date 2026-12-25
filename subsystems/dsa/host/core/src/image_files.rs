//! What a start reads from an image folder: the initrd, the kernel command line and the system
//! disk, from the folder's `image.json` and the files beside it.
//!
//! Every host reads an image the same way. What differs is data a host passes in
//! ([`ImageRules`]): its own kernel, the disk formats it can read and in which order it prefers
//! them, the guest architecture it runs, and the words its own configuration adds to the command
//! line.

use std::path::{Path, PathBuf};

/// The architecture of the guest, which is its host's own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GuestArch {
    Arm64,
    X86_64,
}

impl GuestArch {
    /// The architecture this host was built for.
    pub const HOST: GuestArch = if cfg!(target_arch = "aarch64") {
        GuestArch::Arm64
    } else {
        GuestArch::X86_64
    };

    /// The name this architecture has in an image's `image.json` and in messages.
    pub fn name(self) -> &'static str {
        match self {
            GuestArch::Arm64 => "arm64",
            GuestArch::X86_64 => "x86_64",
        }
    }

    /// The architecture an image's `image.json` names.
    pub fn of_manifest(arch: &str) -> Option<GuestArch> {
        match arch {
            "arm64" | "aarch64" => Some(GuestArch::Arm64),
            "x86_64" => Some(GuestArch::X86_64),
            _ => None,
        }
    }
}

/// What a start takes from one image.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageFiles {
    /// The host's own kernel, as the rules name it.
    pub kernel: PathBuf,
    pub initrd: Option<PathBuf>,
    pub kernel_cmdline: String,
    /// The read-only system disk, which the host's copy is made from.
    pub system_disk: PathBuf,
}

/// What a host decides about reading an image.
#[derive(Debug, Clone, Copy)]
pub struct ImageRules<'a> {
    /// The kernel the host runs, which is its own. One in an image is a VM's, for the versions
    /// of DSA that ran Android in a VM, and is never run.
    pub kernel: &'a Path,
    /// The disk formats (file extensions) the host reads, most preferred first. The last
    /// is the published format, which names a disk that is not there yet.
    pub disk_extensions: &'a [&'a str],
    /// The guest architecture the host runs. An image whose `image.json` names another is
    /// refused before anything boots.
    pub arch: Option<GuestArch>,
    /// Words that follow the image's own kernel command line.
    pub extra_cmdline: &'a str,
}

/// [`ImageRules`] that a host keeps for its whole run.
#[derive(Debug, Clone)]
pub struct ImageRulesOwned {
    pub kernel: PathBuf,
    pub disk_extensions: Vec<String>,
    pub arch: Option<GuestArch>,
    pub extra_cmdline: String,
}

impl ImageRulesOwned {
    /// Reads the image in `dir` by these rules ([`read_image`]).
    pub fn read(&self, dir: &Path) -> Result<ImageFiles, String> {
        let disk_extensions: Vec<&str> = self.disk_extensions.iter().map(String::as_str).collect();
        read_image(
            dir,
            &ImageRules {
                kernel: &self.kernel,
                disk_extensions: &disk_extensions,
                arch: self.arch,
                extra_cmdline: &self.extra_cmdline,
            },
        )
    }
}

/// Reads the image in `dir`.
///
/// An image made from the published builds carries `image.json`, `initrd.img` and a `system`
/// disk; its command line comes from `image.json`. A disk of a format the host prefers wins over
/// the published one beside it. Any other disk and any kernel in the folder are for the versions
/// of DSA that ran Android in a VM.
pub fn read_image(dir: &Path, rules: &ImageRules<'_>) -> Result<ImageFiles, String> {
    let manifest = match std::fs::read_to_string(dir.join("image.json")) {
        Ok(text) => Some(
            serde_json::from_str::<serde_json::Value>(&text)
                .map_err(|e| format!("the image.json in {} is not valid: {e}", dir.display()))?,
        ),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(format!("reading the image.json in {}: {e}", dir.display())),
    };
    if let (Some(host), Some(image_arch)) = (
        rules.arch,
        manifest.as_ref().and_then(|m| m["arch"].as_str()),
    ) {
        if GuestArch::of_manifest(image_arch) != Some(host) {
            return Err(format!(
                "the image in {} is for {image_arch}, and this computer runs {} guests only",
                dir.display(),
                host.name()
            ));
        }
    }
    let image_cmdline = manifest
        .as_ref()
        .and_then(|m| m["kernel_cmdline"].as_str())
        .unwrap_or_default();
    let kernel_cmdline = format!("{image_cmdline} {}", rules.extra_cmdline)
        .trim()
        .to_string();
    let initrd = Some(dir.join("initrd.img")).filter(|path| manifest.is_some() || path.exists());
    let published = rules.disk_extensions.last().copied().unwrap_or("vhdx");
    // A disk is the first of its formats that is in the folder, else the first the image
    // lists, which is not extracted yet.
    let names: Vec<String> = rules
        .disk_extensions
        .iter()
        .map(|ext| format!("system.{ext}"))
        .collect();
    let system_disk = names
        .iter()
        .map(|name| dir.join(name))
        .find(|path| path.exists())
        .or_else(|| {
            names
                .iter()
                .find(|name| {
                    manifest
                        .as_ref()
                        .is_some_and(|m| m["files"].get(name.as_str()).is_some())
                })
                .map(|name| dir.join(name))
        })
        .unwrap_or_else(|| dir.join(format!("system.{published}")));
    Ok(ImageFiles {
        kernel: rules.kernel.to_path_buf(),
        initrd,
        kernel_cmdline,
        system_disk,
    })
}
