//! Disk images and tarballs of a guest's files, made and read on the user's own computer: no host but
//! Linux has programs for them, and none has to be installed.
//!
//! - [`erofs`]: writes a disk that nobody writes afterwards;
//! - [`tar`]: reads a tarball;
//! - [`tar_writer`]: the headers of a tarball.
//!
//! Every file is as whoever made the image has it: its bytes, owner, mode, time, links and extended
//! attributes. What a reader does not know is an error, never left out.

pub mod erofs;
pub mod tar;
mod tar_marks;
pub mod tar_writer;

use std::io;

/// An error about an image that is not what it should be.
pub fn wrong(why: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, why.into())
}
