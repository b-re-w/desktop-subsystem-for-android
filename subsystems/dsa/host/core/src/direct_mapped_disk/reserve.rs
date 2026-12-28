//! What stays of an image's disk as it was downloaded, so that Android starts without a connection.
//!
//! Two starts of the same Android do not read the same, so what recorded starts read is not all that the next one may
//! wait for. This says what else that may be, by the image's files, and leaves out what no start waits for:
//!
//! - What is an app's. Which apps wake after a start is another each time, and one that waits for a part of itself
//!   holds nobody else up. Those that do ([`holds_others_up`]) count as Android itself.
//! - What is for something that this guest cannot do ([`NOT_FOR_THIS_GUEST`]).
//!
//! An APEX is a file system in a file, so its files are looked at one by one. Most of what is in one is never opened.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt::Write as _;
use std::io::{self, Read, Seek, SeekFrom};
use std::ops::Range;

use dsx_files::file_pieces::Placed;
use dsx_files::pieces::PIECE;

use super::disk::DiskPlan;
use super::files::{app_of, Disk};
use crate::apk_info::holds_others_up;
use crate::apk_info::zip::Archive;
use crate::arm_translation::google::ext4::{Ext4, Kind};

/// A file of at most so many bytes is there whether a recorded start read it or not: there are many, any program may
/// open one, and all of them are small together.
const SMALL: u64 = 256 << 10;

/// What a path has that is of no use to this guest, and why.
const NOT_FOR_THIS_GUEST: [(&str, &str); 7] = [
    ("/com.android.virt.apex", "virtual machines"),
    ("/trusty_vm/", "virtual machines"),
    ("/com.android.vndk.v", "vendors of older releases"),
    ("/vulkan.pastel.so", "a driver that is not chosen"),
    ("/libLLVM_android.so", "RenderScript of apps"),
    ("/libclang_rt.asan", "programs that look for memory errors"),
    ("/hwasan/", "programs that look for memory errors"),
];

/// Why something is in what stays, or is not.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum What {
    /// The file system itself is made of it.
    Own,
    /// What an APEX has beside its files.
    Around,
    File,
    App,
    Other(&'static str),
}

/// A file of the disk, or of an APEX on it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Part {
    pub path: String,
    /// Where its bytes are on the disk.
    places: Vec<Range<u64>>,
    what: What,
    /// The pieces of the APEX that it is in.
    within: Option<Range<u64>>,
}

impl Part {
    fn size(&self) -> u64 {
        self.places.iter().map(|one| one.end - one.start).sum()
    }

    fn pieces(&self) -> BTreeSet<u64> {
        let each = self.places.iter().filter(|one| !one.is_empty());
        each.flat_map(pieces_in).collect()
    }

    /// How many of its bytes are in `pieces`.
    fn bytes_in(&self, pieces: &BTreeSet<u64>) -> u64 {
        let of = |place: &Range<u64>| -> u64 {
            let some = pieces.range(pieces_in(place));
            some.map(|piece| {
                let piece = piece * PIECE..(piece + 1) * PIECE;
                place.end.min(piece.end) - place.start.max(piece.start)
            })
            .sum()
        };
        self.places.iter().map(of).sum()
    }
}

fn place_of(file: &Placed) -> Range<u64> {
    file.start..file.start + file.size
}

fn pieces_in(place: &Range<u64>) -> Range<u64> {
    place.start / PIECE..place.end.div_ceil(PIECE)
}

/// The part `place` of a disk, as a file.
struct Within<'a> {
    disk: &'a mut dyn Disk,
    place: Range<u64>,
    at: u64,
}

impl Read for Within<'_> {
    fn read(&mut self, into: &mut [u8]) -> io::Result<usize> {
        let from = self.place.start.saturating_add(self.at);
        let left = usize::try_from(self.place.end.saturating_sub(from)).unwrap_or(usize::MAX);
        let most = left.min(into.len());
        self.disk.seek(SeekFrom::Start(from))?;
        let read = self.disk.read(&mut into[..most])?;
        self.at += read as u64;
        Ok(read)
    }
}

impl Seek for Within<'_> {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let from = match to {
            SeekFrom::Start(at) => Some(at),
            SeekFrom::End(by) => (self.place.end - self.place.start).checked_add_signed(by),
            SeekFrom::Current(by) => self.at.checked_add_signed(by),
        };
        self.at = from.ok_or(io::ErrorKind::InvalidInput)?;
        Ok(self.at)
    }
}

/// What the file at `path` is, where the apps in the folders `held` hold others up.
fn what_of(path: &str, held: &BTreeSet<String>) -> What {
    let other = NOT_FOR_THIS_GUEST
        .iter()
        .find(|(some, _)| path.contains(some));
    if let Some((_, why)) = other {
        return What::Other(why);
    }
    match app_of(path) {
        Some(app) if !held.contains(app) => What::App,
        _ => What::File,
    }
}

/// The files of an APEX, each with where it is on the disk, and the folders of its apps that hold others up.
type Inside = (Vec<(String, Vec<Range<u64>>)>, BTreeSet<String>);

/// The files in the APEX at `apex` of the disk. `None` for one whose content is not there
/// as it is: a compressed one, or one of another file system.
fn files_in(disk: &mut dyn Disk, apex: &Range<u64>) -> Option<Inside> {
    let place = apex.clone();
    let mut archive = Archive::open(Within {
        disk: &mut *disk,
        place,
        at: 0,
    })
    .ok()?;
    let entry = archive.entry("apex_payload.img")?.clone();
    let (method, offset, length) = archive.data_span(&entry).ok()?;
    drop(archive);
    if method != 0 {
        return None;
    }
    let from = apex.start + offset;
    let mut inside = Ext4::open(Within {
        disk,
        place: from..from + length,
        at: 0,
    })
    .ok()?;
    let (mut found, mut held) = (Vec::new(), BTreeSet::new());
    let mut left = vec![(2, String::new())];
    while let Some((number, path)) = left.pop() {
        let inode = inside.inode(number).ok()?;
        match inode.kind() {
            Kind::Folder => {
                let entries = inside.list(&inode).ok()?;
                left.extend(
                    entries
                        .into_iter()
                        .map(|(name, one)| (one, format!("{path}/{name}"))),
                );
            }
            Kind::File => {
                if let Some(app) = app_of(&path).filter(|_| path.ends_with(".apk")) {
                    let apk = inside.read(&inode).ok()?;
                    if holds_others_up(io::Cursor::new(apk)).unwrap_or(true) {
                        held.insert(app.to_owned());
                    }
                }
                let places = inside.places(&inode).ok()?;
                let on_disk = places
                    .into_iter()
                    .map(|one| from + one.start..from + one.end);
                found.push((path, on_disk.collect()));
            }
            Kind::Link | Kind::Other => {}
        }
    }
    Some((found, held))
}

/// What `whole` has beside `parts`.
fn around(whole: &Range<u64>, parts: impl Iterator<Item = Range<u64>>) -> Vec<Range<u64>> {
    let mut parts: Vec<_> = parts.collect();
    parts.sort_unstable_by_key(|one| one.start);
    let mut rest = Vec::new();
    let mut at = whole.start;
    for part in parts {
        if part.start > at {
            rest.push(at..part.start);
        }
        at = at.max(part.end);
    }
    if at < whole.end {
        rest.push(at..whole.end);
    }
    rest
}

/// The path of a file without the name of its partition.
fn in_partition(path: &str) -> &str {
    path.find('/').map_or("", |at| &path[at..])
}

/// Every file of the disk `disk`, which `plan` laid out, those in each APEX among them.
pub fn parts(plan: &DiskPlan, disk: &mut dyn Disk) -> Vec<Part> {
    let mut all: Vec<Part> = plan
        .own()
        .into_iter()
        .map(|one| Part {
            places: vec![place_of(&one)],
            path: one.path,
            what: What::Own,
            within: None,
        })
        .collect();
    let files = plan.files();
    let mut held = BTreeSet::new();
    for file in files.iter().filter(|file| file.path.ends_with(".apk")) {
        let Some(app) = app_of(in_partition(&file.path)) else {
            continue;
        };
        let apk = Within {
            disk: &mut *disk,
            place: place_of(file),
            at: 0,
        };
        // One that cannot be read may be anything.
        if holds_others_up(apk).unwrap_or(true) {
            held.insert(app.to_owned());
        }
    }
    for file in files {
        let place = place_of(&file);
        let what = what_of(in_partition(&file.path), &held);
        let is_opened = file.path.ends_with(".apex") && what == What::File;
        let files = is_opened.then(|| files_in(disk, &place)).flatten();
        let Some((files, held)) = files else {
            all.push(Part {
                path: file.path,
                places: vec![place],
                what,
                within: None,
            });
            continue;
        };
        let within = Some(pieces_in(&place));
        let of_files = files.iter().flat_map(|(_, places)| places.iter().cloned());
        all.push(Part {
            path: format!("{}!", file.path),
            places: around(&place, of_files),
            what: What::Around,
            within: within.clone(),
        });
        all.extend(files.into_iter().map(|(path, places)| Part {
            what: what_of(&path, &held),
            path: format!("{}!{path}", file.path),
            places,
            within: within.clone(),
        }));
    }
    all
}

/// The pieces of the disk of `parts` that a start may wait for where recorded ones read `read`, with those.
///
/// A small file is in a piece with others, and any of them may be what was read of it. So one that has pieces for itself
/// was read when one of those was.
pub fn reserve(parts: &[Part], read: &BTreeSet<u64>) -> BTreeSet<u64> {
    let each: Vec<BTreeSet<u64>> = parts.iter().map(Part::pieces).collect();
    let mut shared: HashMap<u64, u32> = HashMap::new();
    for piece in each.iter().flatten() {
        *shared.entry(*piece).or_default() += 1;
    }
    let mut all = read.clone();
    for (part, pieces) in parts.iter().zip(&each) {
        let is_open = part
            .within
            .as_ref()
            .is_none_or(|apex| read.range(apex.clone()).next().is_some());
        let stays = match part.what {
            What::Own => true,
            What::Around => is_open,
            What::App | What::Other(_) => false,
            What::File if part.size() <= SMALL => is_open,
            What::File => {
                let mut alone = pieces.iter().filter(|piece| shared[*piece] == 1).peekable();
                match alone.peek().is_some() {
                    true => alone.any(|piece| read.contains(piece)),
                    false => !pieces.is_disjoint(read),
                }
            }
        };
        if stays {
            all.extend(pieces);
        }
    }
    all
}

/// What is known of each file, for who decides on the rules and for who looks for what did not come: how long it is, how
/// much of it recorded starts read and how much is there beside that, both in bytes, what it is, and its pieces.
pub fn table(parts: &[Part], read: &BTreeSet<u64>, all: &BTreeSet<u64>) -> String {
    let more: BTreeSet<u64> = all.difference(read).copied().collect();
    let mut rows: Vec<_> = parts
        .iter()
        .map(|part| (part.bytes_in(&more), part.bytes_in(read), part))
        .collect();
    rows.sort_by(|one, two| (two.0, two.1, &one.2.path).cmp(&(one.0, one.1, &two.2.path)));
    let mut text = String::from("path\tsize\tread\tadded\twhat\tpieces\n");
    for (added, was_read, part) in rows {
        let what = match part.what {
            What::Own => "the file system itself",
            What::Around => "around an APEX's files",
            What::File => "file",
            What::App => "app",
            What::Other(why) => why,
        };
        let places = part.places.iter().map(pieces_in);
        let pieces: Vec<String> = places
            .map(|it| format!("{}-{}", it.start, it.end))
            .collect();
        // Writing to a text does not fail.
        let _ = writeln!(
            text,
            "{}\t{}\t{was_read}\t{added}\t{what}\t{}",
            part.path,
            part.size(),
            pieces.join(",")
        );
    }
    text
}

/// How much of the disk is of each kind beside what recorded starts read: what stays and what does not, in bytes.
pub fn sums(
    parts: &[Part],
    read: &BTreeSet<u64>,
    all: &BTreeSet<u64>,
) -> BTreeMap<&'static str, [u64; 2]> {
    let more: BTreeSet<u64> = all.difference(read).copied().collect();
    let mut sums = BTreeMap::new();
    for part in parts {
        let kind = match part.what {
            What::Own | What::Around => "the file systems themselves",
            What::File => "files",
            What::App => "apps",
            What::Other(_) => "not for this guest",
        };
        let added = part.bytes_in(&more);
        let sum: &mut [u64; 2] = sums.entry(kind).or_default();
        sum[0] += added;
        sum[1] += part.size() - added - part.bytes_in(read);
    }
    sums
}

#[cfg(test)]
mod tests {
    use super::*;

    fn part(path: &str, place: Range<u64>, within: Option<Range<u64>>) -> Part {
        let inside = path.rsplit('!').next().unwrap();
        let place = place.start * PIECE / 4..place.end * PIECE / 4;
        Part {
            path: path.into(),
            places: vec![place],
            what: what_of(inside, &BTreeSet::from(["/app/Agent".to_owned()])),
            within,
        }
    }

    #[test]
    fn x_fr37_what_a_start_may_wait_for_is_kept_and_no_app_and_nothing_that_was_not_opened() {
        // In quarters of a piece. The second and the third have their last and first pieces in common with others.
        let parts = [
            part("/lib64/read.so", 0..40, None),
            part("/lib64/beside.so", 40..81, None),
            part("/etc/small", 81..84, None),
            part("/app/Clock/Clock.odex", 84..124, None),
            part("/app/Other/Other.apk", 124..164, None),
            part("/lib64/libLLVM_android.so", 164..204, None),
            part("/lib64/never.so", 204..244, None),
            part("/app/Agent/Agent.odex", 244..284, None),
        ];
        // The first, and the piece that the second has together with the small one.
        let read = BTreeSet::from([3, 20, 22, 32, 42, 70]);
        let stays = reserve(&parts, &read);
        let mut wanted: BTreeSet<u64> = (0..10).collect();
        wanted.extend(61..71);
        wanted.extend(&read);
        assert_eq!(stays, wanted);
        let table = table(&parts, &read, &stays);
        let first: Vec<&str> = table.lines().nth(1).unwrap().split('\t').collect();
        let added = (9 * PIECE).to_string();
        assert_eq!(first[..1], ["/app/Agent/Agent.odex"]);
        assert_eq!(
            first[1..4],
            [(10 * PIECE).to_string(), PIECE.to_string(), added]
        );
        assert_eq!(first[4..], ["file", "61-71"]);
        let sums = sums(&parts, &read, &stays);
        assert_eq!(sums["files"][0], 18 * PIECE);
        assert_eq!(sums["not for this guest"], [0, 9 * PIECE]);
    }

    #[test]
    fn x_fr37_the_files_of_an_apex_are_looked_at_one_by_one() {
        let apex = Some(0..40);
        let parts = [
            part("a.apex!/lib64/used.so", 4..44, apex.clone()),
            part("a.apex!/lib64/unused.so", 44..84, apex.clone()),
            part("a.apex!/etc/small", 84..85, apex),
            part("b.apex!/etc/small", 160..161, Some(40..80)),
        ];
        let stays = reserve(&parts, &BTreeSet::from([5]));
        assert_eq!(stays, (1..11).chain([21]).collect());
    }

    #[test]
    fn x_nfr11_an_apex_says_where_its_files_are() {
        use crate::arm_translation::google::ext4::fixture::{image, Item};
        let long = vec![7u8; 9000];
        let payload = image(&[
            Item::File("lib64/long.so", 0o644, &long),
            Item::File("etc/short", 0o644, b"short"),
            Item::Link("etc/link", "short"),
            // It says nothing of itself, so it may be one that others wait for.
            Item::File("app/A/A.apk", 0o644, b"broken"),
        ]);
        let whole = crate::apk_info::fixture::archive(
            &[
                ("apex_manifest.pb", &b"manifest"[..]),
                ("apex_payload.img", &payload),
            ],
            b"",
        );
        // It is somewhere on the disk.
        let mut disk = vec![1u8; 5000];
        disk.extend(&whole);
        disk.extend([1u8; 5000]);
        let place = 5000..5000 + whole.len() as u64;
        let (mut files, held) =
            files_in(&mut io::Cursor::new(&disk), &place).expect("it is an APEX");
        files.sort_by(|one, two| one.0.cmp(&two.0));
        let names: Vec<&str> = files.iter().map(|(path, _)| &**path).collect();
        assert_eq!(names, ["/app/A/A.apk", "/etc/short", "/lib64/long.so"]);
        assert!(held.contains("/app/A"));
        for (at, content) in [(1, &b"short"[..]), (2, &long)] {
            let from = usize::try_from(files[at].1[0].start).unwrap();
            assert_eq!(&disk[from..from + content.len()], content);
        }
        let rest = around(
            &place,
            files.iter().flat_map(|(_, places)| places.iter().cloned()),
        );
        let of_files: u64 = files
            .iter()
            .flat_map(|it| &it.1)
            .map(|it| it.end - it.start)
            .sum();
        let of_rest: u64 = rest.iter().map(|it| it.end - it.start).sum();
        assert_eq!(of_files + of_rest, whole.len() as u64);
        // One that is compressed is no such file.
        assert!(files_in(&mut io::Cursor::new(vec![0u8; 9000]), &(0..9000)).is_none());
    }
}
