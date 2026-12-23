//! A window: a range of addresses in which pages of a pool are shown a second time.
//!
//! A guest's kernel that runs as code of the host process reads its memory at the pool's own
//! addresses, where the pages are in order. It also wants runs of addresses whose pages are
//! not in order (a large allocation made of whatever pages were free). The window is that
//! range: the kernel picks an address in it, and the host shows the page there as well. Both
//! addresses are the same memory.

use crate::{Access, Pool, PAGE};
use std::io::{Error, ErrorKind, Result};

#[cfg_attr(windows, path = "window.mingw.rs")]
#[cfg_attr(target_os = "linux", path = "window.linux.rs")]
#[cfg_attr(target_os = "macos", path = "window.macos.rs")]
mod host;

/// A range of this process's addresses that shows pages of pools.
pub struct Window {
    host: host::Range,
    len: u64,
    /// The part that is memory of this process's own, once there is one.
    own: std::sync::OnceLock<std::ops::Range<u64>>,
}

impl Window {
    /// `len` bytes of addresses, a whole number of pages, that show nothing yet. An address
    /// that shows nothing cannot be read or written.
    pub fn reserve(len: u64) -> Result<Self> {
        if len == 0 || len % PAGE != 0 {
            return Err(Error::new(
                ErrorKind::InvalidInput,
                "a window is a whole number of pages",
            ));
        }
        Ok(Self {
            host: host::Range::reserve(len)?,
            len,
            own: std::sync::OnceLock::new(),
        })
    }

    /// Where the window begins in this process.
    pub fn address(&self) -> *mut u8 {
        self.host.base()
    }

    /// How many bytes of addresses the window has.
    pub fn len(&self) -> u64 {
        self.len
    }

    /// Whether the window has no addresses. It never has none.
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    fn check(&self, at: u64, len: u64) -> Result<()> {
        match at.checked_add(len) {
            Some(end) if end <= self.len && at % PAGE == 0 && len % PAGE == 0 => Ok(()),
            _ => Err(Error::new(
                ErrorKind::InvalidInput,
                "the range is not whole pages inside the window",
            )),
        }
    }

    /// Whether some of the `len` bytes from `at` are the window's own memory, which shows nothing
    /// of a pool.
    fn check_shown(&self, at: u64, len: u64) -> Result<()> {
        self.check(at, len)?;
        match self.own.get() {
            Some(own) if at < own.end && own.start < at + len => Err(Error::new(
                ErrorKind::InvalidInput,
                "the range is in the window's own memory",
            )),
            _ => Ok(()),
        }
    }

    /// Shows the `len` bytes of `pool` from `from` at `at` in the window, for what
    /// `access` says. All three are whole pages. Whatever those addresses
    /// showed before, they show these pages now. One that already showed its page that way is
    /// left as it is, so a thread may go on using it meanwhile. The pool's pages are committed ones, and the
    /// pool outlives what is shown of it.
    pub fn show(&self, at: u64, pool: &Pool, from: u64, len: u64, access: Access) -> Result<()> {
        self.check_shown(at, len)?;
        match from.checked_add(len) {
            Some(end) if end <= pool.len() && from % PAGE == 0 => {}
            _ => {
                return Err(Error::new(
                    ErrorKind::InvalidInput,
                    "the pages are not inside the pool",
                ))
            }
        }
        #[cfg(windows)]
        {
            // Each page is shown from the piece of the pool it is in, which the pool may make
            // anew after it went: the window tells the two apart by the piece's number.
            let pieces = (0..len / PAGE)
                .map(|page| {
                    let at = from + page * PAGE;
                    let (section, made) = pool.piece(at).ok_or_else(|| {
                        Error::new(ErrorKind::InvalidInput, "the page is not committed")
                    })?;
                    Ok((section, at % crate::VIEW, made))
                })
                .collect::<Result<Vec<_>>>()?;
            self.host.show(at, &pieces, access)
        }
        // Each run is shown from the file that holds it: the pool's, or the file of a piece
        // the pool lent.
        #[cfg(target_os = "linux")]
        {
            let mut place = at;
            for (count, file, start) in pool.sources(from, len) {
                let file = file.map_or(pool.handle(), |file| file as usize);
                self.host.show(place, file, start, count, access)?;
                place += count;
            }
            Ok(())
        }
        // The pool is entries one after the other, which the window maps from, but for the pieces
        // it lent, which are in files of their own.
        #[cfg(target_os = "macos")]
        {
            let mut place = at;
            for (count, file, start) in pool.sources(from, len) {
                match file {
                    Some(file) => self.host.show_file(place, file, start, count, access)?,
                    None => (self.host).show(place, pool.entries(), start, count, access)?,
                }
                place += count;
            }
            Ok(())
        }
    }

    /// The pages of `pool` the window shows now, each with its place in the pool, for a count of
    /// the host's memory ([`crate::views`]). A host whose window maps the pool's own file
    /// or entries (Linux, macOS) keeps no record of which page is where, and counts what processes share itself:
    /// it says none.
    pub fn views(&self, pool: &Pool) -> Vec<crate::views::View> {
        #[cfg(windows)]
        {
            self.host.views(&pool.made_places())
        }
        #[cfg(not(windows))]
        {
            let _ = pool;
            Vec::new()
        }
    }

    /// Makes the `len` bytes of addresses from `at`, which show nothing, memory of this process's
    /// own that is in no pool: for what the kernel uses at these addresses alone. It takes no
    /// memory, and nothing the host counts as promised, until a page is committed. Once in a
    /// window, for whole blocks of 64 KiB.
    pub fn own(&self, at: u64, len: u64) -> Result<()> {
        self.check(at, len)?;
        if len == 0 || at % crate::VIEW != 0 || len % crate::VIEW != 0 {
            return Err(Error::new(
                ErrorKind::InvalidInput,
                "a window's own memory is whole blocks of it",
            ));
        }
        let mut made = Ok(());
        let own = self.own.get_or_init(|| {
            made = self.host.own(at, len);
            match made {
                Ok(()) => at..at + len,
                Err(_) => 0..0,
            }
        });
        made?;
        match *own == (at..at + len) {
            true => Ok(()),
            false => Err(Error::new(
                ErrorKind::AlreadyExists,
                "the window has other memory of its own",
            )),
        }
    }

    fn check_own(&self, at: u64, len: u64) -> Result<()> {
        self.check(at, len)?;
        match self.own.get() {
            Some(own) if own.start <= at && at + len <= own.end => Ok(()),
            _ => Err(Error::new(
                ErrorKind::InvalidInput,
                "the range is not in the window's own memory",
            )),
        }
    }

    /// Has the `len` bytes from `at` of the window's own memory ([`Window::own`]) be there to be
    /// used: zeros, or what is in them already. Linux has them there at once.
    pub fn commit(&self, at: u64, len: u64) -> Result<()> {
        self.check_own(at, len)?;
        #[cfg(any(windows, target_os = "macos"))]
        self.host.commit(at, len)?;
        Ok(())
    }

    /// Has the page that holds the byte at `address` be there after the host refused a read or a
    /// write of it. `true` when the same read or write is to be done again, `false` when the
    /// address is not in the window's own memory. An error when the host has no memory to give
    /// for it.
    #[cfg(windows)]
    pub fn touched(&self, address: u64) -> Result<bool> {
        let at = address.checked_sub(self.host.base() as u64);
        match at.map(|at| at - at % PAGE) {
            Some(page) if self.check_own(page, PAGE).is_ok() => {
                self.commit(page, PAGE).map(|()| true)
            }
            _ => Ok(false),
        }
    }

    /// Gives the host back the memory of the `len` bytes from `at` of the window's own memory, which
    /// are committed. What was in them is lost: they read as zeros then, or as they were, and take
    /// memory again once they are written. Where the host counts what it promised, it still does:
    /// taking that back would have a thread that reads them at that moment fail.
    pub fn discard(&self, at: u64, len: u64) -> Result<()> {
        self.check_own(at, len)?;
        self.host.discard(at, len)
    }

    /// Makes the `len` bytes of addresses from `at` show nothing again. Addresses that showed
    /// nothing stay so.
    pub fn hide(&self, at: u64, len: u64) -> Result<()> {
        self.check_shown(at, len)?;
        self.host.hide(at, len)
    }
}
