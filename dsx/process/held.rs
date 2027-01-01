//! Where a guest process shows which parts of files, as it tells the kernel's process when asked.
//!
//! The host says of each process which pages it holds, to whoever asks and without the process, and of no
//! page which file it is of. The process that shows a file knows that, so each is asked, and the
//! kernel's process counts a page that several hold once ([`crate::guests::Guests::in_memory`]).
//!
//! To answer wakes the process. A process shows other parts only once it applied changes of the kernel's,
//! so what it said is kept, 24 bytes for each part of up to 256 KiB, until it did or has another program
//! or ended. Which pages it holds is never kept: the host takes them from a process that does not run too.

use dsx_memory::file::Shown;
use dsx_memory::VIEW;
use std::io::{ErrorKind, Read, Result, Write};

/// How many bytes say one part of a file: its file, its length, and where it begins there and in memory.
const BYTES: usize = 4 + 4 + 8 + 8;

/// The most parts that are heard of: 256 GiB of files in one process. One that says more says what
/// no process of a guest does, and what it says takes memory here.
const MOST: usize = 1 << 20;

/// The longest part: one view of a file.
const LONGEST: u64 = 4 * VIEW;

/// Writes `shown` to `to`, whose end says that it is all.
pub(crate) fn tell(shown: &[Shown], to: &mut impl Write) -> Result<()> {
    let mut bytes = Vec::with_capacity(shown.len() * BYTES);
    for one in shown {
        bytes.extend_from_slice(&one.file.to_le_bytes());
        bytes.extend_from_slice(&one.len.to_le_bytes());
        bytes.extend_from_slice(&one.at.to_le_bytes());
        bytes.extend_from_slice(&one.base.to_le_bytes());
    }
    to.write_all(&bytes)
}

/// Reads what [`tell`] wrote, up to the end.
pub(crate) fn hear(from: &mut impl Read) -> Result<Vec<Shown>> {
    let mut shown = Vec::new();
    let mut bytes = [0; BYTES];
    loop {
        // Between two parts the end is the end, and inside one it is a failure.
        if from.read(&mut bytes[..1])? == 0 {
            return Ok(shown);
        }
        from.read_exact(&mut bytes[1..])?;
        if shown.len() == MOST {
            return Err(ErrorKind::InvalidData.into());
        }
        let [a, b, c, d, e, f, g, h, rest @ ..] = bytes;
        let rest = u128::from_le_bytes(rest);
        let (len, at) = (u32::from_le_bytes([e, f, g, h]), rest as u64);
        // Parts lie side by side in the file, and none is longer than one view of it.
        if u64::from(len) > LONGEST || at % VIEW != 0 {
            return Err(ErrorKind::InvalidData.into());
        }
        shown.push(Shown {
            file: u32::from_le_bytes([a, b, c, d]),
            len,
            at,
            base: (rest >> 64) as u64,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nfr1_what_a_process_says_it_shows_arrives_whole_and_a_cut_answer_is_none() {
        let said = |file, len, at, base| Shown {
            file,
            len,
            at,
            base,
        };
        let shown = [
            said(7, 1, 0, VIEW),
            said(u32::MAX, LONGEST as u32, 5 << 40, 0x7fff_ffff_0000),
            said(0, 0, u64::MAX - VIEW + 1, u64::MAX),
        ];
        let mut bytes = Vec::new();
        tell(&shown, &mut bytes).unwrap();
        assert_eq!(hear(&mut &bytes[..]).unwrap(), shown);
        assert_eq!(hear(&mut &[][..]).unwrap(), []);
        assert!(hear(&mut &bytes[..bytes.len() - 1]).is_err());
        assert!(hear(&mut std::io::repeat(0)).is_err(), "no end comes");
        // What no process shows costs this one no time.
        for wrong in [said(1, LONGEST as u32 + 1, 0, 0), said(1, 1, 1, 0)] {
            let mut bytes = Vec::new();
            tell(&[wrong], &mut bytes).unwrap();
            assert!(hear(&mut &bytes[..]).is_err(), "{wrong:?}");
        }
    }
}
