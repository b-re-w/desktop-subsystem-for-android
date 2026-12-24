//! A connection over a pipe that carries open files beside bytes: the end with the user's rights
//! opens a file in the other end's process too, and says by which number. The other way no file
//! goes: a process in a container opens nothing in another.

use std::fs::File;
use std::io::{Error, ErrorKind, Read, Result, Write};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};

use windows_sys::Win32::Foundation::{DuplicateHandle, DUPLICATE_SAME_ACCESS, HANDLE};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcess, PROCESS_DUP_HANDLE};

use dsx_transport::stream::StreamSocket;
use dsx_transport::Closer;

use super::offered::LONGEST;

/// A pipe's bytes both ways.
trait Stream: Read + Write + Send {
    fn closer(&self) -> Result<Closer>;
}

impl<T: StreamSocket + 'static> Stream for T {
    fn closer(&self) -> Result<Closer> {
        StreamSocket::closer(self)
    }
}

/// One end of such a connection.
pub struct Passing {
    stream: Box<dyn Stream>,
    /// The other end's process, for the end that gives files.
    client: Option<OwnedHandle>,
}

impl Passing {
    /// The end that gives files, to the process `client`, which the host says has the other end.
    pub fn served(stream: impl StreamSocket + 'static, client: u32) -> Result<Passing> {
        // SAFETY: plain call; what it gives is owned here.
        let client = unsafe {
            let client = OpenProcess(PROCESS_DUP_HANDLE, 0, client);
            if client.is_null() {
                return Err(Error::last_os_error());
            }
            OwnedHandle::from_raw_handle(client)
        };
        Ok(Passing {
            stream: Box::new(stream),
            client: Some(client),
        })
    }

    /// The end that is given files.
    pub fn connected(stream: impl StreamSocket + 'static) -> Passing {
        Passing {
            stream: Box::new(stream),
            client: None,
        }
    }

    /// What ends the connection from another thread, whatever waits on it.
    pub(super) fn closer(&self) -> Result<Closer> {
        self.stream.closer()
    }

    /// Sends `bytes`, and `file` with them.
    pub(super) fn send(&mut self, bytes: &[u8], file: Option<&File>) -> Result<()> {
        let number = match (file, &self.client) {
            (None, _) => 0,
            (Some(file), Some(client)) => give(file, client)?,
            (Some(_), None) => return Err(ErrorKind::Unsupported.into()),
        };
        let mut frame = (bytes.len() as u32).to_le_bytes().to_vec();
        frame.extend(number.to_le_bytes());
        frame.extend_from_slice(bytes);
        self.stream.write_all(&frame)
    }

    /// What the other end sent next, and the file with it. `None` once it has gone.
    pub(super) fn receive(&mut self) -> Result<Option<(Vec<u8>, Option<File>)>> {
        let mut head = [0u8; 12];
        match self.stream.read_exact(&mut head) {
            Err(why) if why.kind() == ErrorKind::UnexpectedEof => return Ok(None),
            read => read?,
        }
        let (length, number) = head.split_at(4);
        let length = u32::from_le_bytes(length.try_into().unwrap_or_default()) as usize;
        let number = u64::from_le_bytes(number.try_into().unwrap_or_default());
        // A number the other end wrote is a handle of this process's only if it put it there.
        if length > LONGEST || (number != 0 && self.client.is_some()) {
            return Err(ErrorKind::InvalidData.into());
        }
        // SAFETY: the other end opened it in this process for this message, and nothing else
        // owns it.
        let file = (number != 0).then(|| unsafe { File::from_raw_handle(number as HANDLE) });
        let mut bytes = vec![0; length];
        self.stream.read_exact(&mut bytes)?;
        Ok(Some((bytes, file)))
    }
}

/// Opens `file` in the process `client` too, and says by which number.
fn give(file: &File, client: &OwnedHandle) -> Result<u64> {
    let mut made = std::ptr::null_mut();
    // SAFETY: an open file, two open processes, and room for the handle.
    let done = unsafe {
        DuplicateHandle(
            GetCurrentProcess(),
            file.as_raw_handle(),
            client.as_raw_handle(),
            &mut made,
            0,
            0,
            DUPLICATE_SAME_ACCESS,
        )
    };
    if done == 0 {
        return Err(Error::last_os_error());
    }
    Ok(made as u64)
}
