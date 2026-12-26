//! The pages of files and of the kernel's memory that a guest process holds, as it tells the
//! kernel's process when asked.
//!
//! The host says of each process which pages it holds, and of no page which file it is of. The
//! process that shows a file knows that, so each is asked, and the kernel's process counts a page
//! that several hold once ([`crate::guests::Guests::in_memory`]). Nothing is kept between two
//! questions, and a compartment that rests goes on resting.

use dsx_memory::file::Held;
use std::io::{ErrorKind, Read, Result, Write};

/// How many bytes say one part of a file: its file, where the part begins, and its pages.
const BYTES: usize = 4 + 8 + 2;

/// The most parts that are heard of: 64 GiB of files in one process. One that says more says what
/// no process of a guest does, and what it says takes memory here.
const MOST: usize = 1 << 20;

/// Writes `held` to `to`, whose end says that it is all.
pub(crate) fn tell(held: &[Held], to: &mut impl Write) -> Result<()> {
    let mut bytes = Vec::with_capacity(held.len() * BYTES);
    for one in held {
        bytes.extend_from_slice(&one.file.to_le_bytes());
        bytes.extend_from_slice(&one.at.to_le_bytes());
        bytes.extend_from_slice(&one.pages.to_le_bytes());
    }
    to.write_all(&bytes)
}

/// Reads what [`tell`] wrote, up to the end.
pub(crate) fn hear(from: &mut impl Read) -> Result<Vec<Held>> {
    let mut held = Vec::new();
    let mut bytes = [0; BYTES];
    loop {
        // Between two parts the end is the end, and inside one it is a failure.
        if from.read(&mut bytes[..1])? == 0 {
            return Ok(held);
        }
        from.read_exact(&mut bytes[1..])?;
        if held.len() == MOST {
            return Err(ErrorKind::InvalidData.into());
        }
        let [a, b, c, d, at @ .., low, high] = bytes;
        held.push(Held {
            file: u32::from_le_bytes([a, b, c, d]),
            at: u64::from_le_bytes(at),
            pages: u16::from_le_bytes([low, high]),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nfr1_what_a_process_says_it_holds_arrives_whole_and_a_cut_answer_is_none() {
        let held = [(7, 0, 1), (u32::MAX, 5 << 40, 0x8001), (0, u64::MAX, 0)]
            .map(|(file, at, pages)| Held { file, at, pages });
        let mut bytes = Vec::new();
        tell(&held, &mut bytes).unwrap();
        assert_eq!(hear(&mut &bytes[..]).unwrap(), held);
        assert_eq!(hear(&mut &[][..]).unwrap(), []);
        assert!(hear(&mut &bytes[..bytes.len() - 1]).is_err());
        assert!(hear(&mut std::io::repeat(0)).is_err(), "no end comes");
    }
}
