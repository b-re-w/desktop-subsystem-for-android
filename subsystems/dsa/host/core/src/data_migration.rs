//! Carrying a VM user's Android data to the disk of a kernel that is a program of the host, once.
//!
//! A user who ran Android in a VM keeps their apps and data in the VM's user disk: a dynamic
//! VHDX holding a GUID partition table, whose `misc`, `metadata` and `userdata` partitions are
//! the user's (an older image's single disk also carries Android's own partitions, such as
//! `super`, which are not the user's and stay behind). The kernel's user disk
//! ([`crate::hosted_boot`]) holds the same three partitions one after another in a sparse file,
//! each 4096-byte page encrypted by the kernel. At the first start on the kernel, [`carry_once`]
//! writes that file from the VM's disk:
//!
//! - `misc` and `metadata` go into their slots ([`MISC_BYTES`], [`METADATA_BYTES`]). A smaller
//!   partition is copied and the rest of its slot stays a hole; a larger one is refused, as the
//!   kernel's disk has no room for it.
//! - `userdata` goes into the rest. The disk is as large as the size configured for a new disk,
//!   or larger when the VM's `userdata` needs it.
//! - `/data` is split as the kernel keeps it ([`split`]): what each regular file holds goes to a
//!   host file of its own in the contents folder beside the disk
//!   ([`crate::hosted_boot::CONTENTS_FOLDER`]), as ext4 had it on its disk (encrypted with the
//!   file's own key where Android encrypts it), and the ext4 keeps the rest: names, owners,
//!   labels, lengths and the room of each file. The blocks that went to host files are left out
//!   of the disk, so nothing is kept twice. A journal the VM left to replay is replayed first.
//!   A journal longer than a new `/data`'s ([`crate::hosted_boot::DATA_JOURNAL_BYTES`]) is
//!   shortened to it, so a carried disk and a new one keep the same journal.
//! - Each page is encrypted as the kernel writes it: AES-256-XTS, the page's number on the disk
//!   (16 bytes, little endian) the tweak, under the 64 bytes HMAC-SHA512(the data disk's key,
//!   the disk's name) gives, the first 32 for the data and the last 32 for the tweaks. A page
//!   that is all zeros is not written: the kernel reads a page of zeros as never written, so
//!   it stays a hole, and blocks the VHDX does not have are not read at all. Only what Android
//!   wrote takes room on the host's disk.
//! - The VHDX is read as its log's replay leaves it ([`crate::vhdx::Replayed`]): a VM that
//!   ended uncleanly leaves changes in its log only. The VHDX is never written.
//! - The disk is read and written a megabyte at a time: the disk is never in memory.
//! - The file is made under another name and renamed once it is whole and flushed, so a start
//!   that ends midway leaves no disk, and the next start begins again.
//! - A file beside the VM's disk ([`carried_marker`]) records what became of its data: carried,
//!   never written, or kept where it is. A later start, or a data reset that removes the kernel's
//!   disk, never carries the VM's old data again.
//! - The VM's disk stays until Android has finished booting on the kernel's disk once after its
//!   data was carried, or it was found never written: then nothing is left in it that the
//!   kernel's disk lacks, and [`retire_vm_disk`] removes it with what is recorded beside it. A
//!   VM's disk whose data was kept where it is (a newer Android's, or one beside a kernel's disk
//!   that was there already) stays, since its data is nowhere else.
//! - The image version the VM's data is from is carried beside the new disk, so the rule that
//!   an older Android does not boot a newer Android's data applies as it did. Data from a newer
//!   Android than the image to boot is not carried, as the VM's start would have erased it.
//! - Android's storage keys are wrapped by KeyMint, under the root key the host keeps for the
//!   user ([`crate::keymint_root`]) and bound to the boot's verified boot state. The kernel's
//!   start serves the same root key from the same store and checks the image as the VM's start
//!   did, so the keys open as they did in the VM. The one fact kept per disk, the record that
//!   the data was once booted unverified ([`crate::unverified_boot`]), is carried with it.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use aes::cipher::{generic_array::GenericArray, BlockEncrypt, KeyInit};
use aes::Aes256;
use sha2::{Digest, Sha512};

use crate::gpt::{self, Partition};
use crate::host_keys::Secret;
use crate::hosted_boot::{CONTENTS_FOLDER, DATA_FILE, METADATA_BYTES, MISC_BYTES};
use crate::unverified_boot::unverified_boot_record;
use crate::vhdx::{ReadAt, Replayed, VirtualDisk};

mod split;

pub use split::content_file;

/// The kernel's unit of encryption, and of what is left a hole.
pub const PAGE: u64 = 4096;
/// How much of a partition is read at a time.
const CHUNK: usize = 1 << 20;
/// The record of the image version beside a disk.
pub const VERSION_EXTENSION: &str = "image-version";
/// The record beside a VM's disk that its data was carried.
pub const CARRIED_EXTENSION: &str = "carried";

/// The record of the image version a disk holds Android's data from.
pub fn version_file(disk: &Path) -> PathBuf {
    disk.with_extension(VERSION_EXTENSION)
}

/// The record beside the VM's disk `vm_disk` of what became of its data ([`Record`]).
pub fn carried_marker(vm_disk: &Path) -> PathBuf {
    vm_disk.with_extension(CARRIED_EXTENSION)
}

/// What became of a VM disk's data, as the first line of its [`carried_marker`] says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Record {
    /// Its data is on the kernel's disk.
    Carried,
    /// It was never written to, so it held no data.
    Blank,
    /// Its data stays in it: a newer Android's, or the kernel had a disk of its own already.
    Kept,
}

impl Record {
    fn word(self) -> &'static str {
        match self {
            Record::Carried => "carried",
            Record::Blank => "blank",
            Record::Kept => "kept",
        }
    }

    /// The record a marker's text begins with; `None` for any other text.
    pub fn read(text: &str) -> Option<Record> {
        let first = text.lines().next()?.trim();
        [Record::Carried, Record::Blank, Record::Kept]
            .into_iter()
            .find(|record| record.word() == first)
    }
}

/// What a VM's disk `vm_disk` leaves beside it besides itself: the image version, the sizes its
/// partition table was grown to and its space given back to, and the record of a boot nothing
/// vouched for. The record of what became of its data is not among them ([`carried_marker`]).
pub fn vm_disk_sidecars(vm_disk: &Path) -> Vec<PathBuf> {
    vec![
        version_file(vm_disk),
        vm_disk.with_extension("fitted-size"),
        vm_disk.with_extension("returned-size"),
        unverified_boot_record(vm_disk),
    ]
}

/// Removes the VM's disk `vm_disk` and what is recorded beside it, once Android has finished
/// booting on the kernel's disk: only when its record says its data was carried there, or that
/// it held none. The disk goes first and the record last, each through `remove` (which says
/// whether the file was there), so a removal that fails midway is made again at the next
/// finished boot, and the disk is never carried again meanwhile. `read` reads the record, `None`
/// when there is none. Returns the files removed; none when the disk stays.
pub fn retire_vm_disk(
    vm_disk: &Path,
    read: impl FnOnce(&Path) -> Result<Option<Vec<u8>>, String>,
    mut remove: impl FnMut(&Path) -> Result<bool, String>,
) -> Result<Vec<PathBuf>, String> {
    let marker = carried_marker(vm_disk);
    let record = read(&marker)?.and_then(|text| Record::read(&String::from_utf8_lossy(&text)));
    if !matches!(record, Some(Record::Carried | Record::Blank)) {
        return Ok(Vec::new());
    }
    let mut removed = Vec::new();
    let files = std::iter::once(vm_disk.to_path_buf())
        .chain(vm_disk_sidecars(vm_disk))
        .chain(std::iter::once(marker));
    for file in files {
        if remove(&file)? {
            removed.push(file);
        }
    }
    Ok(removed)
}

/// The keys the kernel encrypts a disk with.
pub struct DiskCipher {
    data: Aes256,
    tweak: Aes256,
}

impl DiskCipher {
    /// The keys of the disk named `disk`, made from `secret`, the key the host gives the kernel
    /// for it.
    pub fn new(secret: &Secret, disk: &str) -> DiskCipher {
        let mut key = hmac_sha512(secret.bytes(), disk.as_bytes());
        let cipher = DiskCipher {
            data: Aes256::new(GenericArray::from_slice(&key[..32])),
            tweak: Aes256::new(GenericArray::from_slice(&key[32..])),
        };
        wipe(&mut key);
        cipher
    }

    /// Encrypts `page`, the disk's page number `number`, in place.
    pub fn encrypt_page(&self, number: u64, page: &mut [u8]) {
        xts_encrypt(&self.data, &self.tweak, number, page);
    }
}

/// AES-XTS encryption of the data unit `unit` (its number, little endian, the tweak) in place:
/// `bytes` is whole 16-byte blocks.
fn xts_encrypt(data: &Aes256, tweak: &Aes256, unit: u64, bytes: &mut [u8]) {
    let mut first = [0u8; 16];
    first[..8].copy_from_slice(&unit.to_le_bytes());
    tweak.encrypt_block(GenericArray::from_mut_slice(&mut first));
    let mut t = u128::from_le_bytes(first);
    for block in bytes.chunks_exact_mut(16) {
        let x = u128::from_le_bytes(block.try_into().expect("a 16-byte block")) ^ t;
        block.copy_from_slice(&x.to_le_bytes());
        data.encrypt_block(GenericArray::from_mut_slice(block));
        let y = u128::from_le_bytes(block.try_into().expect("a 16-byte block")) ^ t;
        block.copy_from_slice(&y.to_le_bytes());
        // The next block's tweak: times x in GF(2^128), little endian.
        t = (t << 1) ^ if t >> 127 != 0 { 0x87 } else { 0 };
    }
    first.fill(0);
}

/// HMAC-SHA512 of `message` under `key`.
fn hmac_sha512(key: &[u8], message: &[u8]) -> [u8; 64] {
    let mut block = [0u8; 128];
    if key.len() > block.len() {
        block[..64].copy_from_slice(&Sha512::digest(key));
    } else {
        block[..key.len()].copy_from_slice(key);
    }
    let mut pad = [0u8; 128];
    for (p, k) in pad.iter_mut().zip(&block) {
        *p = k ^ 0x36;
    }
    let mut inner = Sha512::new();
    inner.update(pad);
    inner.update(message);
    let inner = inner.finalize();
    for (p, k) in pad.iter_mut().zip(&block) {
        *p = k ^ 0x5c;
    }
    let mut outer = Sha512::new();
    outer.update(pad);
    outer.update(inner);
    let mut out = [0u8; 64];
    out.copy_from_slice(&outer.finalize());
    wipe(&mut block);
    wipe(&mut pad);
    out
}

/// Overwrites key bytes before their memory is let go.
fn wipe(bytes: &mut [u8]) {
    for byte in bytes {
        // A volatile write, so the wipe is not optimised away.
        // SAFETY: a valid, aligned pointer to a byte the slice owns.
        unsafe { std::ptr::write_volatile(byte, 0) };
    }
}

/// Where a VM user's data is and where it goes.
pub struct VmData<'a> {
    /// The VM's user disk.
    pub vm_disk: &'a Path,
    /// The folder of the kernel's user disk ([`DATA_FILE`]).
    pub folder: &'a Path,
    /// The size a new kernel disk is made with (`crate::hosted_boot::new_data_bytes`).
    pub disk_bytes: u64,
    /// The major Android version of the image about to boot, if known.
    pub image_major: Option<u32>,
    /// The longest journal `/data`'s ext4 keeps (`crate::hosted_boot::DATA_JOURNAL_BYTES`).
    pub journal_bytes: u64,
}

/// What [`carry_once`] did.
#[derive(Debug, PartialEq, Eq)]
pub enum Carry {
    /// Nothing to do: no VM disk, its data was carried already, or the kernel has a disk.
    NotNeeded,
    /// The VM's disk holds nothing to carry, for the reason given; it is not looked at again.
    NotCarried(String),
    Carried(Carried),
}

/// What was carried.
#[derive(Debug, PartialEq, Eq)]
pub struct Carried {
    /// The partitions' sizes in the VM's disk; `misc` is `None` when it had none.
    pub misc: Option<u64>,
    pub metadata: u64,
    pub userdata: u64,
    /// The kernel's disk's size.
    pub disk_bytes: u64,
    /// The bytes written: what Android wrote, the rest being holes.
    pub written: u64,
    /// Whether the VM's disk had a log, which was replayed as it was read.
    pub replayed_log: bool,
    /// The files whose bytes went to host files, and those bytes.
    pub files: u64,
    pub file_bytes: u64,
    /// The transactions of `/data`'s journal replayed, when the VM left it to replay.
    pub journal: Option<u32>,
    /// `/data`'s journal shortened, from and to these bytes.
    pub journal_bytes: Option<(u64, u64)>,
    /// The image version the data is from.
    pub version: Option<String>,
    pub took: Duration,
}

impl Carried {
    /// A line for the log.
    pub fn describe(&self) -> String {
        let mib = |bytes: u64| bytes as f64 / f64::from(1u32 << 20);
        format!(
            "carried Android's data of the VM to the kernel's disk in {:.1} s: misc {}, \
             metadata {:.1} MiB, userdata {:.1} MiB, a disk of {:.1} MiB of which {:.1} MiB \
             written, {} files with {:.1} MiB in host files{}{}{}{}",
            self.took.as_secs_f64(),
            self.misc
                .map_or_else(|| "none".to_owned(), |b| format!("{:.1} MiB", mib(b))),
            mib(self.metadata),
            mib(self.userdata),
            mib(self.disk_bytes),
            mib(self.written),
            self.files,
            mib(self.file_bytes),
            self.journal.map_or_else(String::new, |n| {
                format!(", {n} transactions of /data's journal replayed")
            }),
            self.journal_bytes.map_or_else(String::new, |(from, to)| {
                format!(
                    ", /data's journal shortened from {:.1} to {:.1} MiB",
                    mib(from),
                    mib(to)
                )
            }),
            if self.replayed_log {
                ", the VM disk's log replayed"
            } else {
                ""
            },
            self.version
                .as_deref()
                .map_or_else(String::new, |v| format!(", from image {v}")),
        )
    }
}

/// Carries the Android data of `from.vm_disk` to the kernel's disk in `from.folder`, unless
/// that was done or there is nothing to do ([`Carry`]). `open` opens the VM's disk to read,
/// refusing it while something writes it; `key` gives the data disk's key, asked only when
/// there is something to carry and let go once the keys are made; `make_sparse` makes the
/// new, empty file sparse, so its size takes no room.
pub fn carry_once<R: Read + Seek>(
    from: &VmData<'_>,
    open: impl FnOnce(&Path) -> Result<R, String>,
    key: impl FnOnce() -> Result<Secret, String>,
    make_sparse: impl FnOnce(&Path) -> Result<(), String>,
) -> Result<Carry, String> {
    let marker = carried_marker(from.vm_disk);
    let data = from.folder.join(DATA_FILE);
    if marker.exists() || !from.vm_disk.exists() {
        return Ok(Carry::NotNeeded);
    }
    if data.exists() {
        // The kernel has a disk of its own already: the user's data is there.
        mark(&marker, Record::Kept, "the kernel had a disk of its own")?;
        return Ok(Carry::NotNeeded);
    }
    let version = fs::read_to_string(version_file(from.vm_disk))
        .ok()
        .map(|v| v.trim().to_owned())
        .filter(|v| !v.is_empty());
    let held = version
        .as_deref()
        .and_then(crate::update::versions::major_of_version);
    if let (Some(held), Some(image)) = (held, from.image_major) {
        if held > image {
            let why = format!("Android {image} cannot read Android {held}'s data");
            mark(&marker, Record::Kept, &why)?;
            return Ok(Carry::NotCarried(format!(
                "{} holds Android {held} data, which Android {image} cannot read, so it is not \
                 carried",
                from.vm_disk.display()
            )));
        }
    }
    let started = Instant::now();
    let read = |why: io::Error| format!("reading {}: {why}", from.vm_disk.display());
    let replayed = Replayed::new(open(from.vm_disk)?).map_err(read)?;
    let replayed_log = replayed.replayed_a_log();
    let mut disk = VirtualDisk::new(replayed).map_err(read)?;
    if gpt::is_blank(&mut Stream::new(&mut disk)).map_err(read)? {
        mark(&marker, Record::Blank, "it was never written to")?;
        return Ok(Carry::NotCarried(format!(
            "{} was never written to, so it holds no data",
            from.vm_disk.display()
        )));
    }
    let partitions = gpt::partitions(&mut Stream::new(&mut disk)).map_err(read)?;
    let find = |name: &str| partitions.iter().find(|p| p.name == name).cloned();
    let lacks = |name: &str| {
        format!(
            "{} has no {name} partition, so Android's data cannot be carried from it",
            from.vm_disk.display()
        )
    };
    let misc = find("misc");
    let metadata = find("metadata").ok_or_else(|| lacks("metadata"))?;
    let userdata = find("userdata").ok_or_else(|| lacks("userdata"))?;
    for (part, slot) in [
        (misc.as_ref(), MISC_BYTES),
        (Some(&metadata), METADATA_BYTES),
    ] {
        if let Some(part) = part.filter(|p| p.len > slot) {
            return Err(format!(
                "the {} partition of {} is {} bytes, more than the {slot} the kernel's disk has \
                 for it",
                part.name,
                from.vm_disk.display(),
                part.len
            ));
        }
    }
    let first = MISC_BYTES + METADATA_BYTES;
    let disk_bytes = from
        .disk_bytes
        .max(first + userdata.len.next_multiple_of(PAGE));
    fs::create_dir_all(from.folder)
        .map_err(|why| format!("creating {}: {why}", from.folder.display()))?;
    // What an earlier start left midway is thrown away, and the copy begins again: a disk, and
    // host files, which mean nothing without the disk they were made with.
    let making = from.folder.join(format!("{DATA_FILE}.new"));
    match fs::remove_file(&making) {
        Err(why) if why.kind() != io::ErrorKind::NotFound => {
            return Err(format!("removing {}: {why}", making.display()))
        }
        _ => {}
    }
    let contents = from.folder.join(CONTENTS_FOLDER);
    let making_contents = from.folder.join(format!("{CONTENTS_FOLDER}.new"));
    for folder in [&contents, &making_contents] {
        remove_folder(folder)?;
    }
    let copied = (|| {
        File::create(&making).map_err(|why| format!("creating {}: {why}", making.display()))?;
        // Sparse before it has a size, so the size and the holes take no room.
        make_sparse(&making)?;
        let mut target = OpenOptions::new()
            .write(true)
            .open(&making)
            .map_err(|why| format!("opening {}: {why}", making.display()))?;
        let write = |why: io::Error| format!("writing {}: {why}", making.display());
        target.set_len(disk_bytes).map_err(write)?;
        // The files' bytes first, flushed, so the disk that names them is never there without
        // them.
        fs::create_dir_all(&making_contents)
            .map_err(|why| format!("creating {}: {why}", making_contents.display()))?;
        let found = split::split(&mut disk, &userdata, &making_contents, from.journal_bytes)?;
        let cipher = {
            let secret = key()?;
            DiskCipher::new(&secret, crate::data_disk::DATA_DISK)
        };
        let mut buf = vec![0u8; CHUNK];
        let mut written = 0;
        let slots = [
            (misc.as_ref(), 0, false),
            (Some(&metadata), MISC_BYTES, false),
            (Some(&userdata), first, true),
        ];
        for (part, slot, split) in slots {
            if let Some(part) = part {
                let fix = split.then_some(&found);
                written +=
                    copy_partition(&mut disk, part, slot, &cipher, &mut target, &mut buf, fix)
                        .map_err(|why| {
                            format!(
                                "carrying the {} partition of {} to {}: {why}",
                                part.name,
                                from.vm_disk.display(),
                                making.display()
                            )
                        })?;
            }
        }
        target.sync_all().map_err(write)?;
        Ok::<_, String>((written, found))
    })();
    let (written, found) = match copied {
        Ok(done) => done,
        Err(why) => {
            let _ = fs::remove_file(&making);
            let _ = fs::remove_dir_all(&making_contents);
            return Err(why);
        }
    };
    // The version first, so a whole disk always has it beside it.
    let carried_version = version_file(&data);
    match &version {
        Some(version) => fs::write(&carried_version, version)
            .map_err(|why| format!("writing {}: {why}", carried_version.display()))?,
        None => match fs::remove_file(&carried_version) {
            Err(why) if why.kind() != io::ErrorKind::NotFound => {
                return Err(format!("removing {}: {why}", carried_version.display()))
            }
            _ => {}
        },
    }
    // KeyMint opens the carried keys under the same root key and the same verified boot as in
    // the VM, and is let to upgrade the keys of an unverified boot exactly when it was there:
    // the record that the data was booted unverified goes with the data.
    let vm_record = unverified_boot_record(from.vm_disk);
    let carried_record = unverified_boot_record(&data);
    match fs::read(&vm_record) {
        Ok(record) => fs::write(&carried_record, record)
            .map_err(|why| format!("writing {}: {why}", carried_record.display()))?,
        Err(why) if why.kind() == io::ErrorKind::NotFound => {
            match fs::remove_file(&carried_record) {
                Err(why) if why.kind() != io::ErrorKind::NotFound => {
                    return Err(format!("removing {}: {why}", carried_record.display()))
                }
                _ => {}
            }
        }
        Err(why) => return Err(format!("reading {}: {why}", vm_record.display())),
    }
    // The host files first: a disk without them is never there, and host files without a disk
    // are thrown away by the next start, which carries again.
    fs::rename(&making_contents, &contents).map_err(|why| {
        format!(
            "moving {} to {}: {why}",
            making_contents.display(),
            contents.display()
        )
    })?;
    fs::rename(&making, &data)
        .map_err(|why| format!("moving {} to {}: {why}", making.display(), data.display()))?;
    mark(
        &marker,
        Record::Carried,
        &format!("its Android data is on {} now", data.display()),
    )?;
    Ok(Carry::Carried(Carried {
        misc: misc.map(|p| p.len),
        metadata: metadata.len,
        userdata: userdata.len,
        disk_bytes,
        written,
        replayed_log,
        files: found.files,
        file_bytes: found.bytes,
        journal: found.replay.as_ref().map(|r| r.transactions),
        journal_bytes: found
            .journal
            .as_ref()
            .map(|s| (s.from * found.block_bytes, s.to * found.block_bytes)),
        version,
        took: started.elapsed(),
    }))
}

/// Records beside the VM's disk what became of its data, and why, for whoever reads it.
fn mark(marker: &Path, record: Record, why: &str) -> Result<(), String> {
    fs::write(
        marker,
        format!("{}\n{why}; it is not carried again.\n", record.word()),
    )
    .map_err(|why| format!("writing {}: {why}", marker.display()))
}

/// Removes `folder` and what it holds, if it is there.
fn remove_folder(folder: &Path) -> Result<(), String> {
    match fs::remove_dir_all(folder) {
        Err(why) if why.kind() != io::ErrorKind::NotFound => {
            Err(format!("removing {}: {why}", folder.display()))
        }
        _ => Ok(()),
    }
}

/// Copies `part` of `disk` to the kernel's disk `target` at `slot`, each page encrypted and
/// pages of zeros left out; returns the bytes written. With `split`, the partition is `/data`'s
/// ext4, which goes as the split leaves it ([`split::fix_chunk`]).
fn copy_partition<F: Read + Seek>(
    disk: &mut VirtualDisk<F>,
    part: &Partition,
    slot: u64,
    cipher: &DiskCipher,
    target: &mut File,
    buf: &mut [u8],
    split: Option<&split::Split>,
) -> io::Result<u64> {
    let mut written = 0;
    let mut done = 0;
    let mut cursor = 0;
    while done < part.len {
        let n = (part.len - done).min(buf.len() as u64) as usize;
        let at = part.start + done;
        // A chunk the VHDX holds no block of reads as zeros: it is not read.
        let present = {
            let layout = disk.layout();
            let (first, last) = (
                at / layout.block_size,
                (at + n as u64 - 1) / layout.block_size,
            );
            (first..=last).any(|block| {
                layout
                    .blocks
                    .get(block as usize)
                    .is_none_or(|place| place.is_some())
            })
        };
        let present = present || split.is_some_and(|s| split::replayed_in(s, done, n as u64));
        if present {
            let whole = n.next_multiple_of(PAGE as usize);
            disk.read_exact_at(at, &mut buf[..n])?;
            if let Some(found) = split {
                split::fix_chunk(found, &mut cursor, disk, part.start, done, &mut buf[..n])?;
            }
            buf[n..whole].fill(0);
            written += write_pages(&mut buf[..whole], (slot + done) / PAGE, cipher, target)?;
        }
        done += n as u64;
    }
    Ok(written)
}

/// Writes the pages of `bytes` that are not all zeros, encrypted, at page `first` of `target`
/// on; returns the bytes written.
fn write_pages(
    bytes: &mut [u8],
    first: u64,
    cipher: &DiskCipher,
    target: &mut File,
) -> io::Result<u64> {
    let size = PAGE as usize;
    let pages = bytes.len() / size;
    let mut written = 0;
    let mut run: Option<usize> = None;
    for page in 0..=pages {
        let data = page < pages
            && bytes[page * size..(page + 1) * size]
                .iter()
                .any(|&b| b != 0);
        if data {
            cipher.encrypt_page(
                first + page as u64,
                &mut bytes[page * size..(page + 1) * size],
            );
            run.get_or_insert(page);
        } else if let Some(start) = run.take() {
            target.seek(SeekFrom::Start((first + start as u64) * PAGE))?;
            target.write_all(&bytes[start * size..page * size])?;
            written += ((page - start) * size) as u64;
        }
    }
    Ok(written)
}

/// A [`ReadAt`] read as a stream, which the partition table reader takes.
struct Stream<'a, D> {
    disk: &'a mut D,
    at: u64,
}

impl<'a, D: ReadAt> Stream<'a, D> {
    fn new(disk: &'a mut D) -> Stream<'a, D> {
        Stream { disk, at: 0 }
    }
}

impl<D: ReadAt> Read for Stream<'_, D> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = (buf.len() as u64).min(self.disk.len().saturating_sub(self.at)) as usize;
        if n > 0 {
            self.disk.read_exact_at(self.at, &mut buf[..n])?;
            self.at += n as u64;
        }
        Ok(n)
    }
}

impl<D: ReadAt> Seek for Stream<'_, D> {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let at = match to {
            SeekFrom::Start(at) => Some(at),
            SeekFrom::End(by) => self.disk.len().checked_add_signed(by),
            SeekFrom::Current(by) => self.at.checked_add_signed(by),
        };
        self.at = at.ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "a seek before the disk's start",
            )
        })?;
        Ok(self.at)
    }
}

#[cfg(test)]
mod tests;
