//! The Linux kernel's bootconfig: `key = "value"` lines appended to the initrd.
//!
//! The kernel finds them by a trailer at the very end of the initrd and shows them in
//! `/proc/bootconfig`, which, unlike the command line, the guest's policy keeps from apps.
//! That is how the host hands the guest's control daemon the boot's secret.

use std::path::Path;

use crate::addon_disk::{self, AttachedAddons};
use crate::host_facts::HostFacts;
use crate::settings::SettingsStore;
use crate::system_settings::UserLanguages;

/// The kernel command line word that makes the kernel read the bootconfig.
pub const CMDLINE_FLAG: &str = "bootconfig";

const MAGIC: &[u8] = b"#BOOTCONFIG\n";
const ALIGN: usize = 4;

/// The bootconfig text of one boot of `user`'s Android, which every host builds the same way:
/// what the add-on disk carries (`attached` is what the boot attaches of it, and how the guest
/// mounts it), the ARM
/// translator (the package the user installed, else the default one of the image in
/// `image_dir`) while the user's setting is on, the Google apps and Widevine the user installed
/// while their images are on the add-on disk, the memory the VM may grow to (`vm_max_mb`),
/// which apps see as the device's memory, and the computer's physical memory and the memory it
/// is installed with (both read from `facts` at each start), which Google Play sees as the
/// device's memory and the advertised memory, and the languages of the user's system, which
/// `user_languages` reads as the start is made. When they cannot be read, Android starts in the
/// languages it has, and the log says why.
pub fn for_boot(
    store: &dyn SettingsStore,
    user: &str,
    image_dir: Option<&Path>,
    attached: &AttachedAddons,
    facts: &dyn HostFacts,
    vm_max_mb: Option<u64>,
    user_languages: &dyn UserLanguages,
) -> String {
    let in_languages = user_languages.read().unwrap_or_else(|why| {
        eprintln!(
            "{user}: the languages of the user's system cannot be read, so Android starts in \
             those it has: {why}"
        );
        Vec::new()
    });
    let addons = &attached.addons[..];
    let images = addon_disk::bootconfig(addons).to_string()
        + &crate::arm_translation::bootconfig_for(store, user, image_dir, addons)
        + &crate::gapps::bootconfig_for(store, user, addons)
        + &crate::widevine::bootconfig_for(store, user, addons);
    let images = match attached.mapped {
        true => addon_disk::mapped_bootconfig(&images),
        false => images,
    };
    images
        + &crate::host_memory::bootconfig(
            facts.physical_memory_kb(),
            vm_max_mb,
            facts.installed_memory_kb(),
        )
        + &languages(&in_languages)
}

/// The bootconfig lines that start Android in `languages`, its user's system languages as
/// [`SystemSettings::guest_languages`](crate::system_settings::SystemSettings::guest_languages)
/// makes them: the whole list, and the first one by itself, which the guest's first processes
/// start in. Nothing when there are none, and Android then keeps the languages it has.
pub fn languages(languages: &[String]) -> String {
    match languages.first() {
        Some(first) => format!(
            "androidboot.dsa.locales = \"{}\"\nandroidboot.dsa.locale = \"{first}\"\n",
            languages.join(",")
        ),
        None => String::new(),
    }
}

/// The key of the line that [`data_space`] makes.
pub const DATA_SPACE_KEY: &str = "androidboot.dsa.data_space";

/// The bootconfig line that tells the guest what it may use of the volume its `/data` is on, in
/// bytes: the volume's size, the room there is for `/data`, how little may be free in `/data`
/// before its file system grows, and by how much it grows.
pub fn data_space(volume: u64, room: u64, grow_below: u64, grow_step: u64) -> String {
    format!("{DATA_SPACE_KEY} = \"{volume} {room} {grow_below} {grow_step}\"\n")
}

/// `initrd` followed by `text` as bootconfig: the text, NUL-terminated and padded with NULs
/// to a multiple of four bytes, its size and checksum (little-endian 32-bit), and the magic.
pub fn append(initrd: &[u8], text: &str) -> Vec<u8> {
    let mut data = text.as_bytes().to_vec();
    data.push(0);
    data.resize(data.len().div_ceil(ALIGN) * ALIGN, 0);
    let checksum = data
        .iter()
        .fold(0u32, |sum, &byte| sum.wrapping_add(byte as u32));
    let mut out = Vec::with_capacity(initrd.len() + data.len() + 8 + MAGIC.len());
    out.extend_from_slice(initrd);
    out.extend_from_slice(&data);
    out.extend_from_slice(&(data.len() as u32).to_le_bytes());
    out.extend_from_slice(&checksum.to_le_bytes());
    out.extend_from_slice(MAGIC);
    out
}
