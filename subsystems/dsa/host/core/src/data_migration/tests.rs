use std::io::Cursor;

use aes::cipher::BlockDecrypt;

use super::*;
use crate::gpt::SECTOR;
use crate::vhdx::test_image::vhdx_like_qemu_img;
use crate::vhdx::test_log::{name_log, write_entry, Change};

const MIB: u64 = 1 << 20;
const KIB: u64 = 1 << 10;

/// A known key for the tests.
fn secret() -> Secret {
    Secret::from_bytes(*b"a data disk key of 32 bytes long")
}

fn hex(text: &str) -> Vec<u8> {
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap())
        .collect()
}

#[test]
fn fr51_the_disks_keys_are_hmac_sha512_as_rfc_4231_gives_it() {
    // RFC 4231, test case 1.
    let mac = hmac_sha512(&[0x0b; 20], b"Hi There");
    assert_eq!(
        mac.to_vec(),
        hex(
            "87aa7cdea5ef619d4ff0b4241a1d6cb02379f4e2ce4ec2787ad0b30545e17cde\
             daa833b7d6b8a702038b274eaea3f4e4be9d914eeb61f1702e696c203a126854"
        )
    );
}

#[test]
fn fr51_pages_are_aes_256_xts_as_ieee_1619_gives_it() {
    // IEEE 1619-2007, annex B, vector 10 (XTS-AES-256): key 1 is the digits of e, key 2 those
    // of pi, the data unit 0xff, the plaintext 512 bytes counting 0 to 255 twice. Its first two
    // ciphertext blocks check the tweak's encryption and one step of its doubling.
    let key1 = hex("2718281828459045235360287471352662497757247093699959574966967627");
    let key2 = hex("3141592653589793238462643383279502884197169399375105820974944592");
    let data = Aes256::new(GenericArray::from_slice(&key1));
    let tweak = Aes256::new(GenericArray::from_slice(&key2));
    let mut unit: Vec<u8> = (0..512).map(|i| i as u8).collect();
    xts_encrypt(&data, &tweak, 0xff, &mut unit);
    assert_eq!(
        unit[..32].to_vec(),
        hex("1c3b3a102f770386e4836c99e370cf9bea00803f5e482357a4ae12d414a3e63b")
    );
}

#[test]
fn fr51_a_page_is_encrypted_as_the_kernels_disk_reads_it() {
    // The kernel's scheme (encrypt-disk.py): the 64 bytes of HMAC-SHA512(key, "data"), the
    // first 32 the data key and the last 32 the tweak key, the page's number the tweak.
    let key = hmac_sha512(secret().bytes(), b"data");
    let data = Aes256::new(GenericArray::from_slice(&key[..32]));
    let tweak = Aes256::new(GenericArray::from_slice(&key[32..]));
    let page: Vec<u8> = (0..PAGE).map(|i| (i * 7) as u8).collect();
    let mut expected = page.clone();
    xts_encrypt(&data, &tweak, 16_657, &mut expected);
    let mut by_cipher = page.clone();
    DiskCipher::new(&secret(), "data").encrypt_page(16_657, &mut by_cipher);
    assert_eq!(by_cipher, expected);
    assert_eq!(decrypt_page(16_657, &by_cipher), page);
    assert_ne!(by_cipher, page);
}

/// Decrypts page `number` of the kernel's disk as IEEE 1619 defines XTS: written apart from
/// the code under test, the tweak doubled a byte at a time.
fn decrypt_page(number: u64, page: &[u8]) -> Vec<u8> {
    let key = hmac_sha512(secret().bytes(), b"data");
    let data = Aes256::new(GenericArray::from_slice(&key[..32]));
    let tweak = Aes256::new(GenericArray::from_slice(&key[32..]));
    let mut t = [0u8; 16];
    t[..8].copy_from_slice(&number.to_le_bytes());
    tweak.encrypt_block(GenericArray::from_mut_slice(&mut t));
    let mut out = page.to_vec();
    for block in out.chunks_exact_mut(16) {
        for (b, k) in block.iter_mut().zip(&t) {
            *b ^= k;
        }
        data.decrypt_block(GenericArray::from_mut_slice(block));
        for (b, k) in block.iter_mut().zip(&t) {
            *b ^= k;
        }
        let mut carry = 0;
        for byte in t.iter_mut() {
            let next = *byte >> 7;
            *byte = (*byte << 1) | carry;
            carry = next;
        }
        if carry != 0 {
            t[0] ^= 0x87;
        }
    }
    out
}

/// The partitions of the VM's test disk, in its order: name and bytes.
const PARTS: [(&str, u64); 4] = [
    ("misc", 64 * KIB),
    ("metadata", 256 * KIB),
    ("super", 512 * KIB),
    // Not whole pages, and not starting at a VHDX block.
    ("userdata", 3 * MIB + 6 * KIB),
];

/// A VM's user disk: a GUID partition table holding `parts` from sector 2048 one after
/// another, and what each holds (all zeros but what `fill` writes).
fn vm_disk(parts: &[(&str, u64)]) -> (Vec<u8>, Vec<Partition>) {
    let total: u64 = 1 + parts.iter().map(|p| p.1).sum::<u64>().div_ceil(MIB) + 1;
    let mut disk = vec![0u8; (total * MIB) as usize];
    disk[512..520].copy_from_slice(b"EFI PART");
    disk[512 + 72..512 + 80].copy_from_slice(&2u64.to_le_bytes());
    disk[512 + 80..512 + 84].copy_from_slice(&128u32.to_le_bytes());
    disk[512 + 84..512 + 88].copy_from_slice(&128u32.to_le_bytes());
    let mut at = MIB;
    let mut found = Vec::new();
    for (i, (name, len)) in parts.iter().enumerate() {
        let entry = 2 * SECTOR as usize + i * 128;
        disk[entry] = 1;
        disk[entry + 16] = i as u8 + 1;
        disk[entry + 32..entry + 40].copy_from_slice(&(at / SECTOR).to_le_bytes());
        disk[entry + 40..entry + 48].copy_from_slice(&((at + len) / SECTOR - 1).to_le_bytes());
        for (j, unit) in name.encode_utf16().enumerate() {
            disk[entry + 56 + j * 2..entry + 58 + j * 2].copy_from_slice(&unit.to_le_bytes());
        }
        found.push(Partition {
            name: name.to_string(),
            start: at,
            len: *len,
        });
        at += len;
    }
    (disk, found)
}

/// Writes into the VM's disk what each partition holds: `misc` its first page; `metadata`
/// pages 0 and 2 (page 1 zeros); `super` all of it; `userdata` page 1, a zero megabyte from 1 to
/// 2.5 MiB (a VHDX block of which the file does not hold), a page at 2.75 MiB, and its last
/// 6 KiB, which end in the middle of a page.
fn fill(disk: &mut [u8], parts: &[Partition]) {
    let part = |name: &str| parts.iter().find(|p| p.name == name).unwrap().clone();
    let put = |disk: &mut [u8], at: u64, len: u64, byte: u8| {
        for (i, b) in disk[at as usize..(at + len) as usize]
            .iter_mut()
            .enumerate()
        {
            *b = byte ^ (i as u8);
        }
    };
    let misc = part("misc");
    put(disk, misc.start, PAGE, 0x11);
    let metadata = part("metadata");
    put(disk, metadata.start, PAGE, 0x22);
    put(disk, metadata.start + 2 * PAGE, PAGE, 0x23);
    let sup = part("super");
    disk[sup.start as usize..(sup.start + sup.len) as usize].fill(0x55);
    let userdata = part("userdata");
    put(disk, userdata.start + PAGE, PAGE, 0x33);
    put(disk, userdata.start + 2 * MIB + 768 * KIB, PAGE, 0x34);
    put(disk, userdata.start + userdata.len - 6 * KIB, 6 * KIB, 0x35);
}

/// A folder of its own for one test, empty.
fn folder(name: &str) -> PathBuf {
    let dir =
        std::env::temp_dir().join(format!("dsa-data-migration-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

/// The VM's disk `file` written as `data.vhdx` in `dir`, with its image version.
fn place(dir: &Path, file: &[u8], version: Option<&str>) -> PathBuf {
    let vm = dir.join("data.vhdx");
    fs::write(&vm, file).unwrap();
    if let Some(version) = version {
        fs::write(version_file(&vm), version).unwrap();
    }
    vm
}

fn carry(vm: &Path, kernel: &Path, disk_bytes: u64, major: Option<u32>) -> Result<Carry, String> {
    carry_once(
        &VmData {
            vm_disk: vm,
            folder: kernel,
            disk_bytes,
            image_major: major,
        },
        |path| File::open(path).map_err(|e| e.to_string()),
        || Ok(secret()),
        |_| Ok(()),
    )
}

/// The plain bytes of the kernel's disk `data`: each page decrypted, pages of zeros as they are.
fn plain(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len());
    for (number, page) in data.chunks(PAGE as usize).enumerate() {
        if page.iter().all(|&b| b == 0) {
            out.extend_from_slice(page);
        } else {
            out.extend(decrypt_page(number as u64, page));
        }
    }
    out
}

/// Checks the kernel's disk `data` holds the partitions of the VM's disk `disk` in their
/// slots, encrypted, every page of zeros a page of zeros, and nothing else.
fn check_slots(data: &[u8], disk: &[u8], parts: &[Partition]) {
    let part = |name: &str| parts.iter().find(|p| p.name == name).unwrap().clone();
    let decrypted = plain(data);
    let first = (MISC_BYTES + METADATA_BYTES) as usize;
    for (name, slot, room) in [
        ("misc", 0, MISC_BYTES as usize),
        ("metadata", MISC_BYTES as usize, METADATA_BYTES as usize),
        ("userdata", first, data.len() - first),
    ] {
        let p = part(name);
        let source = &disk[p.start as usize..(p.start + p.len) as usize];
        assert!(
            decrypted[slot..slot + source.len()] == *source,
            "the {name} slot differs from the VM's partition"
        );
        assert!(
            decrypted[slot + source.len()..slot + room]
                .iter()
                .all(|&b| b == 0),
            "the {name} slot holds something past its partition"
        );
    }
    // Pages of zeros are holes, and only pages of data are encrypted.
    for (number, page) in data.chunks(PAGE as usize).enumerate() {
        let source = &decrypted[number * PAGE as usize..][..PAGE as usize];
        let zeros = source.iter().all(|&b| b == 0);
        assert_eq!(page.iter().all(|&b| b == 0), zeros, "page {number}");
    }
    // `super` is not carried.
    assert!(!decrypted.windows(64).any(|w| w.iter().all(|&b| b == 0x55)));
}

#[test]
fn fr51_a_vm_users_data_is_carried_to_the_kernels_disk_once() {
    let dir = folder("carried");
    let (mut disk, parts) = vm_disk(&PARTS);
    fill(&mut disk, &parts);
    let file = vhdx_like_qemu_img(&disk, MIB as usize);
    let vm = place(&dir, &file, Some("16.0.3"));
    let kernel = dir.join("kernel-disk");
    let configured = MISC_BYTES + METADATA_BYTES + 2 * MIB;
    let Carry::Carried(carried) = carry(&vm, &kernel, configured, Some(17)).unwrap() else {
        panic!("nothing was carried");
    };
    let data = fs::read(kernel.join(DATA_FILE)).unwrap();
    // The VM's userdata is larger than the configured size: it decides.
    let expected = MISC_BYTES + METADATA_BYTES + 3 * MIB + 8 * KIB;
    assert_eq!(data.len() as u64, expected);
    assert_eq!(carried.disk_bytes, expected);
    assert_eq!(carried.misc, Some(64 * KIB));
    assert_eq!(carried.metadata, 256 * KIB);
    assert_eq!(carried.userdata, 3 * MIB + 6 * KIB);
    assert!(!carried.replayed_log);
    check_slots(&data, &disk, &parts);
    // misc 1 page, metadata 2, userdata 1 + 1 + 2 (its last 6 KiB end in a second page).
    assert_eq!(carried.written, 7 * PAGE);
    // The version is carried; the VM's disk stays, and is marked.
    assert_eq!(
        fs::read_to_string(version_file(&kernel.join(DATA_FILE))).unwrap(),
        "16.0.3"
    );
    assert_eq!(fs::read(&vm).unwrap(), file);
    assert!(carried_marker(&vm).exists());
    assert!(!kernel.join(format!("{DATA_FILE}.new")).exists());
    // Once: a second start, and one after the kernel's disk is gone (a data reset), do nothing.
    assert_eq!(
        carry(&vm, &kernel, configured, Some(17)).unwrap(),
        Carry::NotNeeded
    );
    fs::remove_file(kernel.join(DATA_FILE)).unwrap();
    assert_eq!(
        carry(&vm, &kernel, configured, Some(17)).unwrap(),
        Carry::NotNeeded
    );
    assert!(!kernel.join(DATA_FILE).exists());
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn nfr9_the_carried_disk_is_the_configured_size_when_that_is_larger() {
    let dir = folder("larger");
    let (mut disk, parts) = vm_disk(&PARTS);
    fill(&mut disk, &parts);
    let vm = place(&dir, &vhdx_like_qemu_img(&disk, MIB as usize), None);
    let kernel = dir.join("kernel-disk");
    let configured = 128 * MIB;
    let Carry::Carried(carried) = carry(&vm, &kernel, configured, None).unwrap() else {
        panic!("nothing was carried");
    };
    assert_eq!(carried.disk_bytes, configured);
    let data = fs::read(kernel.join(DATA_FILE)).unwrap();
    assert_eq!(data.len() as u64, configured);
    check_slots(&data, &disk, &parts);
    // Only what Android wrote was written.
    assert_eq!(carried.written, 7 * PAGE);
    assert!(!version_file(&kernel.join(DATA_FILE)).exists());
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn fr51_a_misc_or_metadata_larger_than_its_slot_is_refused() {
    for (name, len) in [
        ("misc", MISC_BYTES + MIB),
        ("metadata", METADATA_BYTES + MIB),
    ] {
        let dir = folder(&format!("oversized-{name}"));
        let mut parts = PARTS.to_vec();
        parts.iter_mut().find(|p| p.0 == name).unwrap().1 = len;
        let (disk, _) = vm_disk(&parts);
        let vm = place(&dir, &vhdx_like_qemu_img(&disk, MIB as usize), None);
        let kernel = dir.join("kernel-disk");
        let why = carry(&vm, &kernel, 0, None).unwrap_err();
        assert!(why.contains(&format!("the {name} partition")), "{why}");
        assert!(!kernel.join(DATA_FILE).exists());
        assert!(!kernel.join(format!("{DATA_FILE}.new")).exists());
        assert!(!carried_marker(&vm).exists());
        fs::remove_dir_all(&dir).unwrap();
    }
}

#[test]
fn fr51_a_carry_that_ended_midway_begins_again() {
    let dir = folder("midway");
    let (mut disk, parts) = vm_disk(&PARTS);
    fill(&mut disk, &parts);
    let vm = place(&dir, &vhdx_like_qemu_img(&disk, MIB as usize), None);
    let kernel = dir.join("kernel-disk");
    fs::create_dir_all(&kernel).unwrap();
    // What a start that ended midway left: a part of the new disk, under its other name.
    fs::write(
        kernel.join(format!("{DATA_FILE}.new")),
        vec![0x78; 3 * MIB as usize],
    )
    .unwrap();
    assert!(matches!(
        carry(&vm, &kernel, 0, None).unwrap(),
        Carry::Carried(_)
    ));
    assert!(!kernel.join(format!("{DATA_FILE}.new")).exists());
    check_slots(&fs::read(kernel.join(DATA_FILE)).unwrap(), &disk, &parts);
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn fr51_nothing_is_carried_when_the_kernel_has_a_disk_or_there_is_no_vm_disk() {
    let dir = folder("not-needed");
    let kernel = dir.join("kernel-disk");
    let vm = dir.join("data.vhdx");
    let never = VmData {
        vm_disk: &vm,
        folder: &kernel,
        disk_bytes: 0,
        image_major: None,
    };
    let carry_never = || {
        carry_once(
            &never,
            |_| -> Result<Cursor<Vec<u8>>, String> { panic!("the VM's disk was opened") },
            || panic!("the key was asked for"),
            |_| panic!("a disk was made"),
        )
    };
    // No VM disk.
    assert_eq!(carry_never().unwrap(), Carry::NotNeeded);
    // A VM disk and a kernel disk: the kernel's is the user's now.
    fs::write(&vm, b"not looked at").unwrap();
    fs::create_dir_all(&kernel).unwrap();
    fs::write(kernel.join(DATA_FILE), b"the kernel's").unwrap();
    assert_eq!(carry_never().unwrap(), Carry::NotNeeded);
    assert!(carried_marker(&vm).exists());
    assert_eq!(fs::read(kernel.join(DATA_FILE)).unwrap(), b"the kernel's");
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn fr51_a_newer_androids_data_is_not_carried_to_an_older_one() {
    let dir = folder("newer");
    let (mut disk, parts) = vm_disk(&PARTS);
    fill(&mut disk, &parts);
    let vm = place(
        &dir,
        &vhdx_like_qemu_img(&disk, MIB as usize),
        Some("17.0.1"),
    );
    let kernel = dir.join("kernel-disk");
    let Carry::NotCarried(why) = carry(&vm, &kernel, 0, Some(16)).unwrap() else {
        panic!("Android 17's data was carried to Android 16");
    };
    assert!(why.contains("Android 17"), "{why}");
    assert!(!kernel.join(DATA_FILE).exists());
    assert!(carried_marker(&vm).exists());
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn fr51_a_vm_disk_never_written_holds_nothing_to_carry() {
    let dir = folder("blank");
    let vm = place(
        &dir,
        &vhdx_like_qemu_img(&vec![0u8; 4 * MIB as usize], MIB as usize),
        None,
    );
    let kernel = dir.join("kernel-disk");
    assert!(matches!(
        carry(&vm, &kernel, 0, None).unwrap(),
        Carry::NotCarried(_)
    ));
    assert!(!kernel.join(DATA_FILE).exists());
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn fr51_a_vm_disk_with_a_log_is_carried_as_the_log_leaves_it() {
    let dir = folder("log");
    let (mut disk, parts) = vm_disk(&PARTS);
    fill(&mut disk, &parts);
    let mut file = vhdx_like_qemu_img(&disk, MIB as usize);
    // The log changes userdata's page 1, in the VHDX block that holds it.
    let userdata = parts.iter().find(|p| p.name == "userdata").unwrap();
    let page = userdata.start + PAGE;
    let found = crate::vhdx::layout(&mut Cursor::new(file.clone())).unwrap();
    let block = found.blocks[(page / MIB) as usize].unwrap();
    let mut changed = vec![0x6d; PAGE as usize];
    changed[..8].copy_from_slice(b"replayed");
    let len = file.len() as u64;
    write_entry(
        &mut file,
        0,
        2,
        0,
        len,
        len,
        &[Change::Data(block + page % MIB, changed.clone())],
    );
    name_log(&mut file);
    let vm = place(&dir, &file, None);
    let kernel = dir.join("kernel-disk");
    let Carry::Carried(carried) = carry(&vm, &kernel, 0, None).unwrap() else {
        panic!("nothing was carried");
    };
    assert!(carried.replayed_log);
    disk[page as usize..(page + PAGE) as usize].copy_from_slice(&changed);
    check_slots(&fs::read(kernel.join(DATA_FILE)).unwrap(), &disk, &parts);
    // The VM's disk was not written: its log is still there.
    assert_eq!(fs::read(&vm).unwrap(), file);
    fs::remove_dir_all(&dir).unwrap();
}

/// [`retire_vm_disk`] on the files themselves, as the host removes them once Android has
/// finished booting.
fn retire(vm: &Path) -> Vec<PathBuf> {
    retire_vm_disk(
        vm,
        |marker| match fs::read(marker) {
            Ok(bytes) => Ok(Some(bytes)),
            Err(why) if why.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(why) => Err(why.to_string()),
        },
        |file| match fs::remove_file(file) {
            Ok(()) => Ok(true),
            Err(why) if why.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(why) => Err(why.to_string()),
        },
    )
    .unwrap()
}

#[test]
fn fr15_the_vm_disk_goes_once_android_boots_on_its_carried_data() {
    let dir = folder("retired");
    let (mut disk, parts) = vm_disk(&PARTS);
    fill(&mut disk, &parts);
    let vm = place(
        &dir,
        &vhdx_like_qemu_img(&disk, MIB as usize),
        Some("16.0.3"),
    );
    fs::write(vm.with_extension("fitted-size"), "1").unwrap();
    fs::write(vm.with_extension("returned-size"), "1").unwrap();
    let kernel = dir.join("kernel-disk");
    // Before the carrying, nothing says the VM's data is anywhere else: it stays.
    assert!(retire(&vm).is_empty());
    assert!(vm.exists());
    assert!(matches!(
        carry(&vm, &kernel, 0, Some(17)).unwrap(),
        Carry::Carried(_)
    ));
    assert_eq!(
        Record::read(&fs::read_to_string(carried_marker(&vm)).unwrap()),
        Some(Record::Carried)
    );
    let removed = retire(&vm);
    // The disk first, the record of the carrying last.
    assert_eq!(removed.first(), Some(&vm));
    assert_eq!(removed.last(), Some(&carried_marker(&vm)));
    assert_eq!(removed.len(), 5);
    for file in [vm.clone(), version_file(&vm), carried_marker(&vm)] {
        assert!(!file.exists(), "{} is left", file.display());
    }
    // The kernel's disk and what is recorded with it stay.
    assert!(kernel.join(DATA_FILE).exists());
    assert!(version_file(&kernel.join(DATA_FILE)).exists());
    // A later finished boot finds nothing to remove.
    assert!(retire(&vm).is_empty());
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn fr15_a_vm_disk_that_held_no_data_goes_and_one_whose_data_stays_in_it_stays() {
    let dir = folder("retire-or-keep");
    let blank = place(
        &dir,
        &vhdx_like_qemu_img(&vec![0u8; 4 * MIB as usize], MIB as usize),
        None,
    );
    let kernel = dir.join("kernel-disk");
    assert!(matches!(
        carry(&blank, &kernel, 0, None).unwrap(),
        Carry::NotCarried(_)
    ));
    assert_eq!(retire(&blank).len(), 2);
    assert!(!blank.exists() && !carried_marker(&blank).exists());

    // A newer Android's data is in the VM's disk alone, so it stays, and so does its record.
    let (mut disk, parts) = vm_disk(&PARTS);
    fill(&mut disk, &parts);
    let newer = place(
        &dir,
        &vhdx_like_qemu_img(&disk, MIB as usize),
        Some("17.0.1"),
    );
    assert!(matches!(
        carry(&newer, &kernel, 0, Some(16)).unwrap(),
        Carry::NotCarried(_)
    ));
    assert!(retire(&newer).is_empty());
    assert!(newer.exists() && carried_marker(&newer).exists());
    // As does a VM's disk beside a kernel's disk that was there already.
    fs::remove_file(carried_marker(&newer)).unwrap();
    fs::create_dir_all(&kernel).unwrap();
    fs::write(kernel.join(DATA_FILE), b"the kernel's").unwrap();
    assert_eq!(
        carry(&newer, &kernel, 0, Some(17)).unwrap(),
        Carry::NotNeeded
    );
    assert_eq!(
        Record::read(&fs::read_to_string(carried_marker(&newer)).unwrap()),
        Some(Record::Kept)
    );
    assert!(retire(&newer).is_empty());
    assert!(newer.exists());
    fs::remove_dir_all(&dir).unwrap();
}
