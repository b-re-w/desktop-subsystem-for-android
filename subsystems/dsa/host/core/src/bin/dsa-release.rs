//! dsa-release: the project's side of updates. It makes the signing key, describes image
//! files for the release list, writes the program list for a setup file, and signs both
//! lists.
//!
//! ```text
//! dsa-release keygen <secret.key>              writes a new key, prints its public half
//! dsa-release public-key <secret.key>          prints the public half of a key
//! dsa-release entry <version> <major> <build> <base-url> <file>...
//!                                              prints one image entry for the list
//! dsa-release image-entry <base-url> <image-dir>
//!                                              the same, for a folder made by make-image.py:
//!                                              its image.json and the files it names
//! dsa-release direct-mapped <image-dir>        records in its image.json the hash of the
//!                                              direct-mapped system disk the host makes from
//!                                              its system.vhdx, and of that disk as it is
//! dsa-release direct-mapped-partitions <image-dir> <out-dir>
//!                                              writes each erofs partition of its system.vhdx
//!                                              as <name>.original.img and the host's
//!                                              uncompressed copy as <name>.copy.img, for a
//!                                              check against erofs-utils; with "pieces" at
//!                                              the end, of the disk that comes in pieces
//! dsa-release disk-in-pieces <image-dir> <out.img>
//!                                              writes the system disk whose long files begin
//!                                              with a piece, which pack-pieces.py publishes
//! dsa-release record-pieces <image-dir> <disk.img>
//!                                              records in its image.json what that disk's
//!                                              pieces are
//! dsa-release first-pieces <image-dir> <list> <out>
//!                                              writes which pieces of that disk have what the
//!                                              listed ones of the disk a host makes today
//!                                              have, for pack-pieces.py --first
//! dsa-release whose-pieces <image-dir> <disk.img> <first list> <needed list> <features> <table>
//!                                              writes which pieces some start may wait for where
//!                                              the recorded ones read those in the first list,
//!                                              which app each is of, and a table of the files
//! dsa-release disk-from-pieces <image-dir> <index> <bundles> <out.img>
//!                                              makes that disk again from what
//!                                              pack-pieces.py wrote, and checks every piece
//! dsa-release changed-pieces <older image-dir> <its index> <newer image-dir> <its index>
//!                                              says how much of the newer disk an update
//!                                              from the older one downloads
//! dsa-release program <version> <setup-url> <setup-file>
//!                                              prints the program list for a setup file
//! dsa-release sign <secret.key> <list.json>    writes <list.json>.sig
//! dsa-release verify <public-key> <list.json>  checks <list.json>.sig and the list
//! dsa-release verify-program <public-key> <program.json>
//!                                              the same, for the program list
//! ```
//!
//! The secret key is 32 bytes in hexadecimal. Keep it out of the repository; CI reads it
//! from a secret. The public key goes into the service's configuration.

use std::collections::BTreeSet;
use std::io::Read;
use std::path::Path;
use std::process::ExitCode;

use dsa_host_core::direct_mapped_disk::bundles::{self, Index, Published};
use dsa_host_core::direct_mapped_disk::{disk, files, reserve, ReadAt};
use dsa_host_core::update::manifest::{self, FileEntry, ImageEntry};
use dsa_host_core::update::program::{self, ProgramManifest, SetupFile, Version};
use dsx_files::folder::Sparse;
use dsx_files::pieces::{Sums, PIECE};
use ed25519_dalek::{Signer, SigningKey};
use sha2::{Digest, Sha256};

const USAGE: &str = "usage: dsa-release keygen <secret.key> | public-key <secret.key> | \
                     entry <version> <major> <build> <base-url> <file>... | \
                     image-entry <base-url> <image-dir> | direct-mapped <image-dir> | \
                     direct-mapped-partitions <image-dir> <out-dir> [pieces] | \
                     disk-in-pieces <image-dir> <out.img> | \
                     record-pieces <image-dir> <disk.img> | \
                     first-pieces <image-dir> <list> <out> | \
                     files-of-pieces <image-dir> <list> | \
                     whose-pieces <image-dir> <disk.img> <first list> <needed list> <features> <table> | \
                     disk-from-pieces <image-dir> <index> <bundles> <out.img> | \
                     changed-pieces <older image-dir> <its index> <newer image-dir> <its index> | \
                     program <version> <setup-url> <setup-file> | \
                     sign <secret.key> <list.json> | verify <public-key> <list.json> | \
                     verify-program <public-key> <program.json>";

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn read_key(path: &str) -> Result<SigningKey, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("reading {path}: {e}"))?;
    let text = text.trim();
    let mut seed = [0u8; 32];
    if text.len() != 64 {
        return Err(format!("{path} does not hold a 32-byte key in hexadecimal"));
    }
    for (i, byte) in seed.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&text[i * 2..i * 2 + 2], 16)
            .map_err(|_| format!("{path} does not hold a 32-byte key in hexadecimal"))?;
    }
    Ok(SigningKey::from_bytes(&seed))
}

fn keygen(path: &str) -> Result<String, String> {
    if Path::new(path).exists() {
        return Err(format!("{path} exists; a signing key is never overwritten"));
    }
    let mut seed = [0u8; 32];
    getrandom::getrandom(&mut seed).map_err(|e| format!("no random bytes: {e}"))?;
    std::fs::write(path, format!("{}\n", hex(&seed)))
        .map_err(|e| format!("writing {path}: {e}"))?;
    Ok(hex(SigningKey::from_bytes(&seed)
        .verifying_key()
        .as_bytes()))
}

fn entry(args: &[String]) -> Result<String, String> {
    let [version, major, build, base, files @ ..] = args else {
        return Err(USAGE.into());
    };
    if files.is_empty() {
        return Err("name at least one image file".into());
    }
    let image = ImageEntry {
        version: version.clone(),
        android_major: major
            .parse()
            .map_err(|_| format!("{major:?} is not a major version"))?,
        build: build
            .parse()
            .map_err(|_| format!("{build:?} is not a build number"))?,
        files: describe(base, files.iter().map(Path::new))?,
    };
    Ok(serde_json::to_string_pretty(&image).expect("an entry serialises"))
}

/// An entry for an image folder: the version and build come from its `image.json`, and
/// the files are `image.json`, its signature when it has one, and every file it names.
/// Anything else in the folder, such as the signed build inputs, is not part of the image.
fn image_entry(base: &str, dir: &str) -> Result<String, String> {
    let dir = Path::new(dir);
    let manifest_path = dir.join("image.json");
    let text = std::fs::read_to_string(&manifest_path)
        .map_err(|e| format!("reading {}: {e}", manifest_path.display()))?;
    let manifest: serde_json::Value = serde_json::from_str(&text)
        .map_err(|e| format!("{} is not JSON: {e}", manifest_path.display()))?;
    let field = |name: &str| {
        manifest
            .get(name)
            .ok_or_else(|| format!("{} has no {name}", manifest_path.display()))
    };
    let version = field("version")?
        .as_str()
        .ok_or("the version in image.json is not text")?
        .to_string();
    let android_major = field("android_major")?
        .as_u64()
        .and_then(|m| u32::try_from(m).ok())
        .ok_or("android_major in image.json is not a number")?;
    let build = field("build")?
        .as_u64()
        .ok_or("build in image.json is not a number")?;
    let mut names: Vec<String> = field("files")?
        .as_object()
        .ok_or("files in image.json is not an object")?
        .keys()
        .cloned()
        .collect();
    names.push("image.json".into());
    // image.json's signature, which the host checks before every boot, goes with it.
    let signature = dsa_host_core::verified_boot::SIGNATURE_FILE;
    if dir.join(signature).exists() {
        names.push(signature.into());
    }
    names.sort();
    let paths: Vec<_> = names.iter().map(|n| dir.join(n)).collect();
    let image = ImageEntry {
        version,
        android_major,
        build,
        files: describe(base, paths.iter().map(|p| p.as_path()))?,
    };
    Ok(serde_json::to_string_pretty(&image).expect("an entry serialises"))
}

/// Records in the image folder `dir`'s `image.json` what the host checks the disks it makes
/// from `system.vhdx` against: under `direct_mapped.system_disk` the uncompressed copy a
/// start maps (made here exactly as the host makes it, with the partitions
/// `direct_mapped.verified_partitions` names left as they are), and under `system_disk_raw`
/// the disk as it is, which hosts that attach raw disks copy out of the VHDX. The release list
/// signs `image.json` by its hash, so both are signed with it, and the download is unchanged.
fn direct_mapped(dir: &str) -> Result<String, String> {
    use dsa_host_core::direct_mapped_disk;
    use dsa_host_core::vhdx::open_disk;
    let dir = Path::new(dir);
    let manifest_path = dir.join("image.json");
    let text = std::fs::read_to_string(&manifest_path)
        .map_err(|e| format!("reading {}: {e}", manifest_path.display()))?;
    let mut manifest: serde_json::Value = serde_json::from_str(&text)
        .map_err(|e| format!("{} is not JSON: {e}", manifest_path.display()))?;
    let entry = manifest
        .get_mut("direct_mapped")
        .and_then(|e| e.as_object_mut())
        .ok_or(
            "image.json has no direct_mapped entry, so the image has no mount table for the copy",
        )?;
    let keep: Vec<String> = entry
        .get("verified_partitions")
        .and_then(|v| v.as_array())
        .map(|list| {
            list.iter()
                .filter_map(|n| n.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    let system = dir.join("system.vhdx");
    let started = std::time::Instant::now();
    let mut disk = open_disk(&system).map_err(|e| format!("opening {}: {e}", system.display()))?;
    let described = direct_mapped_disk::describe(disk.as_mut(), &keep)?;
    let copy_seconds = started.elapsed().as_secs_f64();
    entry.insert(
        "system_disk".into(),
        serde_json::to_value(&described).expect("serialises"),
    );
    // The disk as it is: every byte of the virtual disk, holes as zeroes.
    let started = std::time::Instant::now();
    let len = disk.len();
    let mut hash = Sha256::new();
    let mut buffer = vec![0u8; 4 << 20];
    let mut at = 0u64;
    while at < len {
        let take = (len - at).min(buffer.len() as u64) as usize;
        disk.read_exact_at(at, &mut buffer[..take])
            .map_err(|e| format!("reading {}: {e}", system.display()))?;
        hash.update(&buffer[..take]);
        at += take as u64;
    }
    let raw_seconds = started.elapsed().as_secs_f64();
    manifest["system_disk_raw"] = serde_json::json!({
        "bytes": len,
        "sha256": hex(&hash.finalize()),
    });
    let text = serde_json::to_string_pretty(&manifest).expect("serialises");
    std::fs::write(&manifest_path, format!("{text}\n"))
        .map_err(|e| format!("writing {}: {e}", manifest_path.display()))?;
    Ok(format!(
        "direct-mapped system disk: {} MiB (super {} MiB), SHA-256 {}, made in {copy_seconds:.1} s; \
         the disk as it is: {} MiB, hashed in {raw_seconds:.1} s",
        described.bytes >> 20,
        described.super_bytes >> 20,
        described.sha256,
        len >> 20
    ))
}

/// The `image.json` of the image folder `dir`.
fn manifest_of(dir: &Path) -> Result<serde_json::Value, String> {
    let text = std::fs::read(dir.join("image.json"));
    serde_json::from_slice(&text.map_err(|e| format!("reading image.json: {e}"))?)
        .map_err(|e| format!("image.json is not JSON: {e}"))
}

/// The system disk of the image folder `dir`, and how the copy of it is laid out.
fn planned(dir: &Path, in_pieces: bool) -> Result<(Box<dyn ReadAt>, disk::DiskPlan), String> {
    let manifest = manifest_of(dir)?;
    let keep: Vec<String> = manifest["direct_mapped"]["verified_partitions"]
        .as_array()
        .map(|list| {
            list.iter()
                .filter_map(|n| n.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    let system = dir.join("system.vhdx");
    let mut dev = dsa_host_core::vhdx::open_disk(&system)
        .map_err(|e| format!("opening {}: {e}", system.display()))?;
    let plan = match in_pieces {
        true => disk::plan_in_pieces(dev.as_mut(), &keep)?,
        false => disk::plan(dev.as_mut(), &keep)?,
    };
    Ok((dev, plan))
}

/// Writes the system disk of the image folder `dir` that comes in pieces to `out`.
fn disk_in_pieces(dir: &str, out: &str) -> Result<String, String> {
    let (mut dev, plan) = planned(Path::new(dir), true)?;
    let why = |e: std::io::Error| format!("writing {out}: {e}");
    let mut file =
        std::io::BufWriter::with_capacity(4 << 20, std::fs::File::create_new(out).map_err(why)?);
    for index in 0..plan.units().len() {
        plan.write_unit(dev.as_mut(), index, &mut file, &|| false)?;
    }
    std::io::Write::flush(&mut file).map_err(why)?;
    // What the kernel's command line needs, beside what the index says.
    Ok(
        serde_json::json!({ "bytes": plan.disk_bytes, "super_bytes": plan.super_bytes })
            .to_string(),
    )
}

/// Records in the `image.json` of the image folder `dir` what the pieces of `disk` are, which
/// [`disk_in_pieces`] wrote of that image.
fn record_pieces(dir: &str, disk: &str) -> Result<String, String> {
    let dir = Path::new(dir);
    let (_, plan) = planned(dir, true)?;
    let mut file = std::fs::File::open(disk).map_err(|e| format!("opening {disk}: {e}"))?;
    let sums = Sums::of(&mut file).map_err(|e| format!("reading {disk}: {e}"))?;
    if sums.length() != plan.disk_bytes {
        return Err(format!("{disk} is not the disk of this image"));
    }
    let mut manifest = manifest_of(dir)?;
    let said = Published::of(&sums, plan.super_bytes);
    manifest[bundles::KEY] = serde_json::to_value(&said).expect("serialises");
    let text = serde_json::to_string_pretty(&manifest).expect("serialises");
    let path = dir.join("image.json");
    std::fs::write(&path, format!("{text}\n"))
        .map_err(|e| format!("writing {}: {e}", path.display()))?;
    Ok(format!(
        "the list of its {} pieces is {}",
        sums.count(),
        said.pieces_sha256
    ))
}

/// The pieces in `list` are those of the disk that a host makes today, as the kernel's process said them.
fn first_pieces(dir: &str, list: &str, out: &str) -> Result<String, String> {
    let dir = Path::new(dir);
    let (today, in_pieces) = (planned(dir, false)?.1, planned(dir, true)?.1);
    let text = std::fs::read_to_string(list).map_err(|e| format!("reading {list}: {e}"))?;
    let pieces: Result<Vec<u64>, _> = text.split_whitespace().map(str::parse).collect();
    let pieces = pieces.map_err(|e| format!("{list} is not a list of pieces: {e}"))?;
    if pieces.iter().any(|piece| piece * PIECE >= today.disk_bytes) {
        return Err(format!("{list} is of another disk"));
    }
    let first = today.moved(&in_pieces, &pieces);
    let text: String = first.iter().map(|piece| format!("{piece}\n")).collect();
    std::fs::write(out, text).map_err(|e| format!("writing {out}: {e}"))?;
    Ok(format!(
        "{} pieces of today's disk are in {} of the other",
        pieces.len(),
        first.len()
    ))
}

/// The pieces whose numbers the file `list` has.
fn listed(list: &str) -> Result<BTreeSet<u64>, String> {
    let text = std::fs::read_to_string(list).map_err(|e| format!("reading {list}: {e}"))?;
    let pieces: Result<_, _> = text.split_whitespace().map(str::parse).collect();
    pieces.map_err(|e| format!("{list} is not a list of pieces: {e}"))
}

/// Says which files the pieces in `list` are of, on the disk in pieces of the image in `dir`.
fn files_of_pieces(dir: &str, list: &str) -> Result<String, String> {
    let plan = planned(Path::new(dir), true)?.1;
    let pieces = listed(list)?;
    let (files, own) = (plan.files(), plan.own());
    let mut said = Vec::new();
    for piece in &pieces {
        let one = BTreeSet::from([*piece]);
        let its = own.iter().chain(&files).filter(|file| file.is_in(&one));
        // Many small files are in one piece: each may be the one that was read.
        let names: Vec<&str> = its.map(|file| &*file.path).take(12).collect();
        said.push(format!("piece {piece}: {}", names.join(", ")));
    }
    Ok(said.join("\n"))
}

/// Writes which pieces some start may wait for, where the recorded ones read those in `first`, to `needed`, which app
/// each piece is of to `features`, and what is known of each file to `table`: for the disk in pieces `disk` of the image
/// in `dir`. Says how much of the disk that is.
fn whose_pieces(
    [dir, disk]: [&str; 2],
    first: &str,
    [needed, features, table]: [&str; 3],
) -> Result<String, String> {
    let plan = planned(Path::new(dir), true)?.1;
    let opened = std::fs::File::open(disk).map_err(|e| format!("opening {disk}: {e}"))?;
    let mut opened = std::io::BufReader::new(opened);
    let write = |path: &str, bytes: &[u8]| {
        std::fs::write(path, bytes).map_err(|e| format!("writing {path}: {e}"))
    };
    let list = files::features(&plan, &mut opened)?;
    write(features, &list)?;
    let (default_apps, missing) =
        files::default_apps(list).map_err(|e| format!("the list of the apps: {e}"))?;
    let missing = match missing.is_empty() {
        true => String::new(),
        false => format!("\nnot in the image: {}", missing.join(", ")),
    };
    let read = listed(first)?;
    let parts = reserve::parts(&plan, &mut opened);
    let all = reserve::reserve(&parts, &read);
    let text: String = all.iter().map(|piece| format!("{piece}\n")).collect();
    write(needed, text.as_bytes())?;
    write(table, reserve::table(&parts, &read, &all).as_bytes())?;
    let mib = files::mib;
    let of_kinds: Vec<String> = (reserve::sums(&parts, &read, &all).into_iter())
        .map(|(kind, [added, left_out])| {
            format!(
                "{kind}: {} MiB more, {} MiB left out",
                added >> 20,
                left_out >> 20
            )
        })
        .collect();
    Ok(format!(
        "recorded starts read: {} MiB\nwith what another start may wait for: {} MiB\n{}\nthe default apps: {} MiB, {} \
         MiB of them with the first{missing}\nthe disk: {} MiB",
        mib(&read),
        mib(&all),
        of_kinds.join("\n"),
        mib(&default_apps),
        mib(&default_apps.intersection(&all).copied().collect()),
        plan.disk_bytes >> 20
    ))
}

/// The index that pack-pieces.py wrote at `path` for the image in `dir`.
fn index_at(dir: &str, path: &str) -> Result<Index, String> {
    let of = Published::read(&manifest_of(Path::new(dir))?)
        .ok_or_else(|| format!("the image.json in {dir} says nothing of a disk in pieces"))?;
    let mut file = std::fs::File::open(path).map_err(|e| format!("opening {path}: {e}"))?;
    Index::read(&mut file, &of).map_err(|e| format!("{path}: {e}"))
}

fn disk_from_pieces(dir: &str, index: &str, bundles: &str, out: &str) -> Result<String, String> {
    let index = index_at(dir, index)?;
    let file = std::fs::File::open(bundles).map_err(|e| format!("opening {bundles}: {e}"))?;
    let why = |e: std::io::Error| format!("writing {out}: {e}");
    let made = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .open(out)
        .and_then(|file| Sparse::of(file, index.length()))
        .map_err(why)?;
    index
        .write_disk(&std::sync::Mutex::new(file), &made)
        .map_err(why)?;
    Ok(format!("wrote {} MiB into {out}", index.length() >> 20))
}

fn changed_pieces(older: [&str; 2], newer: [&str; 2]) -> Result<String, String> {
    let (older, newer) = (index_at(older[0], older[1])?, index_at(newer[0], newer[1])?);
    let changed = newer.changed(&older);
    let bundles: std::collections::BTreeSet<usize> = changed
        .iter()
        .filter_map(|piece| newer.bundle_of(*piece))
        .collect();
    let download: u64 = bundles
        .iter()
        .filter_map(|bundle| newer.place(*bundle))
        .map(|place| place.end - place.start)
        .sum();
    Ok(format!(
        "{} of {} pieces are not in the older disk; the {} bundles with them are {:.1} MiB",
        changed.len(),
        newer.sums().count(),
        bundles.len(),
        download as f64 / f64::from(1 << 20)
    ))
}

/// Writes each erofs partition of the image folder `dir`'s system disk, and the copy the host
/// makes of it, into `out`, so a check can compare the two with erofs-utils.
fn direct_mapped_partitions(dir: &str, out: &str, in_pieces: bool) -> Result<String, String> {
    let out = Path::new(out);
    let (mut dev, plan) = planned(Path::new(dir), in_pieces)?;
    std::fs::create_dir_all(out).map_err(|e| format!("creating {}: {e}", out.display()))?;
    let mut names = Vec::new();
    for index in plan.copied() {
        let name = plan.partitions[index].name.clone();
        let write = |path: std::path::PathBuf| {
            std::fs::File::create(&path)
                .map(|f| std::io::BufWriter::with_capacity(4 << 20, f))
                .map_err(|e| format!("creating {}: {e}", path.display()))
        };
        let mut original = write(out.join(format!("{name}.original.img")))?;
        plan.write_original(dev.as_mut(), index, &mut original)?;
        std::io::Write::flush(&mut original).map_err(|e| e.to_string())?;
        let mut copy = write(out.join(format!("{name}.copy.img")))?;
        plan.write_copied(dev.as_mut(), index, &mut copy)?;
        std::io::Write::flush(&mut copy).map_err(|e| e.to_string())?;
        names.push(name);
    }
    Ok(format!("wrote {} into {}", names.join(", "), out.display()))
}

/// The list's description of each file: its name, where it will be served, size and hash.
fn describe<'a>(
    base: &str,
    files: impl Iterator<Item = &'a Path>,
) -> Result<Vec<FileEntry>, String> {
    let mut entries = Vec::new();
    for path in files {
        let file = path.display().to_string();
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .ok_or_else(|| format!("{file} has no file name"))?;
        let (size, sha256) = measure(path)?;
        entries.push(FileEntry {
            url: format!("{}/{name}", base.trim_end_matches('/')),
            name,
            size,
            sha256,
        });
    }
    Ok(entries)
}

/// The size of the file at `path` and its SHA-256 in hexadecimal.
fn measure(path: &Path) -> Result<(u64, String), String> {
    let file = path.display().to_string();
    let mut reader = std::fs::File::open(path).map_err(|e| format!("opening {file}: {e}"))?;
    let mut hash = Sha256::new();
    let mut size = 0u64;
    let mut buffer = vec![0u8; 1 << 20];
    loop {
        let n = reader
            .read(&mut buffer)
            .map_err(|e| format!("reading {file}: {e}"))?;
        if n == 0 {
            break;
        }
        hash.update(&buffer[..n]);
        size += n as u64;
    }
    Ok((size, hex(&hash.finalize())))
}

/// The program list offering `version`, installed by the setup file at `path`, which
/// will be served at `url`.
fn program_list(version: &str, url: &str, path: &str) -> Result<String, String> {
    Version::parse(version)?;
    let (size, sha256) = measure(Path::new(path))?;
    let list = ProgramManifest {
        format: program::FORMAT,
        version: version.to_string(),
        setup: SetupFile {
            url: url.to_string(),
            size,
            sha256,
        },
    };
    Ok(serde_json::to_string_pretty(&list).expect("a program list serialises"))
}

/// Reads `<list>` and `<list>.sig`.
fn read_signed(list: &str) -> Result<(Vec<u8>, String), String> {
    let bytes = std::fs::read(list).map_err(|e| format!("reading {list}: {e}"))?;
    let sig_path = format!("{list}.sig");
    let signature =
        std::fs::read_to_string(&sig_path).map_err(|e| format!("reading {sig_path}: {e}"))?;
    Ok((bytes, signature))
}

fn run(args: &[String]) -> Result<String, String> {
    match args {
        [command, key] if command == "keygen" => keygen(key),
        [command, key] if command == "public-key" => {
            Ok(hex(read_key(key)?.verifying_key().as_bytes()))
        }
        [command, rest @ ..] if command == "entry" => entry(rest),
        [command, base, dir] if command == "image-entry" => image_entry(base, dir),
        [command, dir] if command == "direct-mapped" => direct_mapped(dir),
        [command, dir, out] if command == "direct-mapped-partitions" => {
            direct_mapped_partitions(dir, out, false)
        }
        [command, dir, out, how] if command == "direct-mapped-partitions" && how == "pieces" => {
            direct_mapped_partitions(dir, out, true)
        }
        [command, dir, out] if command == "disk-in-pieces" => disk_in_pieces(dir, out),
        [command, dir, disk] if command == "record-pieces" => record_pieces(dir, disk),
        [command, dir, list, out] if command == "first-pieces" => first_pieces(dir, list, out),
        [command, dir, list] if command == "files-of-pieces" => files_of_pieces(dir, list),
        [command, dir, disk, first, needed, features, table] if command == "whose-pieces" => {
            whose_pieces([dir, disk], first, [needed, features, table])
        }
        [command, dir, index, bundles, out] if command == "disk-from-pieces" => {
            disk_from_pieces(dir, index, bundles, out)
        }
        [command, older, its, newer, own] if command == "changed-pieces" => {
            changed_pieces([older, its], [newer, own])
        }
        [command, key, list] if command == "sign" => {
            let bytes = std::fs::read(list).map_err(|e| format!("reading {list}: {e}"))?;
            let signature = hex(&read_key(key)?.sign(&bytes).to_bytes());
            let out = format!("{list}.sig");
            std::fs::write(&out, format!("{signature}\n"))
                .map_err(|e| format!("writing {out}: {e}"))?;
            Ok(format!("wrote {out}"))
        }
        [command, version, url, setup] if command == "program" => program_list(version, url, setup),
        [command, public, list] if command == "verify-program" => {
            let (bytes, signature) = read_signed(list)?;
            let key = manifest::parse_key(public).map_err(|e| e.to_string())?;
            let list = program::verify(&bytes, &signature, &[key])
                .map_err(|e| e.text(program::PRODUCT))?;
            Ok(format!(
                "signed and valid: DSA {}, setup {} ({} bytes)",
                list.version, list.setup.url, list.setup.size
            ))
        }
        [command, public, list] if command == "verify" => {
            let (bytes, signature) = read_signed(list)?;
            let key = manifest::parse_key(public).map_err(|e| e.to_string())?;
            let list = manifest::verify(&bytes, &signature, &[key]).map_err(|e| e.to_string())?;
            Ok(format!(
                "signed and valid: {} images, supported Android {:?}",
                list.images.len(),
                list.supported_majors
            ))
        }
        _ => Err(USAGE.into()),
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(output) => {
            println!("{output}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("dsa-release: {error}");
            ExitCode::FAILURE
        }
    }
}
