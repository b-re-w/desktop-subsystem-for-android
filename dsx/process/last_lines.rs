//! The last lines the guest's programs wrote, past the end of the kernel's process, for the next
//! boot and for the user.
//!
//! The starter of the kernel's process keeps them in a file of the user's of [`SIZE`] bytes, which
//! that process maps ([`OPTION`]). The guest's programs write to it through the guest's kernel
//! (`/dev/pmsg0`) as to a ring, with no call of the host's: it is the host's cache of the file. So
//! the lines are there however the process ends, and also when the starter goes with it.
//! Before a start the starter puts in what the kernel is to find of the boot before
//! ([`LastLines::begin`]).

#[cfg_attr(windows, path = "last_lines.mingw.rs")]
#[cfg_attr(unix, path = "last_lines.posix.rs")]
mod host;

use std::fs::File;
use std::io::{Result, Seek, SeekFrom, Write};

#[cfg(windows)]
use crate::contain::Contained;

/// The option of the kernel's program that names the file, or [`ON_INPUT`].
pub const OPTION: &str = "--last-lines";
/// In place of the file's name: the host's number of the open file comes on the input, after the
/// keys of the disks. For a file the program itself may not open.
pub const ON_INPUT: &str = "-";

/// The length of the file (`struct hosted_last_lines` in the kernel's `asm/host.h`).
pub const SIZE: usize = 64 << 10;
/// What comes before the text: how much was written, and the lengths of the two texts of the boot
/// before.
const HEAD: usize = 16;
/// How much text there is room for.
pub const ROOM: usize = SIZE - HEAD;
/// In place of how much was written: the kernel did not come to use it.
const NONE_WRITTEN: u64 = u64::MAX;

/// The starter's side.
pub struct LastLines(File);

impl LastLines {
    /// The lines in `file`, which is open for reading and writing, and which may be new.
    pub fn new(file: File) -> LastLines {
        LastLines(file)
    }

    /// What the guest's programs wrote in the boot that had the file last, oldest first. The
    /// first line may have lost its beginning. None when no kernel wrote there.
    pub fn left(&self) -> Result<Option<Vec<u8>>> {
        Ok(in_order(&self.held()?))
    }

    /// The programs' lines the next boot is to find: what [`LastLines::left`] gives, or, when no
    /// kernel came to use the file, those that were put in for it.
    pub fn for_next(&self) -> Result<Vec<u8>> {
        let held = self.held()?;
        Ok(in_order(&held)
            .or_else(|| put_in(&held))
            .unwrap_or_default())
    }

    fn held(&self) -> Result<Vec<u8>> {
        use std::io::Read;
        let mut file = &self.0;
        file.seek(SeekFrom::Start(0))?;
        let mut held = Vec::with_capacity(SIZE);
        file.take(SIZE as u64).read_to_end(&mut held)?;
        Ok(held)
    }

    /// Makes the file ready for the next boot, which finds the last of the `console` and the
    /// lines of the `programs` of the boot before. Both fit in [`ROOM`] together, or what does
    /// not is cut off.
    pub fn begin(&self, console: &[u8], programs: &[u8]) -> Result<()> {
        let console = &console[..console.len().min(ROOM)];
        let programs = &programs[..programs.len().min(ROOM - console.len())];
        let mut held = Vec::with_capacity(SIZE);
        held.extend(NONE_WRITTEN.to_ne_bytes());
        held.extend((console.len() as u32).to_ne_bytes());
        held.extend((programs.len() as u32).to_ne_bytes());
        held.extend(console);
        held.extend(programs);
        held.resize(SIZE, 0);
        let mut file = &self.0;
        file.set_len(SIZE as u64)?;
        file.seek(SeekFrom::Start(0))?;
        file.write_all(&held)
    }

    /// Opens the file for `kernel`, which was told [`ON_INPUT`], and writes its number there on
    /// the program's `input`.
    #[cfg(windows)]
    pub fn give(&self, kernel: &Contained, input: &mut File) -> Result<()> {
        let given = host::open_for(&self.0, kernel);
        // The program waits for a number: 0 is no file, and it goes on without.
        let number = given.as_ref().map_or(0, |number| *number);
        input.write_all(&number.to_ne_bytes())?;
        given.map(|_| ())
    }
}

/// The programs' lines of the boot before in `held`, which no kernel used.
fn put_in(held: &[u8]) -> Option<Vec<u8>> {
    let length = |at: usize| {
        let bytes = held.get(at..at + 4)?.try_into().ok()?;
        Some(u32::from_ne_bytes(bytes) as usize)
    };
    let (console, programs) = (length(8)?, length(12)?);
    let text = held.get(HEAD..)?.get(console..)?.get(..programs)?;
    Some(text.to_vec())
}

/// The text of a ring whose bytes are `held`.
fn in_order(held: &[u8]) -> Option<Vec<u8>> {
    let (written, rest) = held.split_first_chunk::<8>()?;
    let written = u64::from_ne_bytes(*written);
    let text = rest.get(HEAD - 8..).filter(|text| text.len() == ROOM)?;
    match written {
        NONE_WRITTEN => None,
        _ if written <= ROOM as u64 => Some(text[..written as usize].to_vec()),
        _ => {
            let (newest, oldest) = text.split_at((written % ROOM as u64) as usize);
            Some([oldest, newest].concat())
        }
    }
}

/// The kernel's process maps the file that `named` names, or whose number comes on the `input`.
/// Gives the address, where it stays for the process's life.
#[cfg_attr(
    all(target_os = "linux", not(target_arch = "x86_64")),
    allow(dead_code)
)]
pub(crate) fn map(named: &str, input: impl std::io::Read) -> Result<u64> {
    host::map(named, input)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A ring as the kernel leaves it after `text`.
    fn ring(text: &[u8]) -> Vec<u8> {
        let mut held = vec![0; SIZE];
        held[..8].copy_from_slice(&(text.len() as u64).to_ne_bytes());
        for (at, byte) in text.iter().enumerate() {
            held[HEAD + at % ROOM] = *byte;
        }
        held
    }

    #[test]
    fn fr21_the_last_lines_are_read_in_the_order_they_were_written() {
        for len in [0, 1, ROOM - 1, ROOM, ROOM + 1, 3 * ROOM + 7] {
            let text: Vec<u8> = (0..len).map(|at| (at % 251) as u8).collect();
            let expected = &text[len.saturating_sub(ROOM)..];
            assert_eq!(in_order(&ring(&text)).as_deref(), Some(expected), "{len}");
        }
        // Whatever a broken guest leaves in the first word, there is an answer.
        let mut broken = ring(b"text");
        broken[..8].copy_from_slice(&(u64::MAX - 1).to_ne_bytes());
        assert_eq!(in_order(&broken).unwrap().len(), ROOM);
        assert_eq!(in_order(&[]), None);
        assert_eq!(in_order(&broken[..100]), None);
    }

    #[test]
    fn fr21_the_kernel_finds_the_boot_before_and_its_own_lines_outlive_it() {
        let name = format!("dsx-last-lines-{}", std::process::id());
        let path = std::env::temp_dir().join(name);
        let file = File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(true)
            .open(&path)
            .unwrap();
        let lines = LastLines::new(file);
        assert_eq!(lines.left().unwrap(), None, "a new file");
        lines.begin(b"console", b"programs").unwrap();
        assert_eq!(lines.left().unwrap(), None, "no kernel ran");
        assert_eq!(lines.for_next().unwrap(), b"programs");
        // What the kernel's process does, without its end.
        #[cfg(unix)]
        let at = map(path.to_str().unwrap(), std::io::empty()).unwrap();
        #[cfg(windows)]
        let at = {
            let section = host::section(&lines.0).unwrap();
            map(ON_INPUT, &(section as usize as u64).to_ne_bytes()[..]).unwrap()
        };
        // SAFETY: the mapping is of this many bytes, and nothing else uses it.
        let held = unsafe { std::slice::from_raw_parts_mut(at as *mut u8, SIZE) };
        assert_eq!(
            held[8..16],
            [7u32.to_ne_bytes(), 8u32.to_ne_bytes()].concat()
        );
        assert_eq!(&held[HEAD..HEAD + 15], b"consoleprograms");
        held[HEAD..HEAD + 3].copy_from_slice(b"new");
        held[..8].copy_from_slice(&3u64.to_ne_bytes());
        assert_eq!(lines.left().unwrap().as_deref(), Some(&b"new"[..]));
        drop(lines);
        let _ = std::fs::remove_file(path);
    }
}
