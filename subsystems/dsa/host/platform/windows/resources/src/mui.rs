//! Language files (`.mui`): how one signed program shows another name and icon at each of its
//! names on disk, with not a byte of it changed.
//!
//! A program that says so in a resource of its own ([`program_config`]) has Windows look for its
//! words and pictures in `<language>\<file name>.mui` beside the name it is opened by, before it
//! takes those of the program itself. The file holds resources and no code ([`language_file`]).
//! Windows takes it only for the program it was made for: both carry the same mark, which the
//! program's resource gives.

use crate::{Kind, Resource, LANG_EN_US};

/// The type of the resource both files say this in, and its one number.
const TYPE: Kind = Kind::Name("MUI");
const ID: u16 = 1;

/// The folder beside a program its language files are in, and the language they are of: the one
/// Windows takes when it has no file of the user's own language.
pub const LANGUAGE_FOLDER: &str = "en-US";

const SIGNATURE: u32 = 0xFECD_FECD;
const OF_A_PROGRAM: u32 = 0x11;
const OF_A_LANGUAGE_FILE: u32 = 0x12;
/// The program says itself in which language its last resort is.
const LAST_RESORT_NAMED: u32 = 2;
/// Where in the resource its texts and lists begin, and where the two marks are.
const HEADER: usize = 132;
const MARKS: std::ops::Range<usize> = 28..60;
const LISTS: usize = 84;

/// The lists of the resource, in their order.
#[derive(Default)]
struct Lists<'a> {
    kept: &'a [u16],
    by_language: &'a [u16],
    language: Option<&'a str>,
    last_resort: Option<&'a str>,
}

fn config(file: u32, last_resort: u32, marks: &[u8], lists: &Lists<'_>) -> Vec<u8> {
    let numbers = |all: &[u16]| -> Vec<u8> {
        (all.iter())
            .flat_map(|kind| u32::from(*kind).to_le_bytes())
            .collect()
    };
    // Windows' own files name this type with room left behind it.
    let mut own = crate::utf16z("MUI");
    own.extend([0; 6]);
    let by_name = match lists.by_language.is_empty() {
        true => Vec::new(),
        false => own.clone(),
    };
    let text = |text: Option<&str>| text.map(crate::utf16z).unwrap_or_default();
    let parts = [
        own,
        numbers(lists.kept),
        by_name,
        numbers(lists.by_language),
        text(lists.language),
        text(lists.last_resort),
    ];

    let mut out = vec![0; HEADER];
    let mut places = Vec::new();
    for part in &parts {
        if part.is_empty() {
            places.extend([0; 8]);
            continue;
        }
        crate::pad(&mut out, 8);
        places.extend((out.len() as u32).to_le_bytes());
        places.extend((part.len() as u32).to_le_bytes());
        out.extend(part);
    }
    crate::pad(&mut out, 8);
    let size = out.len() as u32;
    for (at, word) in [SIGNATURE, size, 0x0001_0000, 0, file, 0, last_resort]
        .into_iter()
        .enumerate()
    {
        out[4 * at..4 * at + 4].copy_from_slice(&word.to_le_bytes());
    }
    out[MARKS].copy_from_slice(marks);
    out[LISTS..HEADER].copy_from_slice(&places);
    out
}

/// Sixteen bytes that differ between any two builds: FNV-1a over `text`, from two beginnings. They
/// tell a file made for another build apart, and are no protection against anyone.
fn mark(text: &str) -> [u8; 16] {
    let half = |begin: u64| {
        text.bytes().fold(begin, |sum, byte| {
            (sum ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01B3)
        })
    };
    let mut mark = [0; 16];
    mark[..8].copy_from_slice(&half(0xCBF2_9CE4_8422_2325).to_le_bytes());
    mark[8..].copy_from_slice(&half(0x9AE1_6A3B_2F90_404F).to_le_bytes());
    mark
}

/// The resource that has Windows take the resources of the types `by_language` of the program
/// `program` in `version` from a language file, where there is one. The program holds resources of
/// the types `kept`, which are shown where there is none: a type is in both lists when the program
/// has one of its own to show.
///
/// The program's own resources of the types in `by_language` must be in English (US). Windows
/// takes one of no language before it looks for a file.
pub fn program_config(program: &str, version: &str, by_language: &[u16], kept: &[u16]) -> Resource {
    let marks = [
        mark(&format!("{program} for its languages")),
        mark(&format!("{program} {version}")),
    ]
    .concat();
    let lists = Lists {
        kept,
        by_language,
        last_resort: Some(LANGUAGE_FOLDER),
        ..Lists::default()
    };
    Resource {
        kind: TYPE,
        id: ID,
        language: LANG_EN_US,
        data: config(OF_A_PROGRAM, LAST_RESORT_NAMED, &marks, &lists),
    }
}

/// The language file with `resources` for the program whose resource is `program_config`
/// ([`config_of`] reads it from the program): a library with nothing in it to run.
pub fn language_file(program_config: &[u8], resources: &[Resource]) -> Result<Vec<u8>, String> {
    let word = |at: usize| {
        (program_config.get(at..at + 4)).map(|word| u32::from_le_bytes(word.try_into().unwrap()))
    };
    if word(0) != Some(SIGNATURE) || word(16) != Some(OF_A_PROGRAM) || program_config.len() < HEADER
    {
        return Err("the program does not say that it has language files".into());
    }
    let mut kinds: Vec<u16> = (resources.iter())
        .map(|resource| match resource.kind {
            Kind::Number(kind) => Ok(kind),
            Kind::Name(kind) => Err(format!("a language file holds no resource of type {kind}")),
        })
        .collect::<Result<_, _>>()?;
    kinds.sort_unstable();
    kinds.dedup();
    let lists = Lists {
        kept: &kinds,
        language: Some(LANGUAGE_FOLDER),
        ..Lists::default()
    };
    let own = Resource {
        kind: TYPE,
        id: ID,
        language: LANG_EN_US,
        data: config(OF_A_LANGUAGE_FILE, 0, &program_config[MARKS], &lists),
    };
    let all: Vec<&Resource> = resources.iter().chain([&own]).collect();
    library(&all)
}

/// The resource [`program_config`] made, from the bytes of the program's file.
pub fn config_of(program: &[u8]) -> Result<Vec<u8>, String> {
    let reader = Reader(program);
    (reader.find(TYPE, ID)?)
        .map(<[u8]>::to_vec)
        .ok_or_else(|| "the program does not say that it has language files".into())
}

/// The resource `id` of the type `kind` in `file`, the bytes of a program or a language file, in
/// whichever language it is first there. `None` when there is none.
pub fn resource(file: &[u8], kind: Kind, id: u16) -> Result<Option<&[u8]>, String> {
    Reader(file).find(kind, id)
}

/// How far apart the parts of a program are in memory and in its file.
const IN_MEMORY: usize = 0x1000;
const IN_FILE: usize = 0x200;

/// A 32-bit library for any processor with `resources` and nothing else, as Windows' own language
/// files are.
fn library(resources: &[&Resource]) -> Result<Vec<u8>, String> {
    let data = directory(resources, IN_MEMORY as u32)?;
    let mut file = vec![0; 0x40];
    file[..2].copy_from_slice(b"MZ");
    file[0x3C] = 0x40;
    let mut put = |bytes: &[u8]| file.extend_from_slice(bytes);
    let in_file = data.len().next_multiple_of(IN_FILE) as u32;
    let in_memory = data.len().next_multiple_of(IN_MEMORY) as u32;

    put(b"PE\0\0");
    put(&0x014Cu16.to_le_bytes());
    put(&1u16.to_le_bytes()); // one section
    put(&[0; 12]); // no time, no symbols
    put(&224u16.to_le_bytes());
    // A library that can run on 32-bit computers.
    put(&0x2102u16.to_le_bytes());

    put(&0x010Bu16.to_le_bytes());
    put(&[0; 2]);
    for word in [
        0, // code
        in_file,
        0,
        0, // no entry point
        IN_MEMORY as u32,
        IN_MEMORY as u32,
        0x1000_0000,
        IN_MEMORY as u32,
        IN_FILE as u32,
        // The versions, each in two halves: Windows 6.0, none of the image, the subsystem's 6.0.
        6,
        0,
        6,
        0,
        IN_MEMORY as u32 + in_memory,
        IN_FILE as u32,
        0,
    ] {
        put(&u32::to_le_bytes(word));
    }
    put(&2u16.to_le_bytes()); // for windows
    put(&0x0540u16.to_le_bytes()); // may be moved, holds no code to call, no handlers
    for word in [0x4_0000u32, 0x1000, 0x10_0000, 0x1000, 0, 16] {
        put(&word.to_le_bytes());
    }
    for table in 0..16 {
        let (at, size) = match table {
            2 => (IN_MEMORY as u32, data.len() as u32),
            _ => (0, 0),
        };
        put(&at.to_le_bytes());
        put(&size.to_le_bytes());
    }

    put(b".rsrc\0\0\0");
    for word in [
        data.len() as u32,
        IN_MEMORY as u32,
        in_file,
        IN_FILE as u32,
        0,
        0,
        0,
        0x4000_0040, // read, data
    ] {
        put(&word.to_le_bytes());
    }
    file.resize(IN_FILE, 0);
    file.extend(data);
    file.resize(file.len().next_multiple_of(IN_FILE), 0);
    Ok(file)
}

/// The tree of `resources` by type, number and language, for a section that is at `base`.
fn directory(resources: &[&Resource], base: u32) -> Result<Vec<u8>, String> {
    use std::collections::BTreeMap;
    type Languages<'a> = BTreeMap<u16, &'a [u8]>;
    // Windows searches each table by halves, names first and then numbers, both ascending.
    let mut tree: BTreeMap<(bool, &str, u16), BTreeMap<u16, Languages<'_>>> = BTreeMap::new();
    for resource in resources {
        let kind = match resource.kind {
            Kind::Name(name) => (false, name, 0),
            Kind::Number(number) => (true, "", number),
        };
        let languages = (tree.entry(kind).or_default())
            .entry(resource.id)
            .or_default();
        if (languages.insert(resource.language, &resource.data)).is_some() {
            return Err(format!(
                "two resources of one type, number and language: {:?} {}",
                resource.kind, resource.id
            ));
        }
    }

    const TABLE: usize = 16;
    const ENTRY: usize = 8;
    const FURTHER: u32 = 0x8000_0000;
    let table = |names: usize, numbers: usize| {
        let mut head = vec![0; 12];
        head.extend((names as u16).to_le_bytes());
        head.extend((numbers as u16).to_le_bytes());
        head
    };
    let kinds = TABLE + ENTRY * tree.len();
    let ids: usize = tree.values().map(|ids| TABLE + ENTRY * ids.len()).sum();
    let languages: usize = (tree.values())
        .flat_map(BTreeMap::values)
        .map(|languages| TABLE + ENTRY * languages.len())
        .sum();
    // The tables of the three levels, then where each resource is, then the names, then the bytes.
    let leaves = kinds + ids + languages;
    let names = leaves + 16 * resources.len();
    let (mut first, mut second, mut third) = (Vec::new(), Vec::new(), Vec::new());
    let (mut places, mut texts, mut bytes) = (Vec::new(), Vec::new(), Vec::new());
    for name in tree.keys().filter(|kind| !kind.0).map(|kind| kind.1) {
        texts.extend((name.encode_utf16().count() as u16).to_le_bytes());
        texts.extend(name.encode_utf16().flat_map(u16::to_le_bytes));
    }
    let begin = (names + texts.len()).next_multiple_of(8);

    let named = tree.keys().filter(|kind| !kind.0).count();
    first.extend(table(named, tree.len() - named));
    let mut name_at = names;
    for ((numbered, name, number), of_kind) in &tree {
        let key = match numbered {
            true => u32::from(*number),
            false => {
                let at = name_at as u32 | FURTHER;
                name_at += 2 + 2 * name.encode_utf16().count();
                at
            }
        };
        first.extend(key.to_le_bytes());
        first.extend(((kinds + second.len()) as u32 | FURTHER).to_le_bytes());
        second.extend(table(0, of_kind.len()));
        for (id, of_id) in of_kind {
            second.extend(u32::from(*id).to_le_bytes());
            second.extend(((kinds + ids + third.len()) as u32 | FURTHER).to_le_bytes());
            third.extend(table(0, of_id.len()));
            for (language, data) in of_id {
                third.extend(u32::from(*language).to_le_bytes());
                third.extend(((leaves + places.len()) as u32).to_le_bytes());
                crate::pad(&mut bytes, 8);
                places.extend((base + (begin + bytes.len()) as u32).to_le_bytes());
                places.extend((data.len() as u32).to_le_bytes());
                places.extend([0; 8]);
                bytes.extend_from_slice(data);
            }
        }
    }
    let mut out = [first, second, third, places, texts].concat();
    out.resize(begin, 0);
    out.extend(bytes);
    Ok(out)
}

/// Reads the resources of a program's file, without trusting a number in it.
struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn bytes(&self, at: usize, length: usize) -> Result<&'a [u8], String> {
        (at.checked_add(length))
            .and_then(|end| self.0.get(at..end))
            .ok_or_else(|| "the program's file ends too early".to_string())
    }

    fn half(&self, at: usize) -> Result<usize, String> {
        let bytes = self.bytes(at, 2)?;
        Ok(u16::from_le_bytes([bytes[0], bytes[1]]).into())
    }

    fn word(&self, at: usize) -> Result<usize, String> {
        let bytes = self.bytes(at, 4)?;
        Ok(u32::from_le_bytes(bytes.try_into().unwrap()) as usize)
    }

    /// The first resource with the number `id` of the type `kind`, in whichever language.
    fn find(&self, kind: Kind, id: u16) -> Result<Option<&'a [u8]>, String> {
        let head = self.word(0x3C)?;
        if self.bytes(0, 2)? != b"MZ" || self.bytes(head, 4)? != b"PE\0\0" {
            return Err("the file is no program".into());
        }
        let sections = self.half(head + 6)?;
        let optional = head + 24;
        let tables = match self.half(optional)? {
            0x10B => optional + 96,
            0x20B => optional + 112,
            _ => return Err("the file is a program of an unknown kind".into()),
        };
        let first = optional + self.half(head + 20)?;
        let in_file = |address: usize| -> Result<usize, String> {
            for section in (0..sections).map(|number| first + 40 * number) {
                let begin = self.word(section + 12)?;
                let size = self.word(section + 16)?;
                if (begin..begin + size).contains(&address) {
                    return Ok(address - begin + self.word(section + 20)?);
                }
            }
            Err("the program's file names a place that is not in it".into())
        };
        let at = self.word(tables + 16)?;
        if at == 0 {
            return Ok(None);
        }
        let root = in_file(at)?;
        const OFFSET: usize = 0x7FFF_FFFF;
        let entry = |table: usize, wanted: &dyn Fn(usize) -> Result<bool, String>| {
            let count = self.half(root + table + 12)? + self.half(root + table + 14)?;
            for at in (0..count).map(|number| root + table + 16 + 8 * number) {
                if wanted(self.word(at)?)? {
                    return Ok(Some(self.word(at + 4)? & OFFSET));
                }
            }
            Ok::<_, String>(None)
        };
        let of_kind = |key: usize| match kind {
            Kind::Number(number) => Ok(key == usize::from(number)),
            Kind::Name(_) if key <= OFFSET => Ok(false),
            Kind::Name(name) => {
                let at = root + (key & OFFSET);
                let text = self.bytes(at + 2, 2 * self.half(at)?)?;
                Ok(text == &crate::utf16z(name)[..2 * name.encode_utf16().count()])
            }
        };
        let Some(ids) = entry(0, &of_kind)? else {
            return Ok(None);
        };
        let Some(languages) = entry(ids, &|key| Ok(key == usize::from(id)))? else {
            return Ok(None);
        };
        let Some(place) = entry(languages, &|_| Ok(true))? else {
            return Ok(None);
        };
        let (at, size) = (self.word(root + place)?, self.word(root + place + 4)?);
        self.bytes(in_file(at)?, size).map(Some)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{RT_GROUP_ICON, RT_ICON, RT_RCDATA, RT_VERSION};

    fn words(data: &[u8], at: usize, count: usize) -> Vec<u32> {
        (data[at..at + 4 * count].chunks(4))
            .map(|word| u32::from_le_bytes(word.try_into().unwrap()))
            .collect()
    }

    fn resource(kind: Kind, id: u16, data: &[u8]) -> Resource {
        Resource {
            kind,
            id,
            language: LANG_EN_US,
            data: data.to_vec(),
        }
    }

    /// The numbers are those of a program and a language file that come with Windows.
    #[test]
    fn fr37_a_program_says_what_its_language_files_hold() {
        let made = program_config("dsa-process", "1.3.0", &[3, 14, 16], &[3, 14, 16]);
        assert_eq!((made.kind, made.id), (Kind::Name("MUI"), 1));
        let data = made.data;
        assert_eq!(
            words(&data, 0, 7),
            [0xFECD_FECD, data.len() as u32, 0x1_0000, 0, 0x11, 0, 2]
        );
        assert_eq!(
            words(&data, 84, 12),
            [136, 14, 152, 12, 168, 14, 184, 12, 0, 0, 200, 12]
        );
        assert_eq!(words(&data, 152, 3), [3, 14, 16]);
        assert_eq!(words(&data, 184, 3), [3, 14, 16]);
        assert_eq!(data[200..212], *crate::utf16z("en-US"));
        assert_eq!(data.len(), 216);
    }

    #[test]
    fn fr37_a_language_file_is_of_one_build_of_one_program() {
        let marks = |program: &str, version: &str| {
            program_config(program, version, &[3], &[3]).data[MARKS].to_vec()
        };
        let one = marks("dsa-process", "1.3.0");
        assert_ne!(one, marks("dsa-process", "1.3.1"));
        assert_ne!(one, marks("dsa-app-window", "1.3.0"));
        assert_eq!(one, marks("dsa-process", "1.3.0"));

        let program = program_config("dsa-process", "1.3.0", &[3, 16], &[16]);
        let made =
            language_file(&program.data, &[resource(RT_VERSION, 1, b"words")]).expect("a file");
        let own = config_of(&made).expect("its own resource");
        assert_eq!(own[MARKS], program.data[MARKS]);
        assert_eq!(words(&own, 16, 1), [0x12]);
        assert_eq!(
            words(&own, 84, 12),
            [136, 14, 152, 4, 0, 0, 0, 0, 160, 12, 0, 0]
        );
        assert_eq!(words(&own, 152, 1), [16]);
        assert_eq!(own.len(), 176);
    }

    #[test]
    fn fr37_a_language_file_holds_every_resource_and_nothing_to_run() {
        let program = program_config("dsa-app-window", "1.3.0", &[3, 10, 14, 16], &[3, 14, 16]);
        let all = [
            resource(RT_RCDATA, 2, &[7; 4097]),
            resource(RT_ICON, 1, b"a picture"),
            resource(RT_GROUP_ICON, 1, b"its list"),
            resource(RT_VERSION, 1, b"the name"),
            resource(RT_RCDATA, 1, b"a drawing"),
        ];
        let made = language_file(&program.data, &all).expect("a file");
        for one in &all {
            let found = Reader(&made).find(one.kind, one.id).unwrap();
            assert_eq!(
                found,
                Some(one.data.as_slice()),
                "{:?} {}",
                one.kind,
                one.id
            );
        }
        assert_eq!(Reader(&made).find(RT_ICON, 2), Ok(None));
        let head = 0x40;
        // No entry point, no code, a library, whole parts.
        assert_eq!(words(&made, head + 24 + 16, 1), [0]);
        assert_eq!(words(&made, head + 24 + 4, 1), [0]);
        assert_ne!(made[head + 23] & 0x20, 0);
        assert_eq!(made.len() % IN_FILE, 0);
    }

    #[test]
    fn nfr5_a_file_that_is_no_program_is_refused() {
        assert!(config_of(b"").is_err());
        assert!(config_of(&[b'M'; 600]).is_err());
        assert!(language_file(b"short", &[]).is_err());
        let program = program_config("dsa-process", "1.3.0", &[16], &[16]);
        let whole = language_file(&program.data, &[resource(RT_VERSION, 1, b"name")]).unwrap();
        for length in 0..whole.len() {
            // Cut anywhere, it is refused or read, and never a crash.
            let _ = config_of(&whole[..length]);
        }
        let twice = [resource(RT_ICON, 1, b"a"), resource(RT_ICON, 1, b"b")];
        assert!(language_file(&program.data, &twice).is_err());
    }
}
