//! The device nodes of NVIDIA's own driver, where the host has it: the numbers the guest's kernel
//! opens them by, and the lines that describe them to it.
//!
//! The driver's user-space library in the guest talks to the host's driver through them, as it
//! does in a container: the control node, a node for each GPU, the two of its unified memory
//! module, and a node for each part of a GPU that is divided (its capabilities). The node of its
//! display module is not among them, as nothing that computes opens it.
//!
//! The guest's kernel knows which of the driver's requests hold descriptors
//! (`arch/hosted/kernel/nvidia.c`). They changed with its versions, so the driver's is said too.

/// The first number of these nodes. A render node's number is its minor number, which is below.
pub const FIRST: u32 = 1 << 20;

/// The driver's modules that make nodes, by their names in `/proc/devices`, in the order of
/// their numbers: each has the 4096 minor numbers after `FIRST` and those of the ones before it.
pub const MODULES: [&str; 3] = ["nvidia", "nvidia-uvm", "nvidia-caps"];
const EACH: u32 = 1 << 12;

/// The module and the minor number of the node of number `number`.
pub fn node(number: u32) -> Option<(&'static str, u32)> {
    let place = number.checked_sub(FIRST)?;
    let module = MODULES.get((place / EACH) as usize)?;
    Some((module, place % EACH))
}

/// Where the node of number `number` is under `/dev`.
pub fn name(number: u32) -> Option<String> {
    match node(number)? {
        ("nvidia", 255) => Some("nvidiactl".into()),
        ("nvidia", minor) if minor < 254 => Some(format!("nvidia{minor}")),
        ("nvidia-uvm", 0) => Some("nvidia-uvm".into()),
        ("nvidia-uvm", 1) => Some("nvidia-uvm-tools".into()),
        ("nvidia-caps", minor) => Some(format!("nvidia-caps/nvidia-cap{minor}")),
        _ => None,
    }
}

/// The number of the node at `name` under `/dev`.
pub fn number(name: &str) -> Option<u32> {
    let digits = |text: &str| {
        let plain = !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit());
        plain.then(|| text.parse::<u32>().ok()).flatten()
    };
    let (module, minor) = match name {
        "nvidiactl" => (0, 255),
        "nvidia-uvm" => (1, 0),
        "nvidia-uvm-tools" => (1, 1),
        _ => match name.strip_prefix("nvidia-caps/nvidia-cap") {
            Some(cap) => (2, digits(cap).filter(|minor| *minor < EACH)?),
            None => (
                0,
                digits(name.strip_prefix("nvidia")?).filter(|minor| *minor < 254)?,
            ),
        },
    };
    Some(FIRST + module * EACH + minor)
}

/// The major part of the version the driver says of itself in `/proc/driver/nvidia/version`,
/// where it is the first word that is a number with a point in it.
pub fn version(text: &str) -> Option<u32> {
    let line = text.lines().next()?;
    line.split_whitespace().find_map(|word| {
        let (major, rest) = word.split_once('.')?;
        let digits = |part: &str| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit());
        let known = digits(major) && rest.split('.').all(digits);
        known.then(|| major.parse().ok()).flatten()
    })
}

/// The driver's file of its settings (`/proc/driver/nvidia/params`), as a guest reads it: it
/// says that nobody but the driver makes its nodes, so its tools in the guest do not try to.
pub fn settings(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for line in text.lines() {
        match line.strip_prefix("ModifyDeviceFiles:") {
            Some(_) => out.push_str("ModifyDeviceFiles: 0"),
            None => out.push_str(line),
        }
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lfr8_each_node_of_the_driver_has_a_number_of_its_own() {
        for node in [
            "nvidiactl",
            "nvidia0",
            "nvidia7",
            "nvidia-uvm",
            "nvidia-uvm-tools",
            "nvidia-caps/nvidia-cap1",
        ] {
            let number = number(node).unwrap();
            assert!(number >= FIRST);
            assert_eq!(name(number).as_deref(), Some(node));
        }
        for other in ["nvidia", "nvidia-modeset", "nvidia254", "nvidia1x", "null"] {
            assert_eq!(number(other), None, "{other}");
        }
        assert_eq!(name(128), None);
        assert_eq!(name(FIRST + 254), None);
    }

    #[test]
    fn lfr8_the_driver_says_which_version_it_is() {
        let open = "NVRM version: NVIDIA UNIX Open Kernel Module for x86_64  570.86.16  Release \
                    Build  (someone@host)  Fri Jan 24\nGCC version:  gcc version 13.3.0\n";
        assert_eq!(version(open), Some(570));
        let closed = "NVRM version: NVIDIA UNIX x86_64 Kernel Module  535.183.01  Sun May 12\n";
        assert_eq!(version(closed), Some(535));
        assert_eq!(version("GCC version: none"), None);
    }

    #[test]
    fn lfr8_no_tool_of_the_guest_makes_the_drivers_nodes() {
        let read = "ResmanDebugLevel: 4294967295\nModifyDeviceFiles: 1\nDeviceFileMode: 438\n";
        let shown = "ResmanDebugLevel: 4294967295\nModifyDeviceFiles: 0\nDeviceFileMode: 438\n";
        assert_eq!(settings(read), shown);
    }
}
