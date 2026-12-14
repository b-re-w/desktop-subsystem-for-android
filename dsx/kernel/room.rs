//! Memory of the host process for the kernel to live in.
//!
//! A [`Room`] is whole pages that the host gives when asked and takes back when the room is
//! dropped. The kernel's physical memory is one: readable and writable, with the part that
//! holds the kernel's own code made executable as well. The range of addresses the kernel
//! maps other memory in is another, which only holds the addresses and has no memory behind
//! them until the kernel asks.

use std::io;

#[cfg_attr(windows, path = "room.mingw.rs")]
#[cfg_attr(target_os = "linux", path = "room.linux.rs")]
mod host;

/// The size of a page of the kernel's memory.
pub const PAGE: usize = 4096;

/// Pages of the host process's address space.
#[derive(Debug)]
pub struct Room {
    address: *mut u8,
    size: usize,
    backed: bool,
}

impl Room {
    /// Readable and writable memory of `size` bytes, all zeros. `size` is whole pages.
    pub fn new(size: usize) -> io::Result<Room> {
        let address = host::take(whole_pages(size)?, true)?;
        Ok(Room {
            address,
            size,
            backed: true,
        })
    }

    /// `size` bytes of addresses with no memory behind them. `size` is whole pages.
    pub fn reserve(size: usize) -> io::Result<Room> {
        let address = host::take(whole_pages(size)?, false)?;
        Ok(Room {
            address,
            size,
            backed: false,
        })
    }

    /// Where the room is in the host process.
    pub fn address(&self) -> u64 {
        self.address as u64
    }

    pub fn size(&self) -> usize {
        self.size
    }

    /// The room's memory. A room that was only reserved has none.
    pub fn memory(&mut self) -> &mut [u8] {
        if !self.backed {
            return &mut [];
        }
        // SAFETY: the host gave `size` readable and writable bytes at `address` for as long
        // as the room lives, and the borrow of `self` keeps them this caller's alone.
        unsafe { std::slice::from_raw_parts_mut(self.address, self.size) }
    }

    /// Lets code in the first `size` bytes of the room run. `size` is whole pages.
    pub fn allow_code(&mut self, size: usize) -> io::Result<()> {
        let size = whole_pages(size)?;
        if !self.backed || size > self.size {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "the code does not fit in the room",
            ));
        }
        host::allow_code(self.address, size)
    }
}

impl Drop for Room {
    fn drop(&mut self) {
        host::give_back(self.address, self.size);
    }
}

fn whole_pages(size: usize) -> io::Result<usize> {
    if size == 0 || size % PAGE != 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{size} bytes is not a whole number of pages"),
        ));
    }
    Ok(size)
}
