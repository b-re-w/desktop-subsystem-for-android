//! Writes the headers of a tarball: the form POSIX describes, with an extended header for every file,
//! since a plain one has no nanoseconds and no attributes. GNU tar and bsdtar read it, and [`super::tar`].

const BLOCK: usize = 512;

pub enum Kind<'a> {
    Folder,
    /// Its bytes follow the header: only `parts`, in their order, where each begins and how long it is.
    File {
        size: u64,
        parts: &'a [(u64, u64)],
    },
    Link(&'a [u8]),
    /// Another name of the file at this path, which came before.
    Same(&'a [u8]),
    Character(u32, u32),
    Block(u32, u32),
    Pipe,
}

pub struct Entry<'a> {
    /// Without a `/` at its beginning.
    pub path: &'a [u8],
    pub mode: u32,
    pub uid: u32,
    pub gid: u32,
    pub seconds: i64,
    pub nanoseconds: u32,
    pub attributes: &'a [(Vec<u8>, Vec<u8>)],
    /// Keys that the caller has for itself ([`super::tar::Own`]). Other programs leave a key out that they
    /// do not know.
    pub marks: &'a [&'a str],
    pub kind: Kind<'a>,
}

/// What is before a file's bytes, and how many zeros are after them.
pub fn header(entry: &Entry<'_>) -> (Vec<u8>, usize) {
    let mut extra = Vec::new();
    let mut map = Vec::new();
    let (mut kind, mut target, mut device, mut stored) = (b'0', &b""[..], (0, 0), 0);
    match entry.kind {
        Kind::Folder => kind = b'5',
        Kind::File { size, parts } => {
            stored = parts.iter().map(|(_, length)| length).sum();
            if stored != size {
                record(&mut extra, "GNU.sparse.major", b"1");
                record(&mut extra, "GNU.sparse.minor", b"0");
                record(&mut extra, "GNU.sparse.name", entry.path);
                record(
                    &mut extra,
                    "GNU.sparse.realsize",
                    size.to_string().as_bytes(),
                );
                map.extend(format!("{}\n", parts.len()).into_bytes());
                for (at, length) in parts {
                    map.extend(format!("{at}\n{length}\n").into_bytes());
                }
                map.resize(map.len().next_multiple_of(BLOCK), 0);
                stored += map.len() as u64;
            }
        }
        Kind::Link(to) => (kind, target) = (b'2', to),
        Kind::Same(to) => (kind, target) = (b'1', to),
        Kind::Character(major, minor) => (kind, device) = (b'3', (major, minor)),
        Kind::Block(major, minor) => (kind, device) = (b'4', (major, minor)),
        Kind::Pipe => kind = b'6',
    }
    record(&mut extra, "path", entry.path);
    if !target.is_empty() {
        record(&mut extra, "linkpath", target);
    }
    record(&mut extra, "size", stored.to_string().as_bytes());
    record(&mut extra, "uid", entry.uid.to_string().as_bytes());
    record(&mut extra, "gid", entry.gid.to_string().as_bytes());
    record(&mut extra, "mtime", time(entry).as_bytes());
    for (name, value) in entry.attributes {
        let mut key = b"SCHILY.xattr.".to_vec();
        key.extend(name);
        record_of(&mut extra, &key, value);
    }
    for mark in entry.marks {
        record(&mut extra, mark, b"1");
    }

    let mut bytes = block(
        b"PaxHeader",
        0o644,
        extra.len() as u64,
        b'x',
        b"",
        entry,
        (0, 0),
    );
    bytes.extend(&extra);
    bytes.resize(bytes.len().next_multiple_of(BLOCK), 0);
    let name = match entry.kind {
        // A program that does not know the holes makes a file of another name.
        Kind::File { .. } if !map.is_empty() => b"GNUSparseFile.0",
        _ => entry.path,
    };
    bytes.extend(block(
        name,
        entry.mode & 0o7777,
        stored,
        kind,
        target,
        entry,
        device,
    ));
    bytes.extend(map);
    let rest = stored.wrapping_neg() % BLOCK as u64;
    (bytes, rest as usize)
}

/// The end of a tarball: a last extended header, of no file, has the keys `marks` of all of it.
pub fn end(marks: &[&str]) -> Vec<u8> {
    let mut bytes = Vec::new();
    if !marks.is_empty() {
        let mut extra = Vec::new();
        for mark in marks {
            record(&mut extra, mark, b"1");
        }
        let none = Entry {
            path: b"",
            mode: 0,
            uid: 0,
            gid: 0,
            seconds: 0,
            nanoseconds: 0,
            attributes: &[],
            marks: &[],
            kind: Kind::Folder,
        };
        let length = extra.len() as u64;
        bytes = block(b"PaxHeader", 0o644, length, b'g', b"", &none, (0, 0));
        bytes.extend(extra);
        bytes.resize(bytes.len().next_multiple_of(BLOCK), 0);
    }
    bytes.resize(bytes.len() + 2 * BLOCK, 0);
    bytes
}

/// A header of one block. What does not fit in it is in the extended header, whose word counts.
fn block(
    name: &[u8],
    mode: u32,
    size: u64,
    kind: u8,
    target: &[u8],
    entry: &Entry<'_>,
    device: (u32, u32),
) -> Vec<u8> {
    let mut header = vec![0; BLOCK];
    let short = |text: &[u8]| text[..text.len().min(100)].to_vec();
    let mut put = |at: usize, bytes: &[u8]| header[at..at + bytes.len()].copy_from_slice(bytes);
    // The most a field of so many digits says is said of a number that is too large for it.
    let octal = |value: u64, digits: usize| {
        let value = value.min((1 << (3 * digits)) - 1);
        format!("{value:0digits$o}\0").into_bytes()
    };
    put(0, &short(name));
    put(100, &octal(mode.into(), 7));
    put(108, &octal(entry.uid.into(), 7));
    put(116, &octal(entry.gid.into(), 7));
    put(124, &octal(size, 11));
    put(136, &octal(entry.seconds.max(0) as u64, 11));
    put(148, b"        ");
    put(156, &[kind]);
    put(157, &short(target));
    put(257, b"ustar\x0000");
    put(329, &octal(device.0.into(), 7));
    put(337, &octal(device.1.into(), 7));
    let sum: u32 = header.iter().map(|byte| u32::from(*byte)).sum();
    header[148..156].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());
    header
}

/// Seconds since 1970 with nine digits after the point. Before 1970 the nanoseconds still count on.
fn time(entry: &Entry<'_>) -> String {
    let all = i128::from(entry.seconds) * 1_000_000_000 + i128::from(entry.nanoseconds);
    let sign = if all < 0 { "-" } else { "" };
    let all = all.unsigned_abs();
    format!("{sign}{}.{:09}", all / 1_000_000_000, all % 1_000_000_000)
}

fn record(extra: &mut Vec<u8>, key: &str, value: &[u8]) {
    record_of(extra, key.as_bytes(), value);
}

/// Adds `<length> <key>=<value>` and the end of a line, where the length counts its own digits.
fn record_of(extra: &mut Vec<u8>, key: &[u8], value: &[u8]) {
    let rest = key.len() + value.len() + 3;
    let mut length = rest + 1;
    while length.to_string().len() + rest != length {
        length = length.to_string().len() + rest;
    }
    extra.extend(format!("{length} ").into_bytes());
    extra.extend(key);
    extra.push(b'=');
    extra.extend(value);
    extra.push(b'\n');
}
