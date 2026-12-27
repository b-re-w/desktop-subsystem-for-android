//! Bytes that are read from any place on: of a file, of an address on the web, or of something that is
//! made from others as it is asked for.

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::ops::Range;
use std::sync::{Mutex, PoisonError};

/// The longest stretch that is asked for in one go, so that a broken length takes no memory.
const LONGEST: u64 = 1 << 30;

/// What takes each stretch as it comes: which of those asked for it is, and its bytes.
pub type Taker<'a> = &'a mut dyn FnMut(usize, Vec<u8>) -> io::Result<()>;

/// Bytes that are read from any place on.
pub trait Bytes: Send + Sync {
    /// Fills `into` with what is at `at`. An error when there is less.
    fn read(&self, at: u64, into: &mut [u8]) -> io::Result<()>;

    fn take(&self, at: u64, len: usize) -> io::Result<Vec<u8>> {
        let mut bytes = vec![0; len];
        self.read(at, &mut bytes)?;
        Ok(bytes)
    }

    /// Gives `got` each stretch of `wanted`, in their order, as it comes. One that is far away asks for
    /// all of them at once. An error is of the first that did not come, and those before it were given.
    fn read_each(&self, wanted: &[Range<u64>], got: Taker<'_>) -> io::Result<()> {
        for (index, one) in wanted.iter().enumerate() {
            got(index, self.take(one.start, length_of(one)?)?)?;
        }
        Ok(())
    }

    /// What is best had together with `part`, which is in it: who reads a part of something soon reads the
    /// rest, and has to wait only once then.
    fn along(&self, part: Range<u64>) -> io::Result<Range<u64>> {
        Ok(part)
    }

    /// Nobody reads any of it for now, so what is held only to read faster may go.
    fn rest(&self) {}
}

/// How long a stretch is, for memory to hold it.
pub fn length_of(stretch: &Range<u64>) -> io::Result<usize> {
    let length = stretch.end.checked_sub(stretch.start);
    let length = length.filter(|length| *length <= LONGEST);
    length
        .map(|length| length as usize)
        .ok_or_else(|| io::ErrorKind::InvalidInput.into())
}

impl Bytes for Mutex<File> {
    fn read(&self, at: u64, into: &mut [u8]) -> io::Result<()> {
        let mut file = self.lock().unwrap_or_else(PoisonError::into_inner);
        file.seek(SeekFrom::Start(at))?;
        file.read_exact(into)
    }
}

impl Bytes for Vec<u8> {
    fn read(&self, at: u64, into: &mut [u8]) -> io::Result<()> {
        let from = usize::try_from(at).ok().and_then(|at| self.get(at..));
        let from = from.and_then(|from| from.get(..into.len()));
        into.copy_from_slice(from.ok_or(io::ErrorKind::UnexpectedEof)?);
        Ok(())
    }
}

impl<B: Bytes + ?Sized> Bytes for std::sync::Arc<B> {
    fn read(&self, at: u64, into: &mut [u8]) -> io::Result<()> {
        (**self).read(at, into)
    }

    fn read_each(&self, wanted: &[Range<u64>], got: Taker<'_>) -> io::Result<()> {
        (**self).read_each(wanted, got)
    }

    fn along(&self, part: Range<u64>) -> io::Result<Range<u64>> {
        (**self).along(part)
    }

    fn rest(&self) {
        (**self).rest();
    }
}
