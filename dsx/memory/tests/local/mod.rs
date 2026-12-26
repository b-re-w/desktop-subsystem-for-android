//! The calls of an address space made in the process that has the address space, for the tests and
//! programs that look at what it does to a process's memory map without a guest process.

use dsx_memory::calls::{empty_file, move_whole_or_by_page, protection, within_file};
use dsx_memory::{Access, Calls, PoolFile, Shows, PAGE};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::{Error, Result};
use std::os::fd::{AsRawFd, BorrowedFd, OwnedFd, RawFd};
use std::os::unix::fs::FileExt;
use std::sync::Arc;

pub struct Local {
    pool: Arc<PoolFile>,
    empty: OwnedFd,
    files: BTreeMap<u32, OwnedFd>,
    moved: Option<Moved>,
}

/// Called with where pages were and where they are now, before anything else is done to either
/// address: what another thread of the process finds there.
type Moved = Box<dyn FnMut(u64, u64) + Send>;

impl Local {
    /// # Safety
    ///
    /// Every address the value is asked to change is the caller's to replace.
    pub unsafe fn new(pool: Arc<PoolFile>) -> Result<Self> {
        Ok(Self {
            pool,
            empty: empty_file()?,
            files: BTreeMap::new(),
            moved: None,
        })
    }

    /// Has `moved` called each time pages were moved.
    #[allow(dead_code)] // Not every test looks at it.
    pub fn on_move(mut self, moved: Moved) -> Self {
        self.moved = Some(moved);
        self
    }
}

fn checked(result: libc::c_int) -> Result<()> {
    match result {
        0 => Ok(()),
        _ => Err(Error::last_os_error()),
    }
}

impl Calls for Local {
    fn map(&mut self, address: u64, len: u64, access: Access, shows: Shows) -> Result<()> {
        let (file, at) = match shows {
            Shows::Nothing | Shows::Fresh => (-1, 0),
            Shows::Pool(at) => (self.pool.descriptor(), at),
            Shows::Empty => (self.empty.as_raw_fd(), 0),
            Shows::File { number, at } => {
                let file = (self.files.get(&number))
                    .ok_or_else(|| Error::from_raw_os_error(libc::EBADF))?
                    .as_raw_fd();
                within_file(file, at, len)?;
                (file, at)
            }
        };
        // SAFETY: the contract of `Local::new`.
        let made = unsafe {
            libc::mmap(
                address as *mut libc::c_void,
                len as usize,
                protection(access),
                shows.flags(),
                file,
                at as libc::off_t,
            )
        };
        if made == libc::MAP_FAILED {
            return Err(Error::last_os_error());
        }
        Ok(())
    }

    fn protect(&mut self, address: u64, len: u64, access: Access) -> Result<()> {
        let address = address as *mut libc::c_void;
        // SAFETY: the contract of `Local::new`; the pages keep what is in them.
        checked(unsafe { libc::mprotect(address, len as usize, protection(access)) })
    }

    fn move_pages(&mut self, from: u64, len: u64, to: u64) -> Result<()> {
        move_whole_or_by_page(from, len, to, |from, len, to| {
            // SAFETY: the contract of `Local::new`.
            let moved = unsafe {
                libc::mremap(
                    from as *mut libc::c_void,
                    len as usize,
                    len as usize,
                    libc::MREMAP_MAYMOVE | libc::MREMAP_FIXED | libc::MREMAP_DONTUNMAP,
                    to as *mut libc::c_void,
                )
            };
            if moved == libc::MAP_FAILED {
                return Err(Error::last_os_error());
            }
            Ok(())
        })?;
        self.moved.iter_mut().for_each(|moved| moved(from, to));
        Ok(())
    }

    fn empty(&mut self, address: u64, len: u64) -> Result<()> {
        let address = address as *mut libc::c_void;
        // SAFETY: the contract of `Local::new`.
        checked(unsafe { libc::madvise(address, len as usize, libc::MADV_DONTNEED) })
    }

    fn save(&mut self, from: u64, len: u64, at: u64) -> Result<()> {
        // Through the kernel, as another thread of the test may write the bytes meanwhile.
        let mut bytes = vec![0; len as usize];
        File::open("/proc/self/mem")?.read_exact_at(&mut bytes, from)?;
        self.pool.write(at, &bytes)
    }

    fn load(&mut self, at: u64, len: u64, to: u64) -> Result<()> {
        // SAFETY: the contract of `Local::new`; the pages may be written and are nobody's yet.
        self.pool.read(at, unsafe {
            std::slice::from_raw_parts_mut(to as *mut u8, len as usize)
        })
    }

    fn read(&mut self, from: u64, into: &mut [u8]) -> Result<()> {
        File::open("/proc/self/mem")?.read_exact_at(into, from)
    }

    fn copy(&mut self, from: u64, to: u64) -> Result<()> {
        let mut bytes = [0; PAGE as usize];
        self.read(from, &mut bytes)?;
        // SAFETY: the contract of `Local::new`; the page may be written.
        unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), to as *mut u8, bytes.len()) };
        Ok(())
    }

    fn zero(&mut self, at: u64, len: u64) -> Result<()> {
        assert!(at % PAGE == 0 && len % PAGE == 0);
        self.pool.zero(at, len)
    }

    fn give_file(&mut self, number: u32, file: RawFd) -> Result<()> {
        // SAFETY: the caller's descriptor is open for the call.
        let file = unsafe { BorrowedFd::borrow_raw(file) }.try_clone_to_owned()?;
        self.files.insert(number, file);
        Ok(())
    }

    fn take_file(&mut self, number: u32) -> Result<()> {
        self.files.remove(&number);
        Ok(())
    }

    fn finish(&mut self) -> Result<()> {
        Ok(())
    }
}
