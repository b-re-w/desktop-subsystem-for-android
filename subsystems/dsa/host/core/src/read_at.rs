//! Reading bytes at any offset of a disk or a part of one, without a cursor to share.
//!
//! The host's readers of a file system (the erofs reader, and through it Widevine's reading of
//! the image's vendor partition) take a [`ReadAt`]. A raw disk image is one as it is
//! ([`RawDisk`]); the VM structure's disk formats supply their own.

use std::io::{self, Read, Seek, SeekFrom};

/// Something whose bytes can be read at any offset: a disk, or a part of one.
pub trait ReadAt {
    /// Fills `buf` with the bytes at `offset`. Reading past the end is an error.
    fn read_exact_at(&mut self, offset: u64, buf: &mut [u8]) -> io::Result<()>;
    /// How many bytes there are.
    fn len(&self) -> u64;
    /// Whether there are none.
    fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// A raw disk image in a file or in memory.
pub struct RawDisk<F> {
    file: F,
    len: u64,
}

impl<F: Read + Seek> RawDisk<F> {
    pub fn new(mut file: F) -> io::Result<RawDisk<F>> {
        let len = file.seek(SeekFrom::End(0))?;
        Ok(RawDisk { file, len })
    }
}

impl<F: Read + Seek> ReadAt for RawDisk<F> {
    fn read_exact_at(&mut self, offset: u64, buf: &mut [u8]) -> io::Result<()> {
        if offset + buf.len() as u64 > self.len {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "a read past the end of the disk",
            ));
        }
        self.file.seek(SeekFrom::Start(offset))?;
        self.file.read_exact(buf)
    }

    fn len(&self) -> u64 {
        self.len
    }
}
