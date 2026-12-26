//! What tarballs say of a file beside its path, owner and times: the keys that GNU tar and bsdtar put into
//! the extended headers.

use std::io::{self, Read};

use super::erofs::{show, About};
use super::tar::{decimal, Extra, BLOCK};
use super::wrong;

/// The longest list of a sparse file's parts taken, and the longest line of it.
const MOST_PARTS: u64 = 1 << 20;
const LONGEST_LINE: usize = 20;

/// Whether `key` says nothing that a disk keeps: the number and the device that a file had where it
/// came from, when it was made there, and flags of file systems of BSD.
pub fn is_left(key: &[u8]) -> bool {
    key.starts_with(b"GNU.sparse.")
        || matches!(
            key,
            b"LIBARCHIVE.creationtime"
                | b"LIBARCHIVE.symlinktype"
                | b"SCHILY.dev"
                | b"SCHILY.ino"
                | b"SCHILY.nlink"
                | b"SCHILY.realsize"
                | b"SCHILY.fflags"
                | b"RHT.security.selinux"
                | b"hdrcharset"
                | b"charset"
        )
}

/// Adds what `key` says to the attributes of a file. `false` for a key that nothing here knows.
pub fn attribute(about: &mut About, key: &[u8], value: &[u8]) -> io::Result<bool> {
    let (name, value) = if let Some(name) = key.strip_prefix(b"SCHILY.xattr.") {
        (name.to_vec(), value.to_vec())
    } else if let Some(name) = key.strip_prefix(b"LIBARCHIVE.xattr.") {
        (plain_name(name)?, base64(value)?)
    } else {
        match key {
            b"SCHILY.acl.access" => (b"system.posix_acl_access".to_vec(), acl(value)?),
            b"SCHILY.acl.default" => (b"system.posix_acl_default".to_vec(), acl(value)?),
            _ => return Ok(false),
        }
    };
    if value.len() > usize::from(u16::MAX) {
        return Err(wrong(format!("the attribute {} is too long", show(&name))));
    }
    // bsdtar writes each attribute both ways.
    about.attributes.retain(|(known, _)| *known != name);
    about.attributes.push((name, value));
    Ok(true)
}

/// A name whose special characters are `%` and two hexadecimal digits.
fn plain_name(name: &[u8]) -> io::Result<Vec<u8>> {
    let mut plain = Vec::new();
    let mut left = name;
    while let [first, rest @ ..] = left {
        left = rest;
        if *first != b'%' {
            plain.push(*first);
            continue;
        }
        let digits = (rest.get(..2))
            .and_then(|digits| std::str::from_utf8(digits).ok())
            .and_then(|digits| u8::from_str_radix(digits, 16).ok())
            .ok_or_else(|| wrong(format!("{} names no attribute", show(name))))?;
        plain.push(digits);
        left = &rest[2..];
    }
    Ok(plain)
}

fn base64(text: &[u8]) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::with_capacity(text.len() / 4 * 3);
    let (mut held, mut bits) = (0u32, 0);
    for letter in text.iter().filter(|letter| **letter != b'=') {
        let value = match letter {
            b'A'..=b'Z' => letter - b'A',
            b'a'..=b'z' => letter - b'a' + 26,
            b'0'..=b'9' => letter - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return Err(wrong("the tarball is broken: an attribute is no base64")),
        };
        held = held << 6 | u32::from(value);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            bytes.push((held >> bits) as u8);
        }
    }
    Ok(bytes)
}

/// A POSIX ACL as Linux keeps it, from its text: `user::rwx,user:name:r--:1000,group::r-x,mask::r--`
/// and so on. The number of a user or a group is the last field, or in the place of the name.
fn acl(text: &[u8]) -> io::Result<Vec<u8>> {
    const NOBODY: u32 = u32::MAX;
    let text = String::from_utf8_lossy(text);
    let broken = || wrong(format!("{text} is no access list"));
    let mut entries = Vec::new();
    for entry in text.split([',', '\n']) {
        let entry = entry.split('#').next().unwrap_or_default().trim();
        if entry.is_empty() {
            continue;
        }
        let entry = entry.strip_prefix("default:").unwrap_or(entry);
        let fields: Vec<&str> = entry.split(':').collect();
        let [kind, who, rights, number @ ..] = fields.as_slice() else {
            return Err(broken());
        };
        let tag: u16 = match (*kind, who.is_empty()) {
            ("user" | "u", true) => 1,
            ("user" | "u", false) => 2,
            ("group" | "g", true) => 4,
            ("group" | "g", false) => 8,
            ("mask" | "m", true) => 0x10,
            ("other" | "o", true) => 0x20,
            _ => return Err(broken()),
        };
        let id = match who.is_empty() {
            true => NOBODY,
            false => (number.first().unwrap_or(who).parse()).map_err(|_| broken())?,
        };
        let mut allowed = 0u16;
        for right in rights.chars() {
            allowed |= match right {
                'r' => 4,
                'w' => 2,
                'x' => 1,
                '-' => 0,
                _ => return Err(broken()),
            };
        }
        entries.push((tag, id, allowed));
    }
    entries.sort_unstable();
    let mut bytes = 2u32.to_le_bytes().to_vec();
    for (tag, id, allowed) in entries {
        bytes.extend(tag.to_le_bytes());
        bytes.extend(allowed.to_le_bytes());
        bytes.extend(id.to_le_bytes());
    }
    Ok(bytes)
}

/// The size of a file with holes, and its name when that is not the header's.
pub type Holes<'a> = (u64, Option<&'a Vec<u8>>);

/// The length and the name of a file whose holes are left out, when the extended header `given` says
/// that they are: GNU's third way to say it, the one that bsdtar writes too.
pub fn has_holes(given: &Extra) -> io::Result<Option<Holes<'_>>> {
    let said = |key: &str| given.get(key.as_bytes());
    if !given.keys().any(|key| key.starts_with(b"GNU.sparse.")) {
        return Ok(None);
    }
    let is_known = said("GNU.sparse.major").is_some_and(|major| major == b"1")
        && said("GNU.sparse.minor").is_some_and(|minor| minor == b"0");
    let size = said("GNU.sparse.realsize").filter(|_| is_known);
    let Some(size) = size else {
        return Err(wrong(
            "the tarball leaves out the holes of a file in a way not known here: \
             GNU tar writes the known one with --format=posix",
        ));
    };
    Ok(Some((decimal(size)?, said("GNU.sparse.name"))))
}

/// Reads what a file of `size` bytes has beside its holes, where each part begins and how long it is,
/// from the beginning of its `data`. The parts themselves follow there.
pub fn parts(data: &mut dyn Read, size: u64) -> io::Result<Vec<(u64, u64)>> {
    let mut taken = 0;
    let mut number = || -> io::Result<u64> {
        let mut line = Vec::new();
        loop {
            let mut byte = [0];
            data.read_exact(&mut byte)?;
            taken += 1;
            match byte[0] {
                b'\n' => return decimal(&line),
                digit if line.len() < LONGEST_LINE => line.push(digit),
                _ => return Err(wrong("the tarball is broken: a part of a file is none")),
            }
        }
    };
    let count = number()?;
    if count > MOST_PARTS {
        return Err(wrong("a file of the tarball has more holes than are taken"));
    }
    let mut parts = Vec::new();
    let mut end = 0;
    for _ in 0..count {
        let (at, length) = (number()?, number()?);
        let past = at.checked_add(length).filter(|past| *past <= size);
        match past {
            Some(past) if at >= end => end = past,
            _ => return Err(wrong("the tarball is broken: a file's parts overlap")),
        }
        parts.push((at, length));
    }
    let rest = usize::next_multiple_of(taken, BLOCK) - taken;
    data.read_exact(&mut [0; BLOCK][..rest])?;
    Ok(parts)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn l_fr14_an_access_list_is_kept_as_linux_has_it() {
        // As bsdtar writes it, with the numbers at the end, and as GNU tar does, without names.
        for text in [
            "user::rw-,group::r--,mask::rwx,user:lisa:rwx:1000,other::r--",
            "user::rw-\nuser:1000:rwx\ngroup::r--\nmask::rwx\nother::r--\n",
        ] {
            let bytes = acl(text.as_bytes()).unwrap();
            let none = [0xff; 4];
            let wanted = [
                &[2, 0, 0, 0, 1, 0, 6, 0][..],
                &none,
                &[2, 0, 7, 0, 0xe8, 3, 0, 0, 4, 0, 4, 0],
                &none,
                &[0x10, 0, 7, 0],
                &none,
                &[0x20, 0, 4, 0],
                &none,
            ]
            .concat();
            assert_eq!(bytes, wanted, "{text}");
        }
        for text in ["user:lisa:rwx", "user::rwz", "nobody::r--", "mask"] {
            assert!(acl(text.as_bytes()).is_err(), "{text}");
        }
    }

    #[test]
    fn l_fr14_an_attribute_that_comes_twice_is_kept_once() {
        let mut about = About::default();
        assert!(attribute(&mut about, b"SCHILY.xattr.user.a=b", b"\0\n").unwrap());
        assert!(attribute(&mut about, b"LIBARCHIVE.xattr.user.a%3Db", b"AAo=").unwrap());
        assert_eq!(about.attributes, [(b"user.a=b".to_vec(), b"\0\n".to_vec())]);
        assert!(!attribute(&mut about, b"NEW.thing", b"").unwrap());
        assert!(attribute(&mut about, b"LIBARCHIVE.xattr.user.%3", b"").is_err());
    }

    #[test]
    fn l_fr14_the_parts_of_a_file_are_read_and_a_broken_list_is_refused() {
        let mut data = b"2\n2\n3\n9\n1\n".to_vec();
        data.resize(BLOCK, 0);
        data.extend(b"abcd");
        let mut from = &data[..];
        assert_eq!(parts(&mut from, 12).unwrap(), [(2, 3), (9, 1)]);
        assert_eq!(from, b"abcd");
        for list in ["1\n10\n3\n", "2\n5\n3\n2\n1\n", "9999999\n", "x\n"] {
            let mut data = list.as_bytes().to_vec();
            data.resize(BLOCK, 0);
            assert!(parts(&mut &data[..], 12).is_err(), "{list}");
        }
    }
}
