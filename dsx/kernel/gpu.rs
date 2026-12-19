//! The host's GPU, as the guest's processes reach it: its render nodes, and the buffers and
//! fences it shares as descriptors (dmabuf, sync files, sync objects).
//!
//! The guest's kernel shows each render node the host has at the same name (`/dev/dri/renderD*`),
//! and this process opens the host's node for each open of it. A guest process then talks to
//! the host's kernel itself: its device requests and its reads pass to the host's kernel on the
//! host's file, its maps of the GPU's memory are the host kernel's maps of that file, and the
//! requests that make or take a descriptor are carried out here, so a descriptor of the host's
//! is never given a number the guest's kernel did not. Each file and each shared object the
//! guest holds is one host file here, known by a number, and is closed when the guest closes it.
//!
//! The host says when an object is ready (a fence signalled, an event to read) by waking a
//! `poll`; one thread waits on the objects a guest process waits on, from the first such wait,
//! and nothing is read on a timer.
//!
//! How the host is asked is its own (`gpu.linux.rs`).

use std::collections::HashMap;
use std::fs::File;
use std::io;
use std::sync::{Arc, Mutex, PoisonError};

#[cfg(target_os = "linux")]
#[path = "gpu.linux.rs"]
mod host;
#[cfg(not(target_os = "linux"))]
mod host {
    //! Where the host's kernel carries out no call of a guest process, no guest process talks
    //! to its GPU this way: there are no nodes to show.
    use std::fs::File;
    use std::io;

    pub(super) fn nodes() -> Vec<u32> {
        Vec::new()
    }

    pub(super) fn open(_minor: u32) -> io::Result<File> {
        Err(io::ErrorKind::Unsupported.into())
    }

    pub(super) fn command(_file: &File, _command: u32, _argument: &mut [u8]) -> io::Result<i64> {
        Err(io::ErrorKind::Unsupported.into())
    }

    pub(super) fn adopt(_fd: i32) -> Option<File> {
        None
    }

    pub(super) fn raw(_file: &File) -> i32 {
        -1
    }

    pub(super) fn seek(_file: &File, _offset: i64, _whence: u32) -> io::Result<i64> {
        Err(io::ErrorKind::Unsupported.into())
    }

    pub(super) fn ready(_file: &File, _events: u32) -> u32 {
        0
    }

    pub(super) struct Waiter;

    impl Waiter {
        pub(super) fn new(_: Box<dyn Fn(u64) + Send + Sync>) -> io::Result<Self> {
            Err(io::ErrorKind::Unsupported.into())
        }

        pub(super) fn watch(&self, _object: u64, _file: &File, _events: u32) -> io::Result<()> {
            Err(io::ErrorKind::Unsupported.into())
        }

        pub(super) fn forget(&self, _file: &File) {}
    }
}

/// `POLLIN`, `POLLPRI` and `POLLOUT`, which every host numbers as Linux does.
pub const READABLE: u32 = 0x1;
pub const URGENT: u32 = 0x2;
pub const WRITABLE: u32 = 0x4;

/// The most objects at once: a number is a descriptor's room in a request's argument, 31 bits.
const MOST: u64 = i32::MAX as u64;

/// The guest's open render nodes and shared objects, by number.
pub struct Gpu {
    objects: Mutex<Objects>,
    fired: Arc<dyn Fn() + Send + Sync>,
    news: Arc<Mutex<Vec<u64>>>,
    waiter: Mutex<Option<host::Waiter>>,
}

#[derive(Default)]
struct Objects {
    files: HashMap<u64, Arc<File>>,
    next: u64,
}

impl Gpu {
    /// The objects; `fired` is called, from the waiter, when an object watched is ready.
    pub fn new(fired: impl Fn() + Send + Sync + 'static) -> Self {
        Self {
            objects: Mutex::new(Objects {
                files: HashMap::new(),
                next: 1,
            }),
            fired: Arc::new(fired),
            news: Arc::new(Mutex::new(Vec::new())),
            waiter: Mutex::new(None),
        }
    }

    /// The minor numbers of the host's render nodes.
    pub fn nodes(&self) -> Vec<u32> {
        host::nodes()
    }

    fn keep(&self, file: File) -> io::Result<u64> {
        let mut objects = self.objects.lock().unwrap_or_else(PoisonError::into_inner);
        let start = objects.next;
        let mut number = start;
        while objects.files.contains_key(&number) {
            number = if number >= MOST { 1 } else { number + 1 };
            if number == start {
                return Err(io::Error::from_raw_os_error(24));
            }
        }
        objects.next = if number >= MOST { 1 } else { number + 1 };
        objects.files.insert(number, Arc::new(file));
        Ok(number)
    }

    /// The object `object`'s host file.
    pub fn file(&self, object: u64) -> Option<Arc<File>> {
        self.objects
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .files
            .get(&object)
            .cloned()
    }

    /// Opens the host's render node `minor`, which the host has, by a number of its own.
    pub fn open(&self, minor: u32) -> io::Result<u64> {
        if !self.nodes().contains(&minor) {
            return Err(io::Error::from_raw_os_error(19));
        }
        self.keep(host::open(minor)?)
    }

    /// Forgets the object `object`, and closes its host file once nothing uses it.
    pub fn close(&self, object: u64) {
        let file = self
            .objects
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .files
            .remove(&object);
        if let (Some(file), Some(waiter)) = (
            file,
            self.waiter
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .as_ref(),
        ) {
            waiter.forget(&file);
        }
        self.news
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .retain(|fired| *fired != object);
    }

    /// Carries out the device request `command` on the object `object`, with `argument`, which
    /// it reads and writes. Where the request takes a descriptor, at byte `taken` of the
    /// argument, the argument has an object's number there, which becomes its host file's
    /// descriptor for the request; where it makes one, at byte `made`, the descriptor it made
    /// becomes an object, whose number the argument has there afterwards.
    pub fn command(
        &self,
        object: u64,
        command: u32,
        argument: &mut [u8],
        taken: Option<usize>,
        made: Option<usize>,
    ) -> io::Result<i64> {
        let file = self.file(object).ok_or(io::Error::from_raw_os_error(9))?;
        let length = argument.len();
        let field = |at: usize| -> io::Result<std::ops::Range<usize>> {
            if at.checked_add(4).is_some_and(|end| end <= length) {
                Ok(at..at + 4)
            } else {
                Err(io::Error::from_raw_os_error(22))
            }
        };
        // The file whose descriptor the request takes is held until it returns.
        let mut _held = None;
        if let Some(at) = taken {
            let range = field(at)?;
            let number = i32::from_ne_bytes(argument[range.clone()].try_into().expect("4 bytes"));
            let given = u64::try_from(number)
                .ok()
                .and_then(|number| self.file(number))
                .ok_or(io::Error::from_raw_os_error(9))?;
            argument[range].copy_from_slice(&host::raw(&given).to_ne_bytes());
            _held = Some(given);
        }
        let made_range = made.map(field).transpose()?;
        let result = host::command(&file, command, argument)?;
        if let Some(range) = made_range {
            let fd = i32::from_ne_bytes(argument[range.clone()].try_into().expect("4 bytes"));
            let made = host::adopt(fd).ok_or(io::Error::from_raw_os_error(9))?;
            let number = self.keep(made)?;
            argument[range].copy_from_slice(&(number as i32).to_ne_bytes());
        }
        Ok(result)
    }

    /// Moves the position in the object's host file, as `lseek`.
    pub fn seek(&self, object: u64, offset: i64, whence: u32) -> io::Result<i64> {
        let file = self.file(object).ok_or(io::Error::from_raw_os_error(9))?;
        host::seek(&file, offset, whence)
    }

    /// What of `events` the object is ready for now; with `watch`, the waiter also says once
    /// when it is ready for one of them.
    pub fn ready(&self, object: u64, events: u32, watch: bool) -> u32 {
        let Some(file) = self.file(object) else {
            return 0;
        };
        let now = host::ready(&file, events);
        if now != 0 || !watch {
            return now;
        }
        let mut waiter = self.waiter.lock().unwrap_or_else(PoisonError::into_inner);
        if waiter.is_none() {
            let news = Arc::clone(&self.news);
            let fired = Arc::clone(&self.fired);
            *waiter = host::Waiter::new(Box::new(move |object| {
                let mut news = news.lock().unwrap_or_else(PoisonError::into_inner);
                let first = news.is_empty();
                if !news.contains(&object) {
                    news.push(object);
                }
                drop(news);
                if first {
                    fired();
                }
            }))
            .ok();
        }
        if let Some(waiter) = waiter.as_ref() {
            let _ = waiter.watch(object, &file, events);
        }
        drop(waiter);
        // Ready between the look and the watch: the watch fires as well, which costs a look.
        host::ready(&file, events)
    }

    /// Writes the objects that became ready since the last call into `into`. How many; those
    /// left over come with the next call.
    pub fn news(&self, into: &mut [u64]) -> usize {
        let mut news = self.news.lock().unwrap_or_else(PoisonError::into_inner);
        let count = news.len().min(into.len());
        for (place, object) in into.iter_mut().zip(news.drain(..count)) {
            *place = object;
        }
        count
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fr49_an_object_unknown_to_the_host_is_a_bad_descriptor() {
        let gpu = Gpu::new(|| {});
        let mut argument = [0u8; 12];
        let error = gpu.command(7, 0, &mut argument, None, None).unwrap_err();
        assert_eq!(error.raw_os_error(), Some(9));
        assert_eq!(gpu.ready(7, READABLE, true), 0);
        gpu.close(7);
    }

    #[test]
    fn fr49_a_node_the_host_does_not_have_is_not_opened() {
        let gpu = Gpu::new(|| {});
        assert!(gpu.open(u32::MAX).is_err());
    }

    #[test]
    fn fr49_each_ready_object_is_told_once() {
        let gpu = Gpu::new(|| {});
        gpu.news.lock().unwrap().extend([5, 6]);
        let mut into = [0; 4];
        assert_eq!(gpu.news(&mut into), 2);
        assert_eq!(&into[..2], &[5, 6]);
        assert_eq!(gpu.news(&mut into), 0);
    }
}
