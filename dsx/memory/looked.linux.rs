//! The calls of an address space, where the host lets the process's memory be changed from outside
//! ([`crate::outside`]): what the kernel's process can do by itself it does, and a thread of the guest
//! process is asked for the rest.
//!
//! A thread that is asked has to get its turn on a processor first, and when every processor is busy
//! that takes longer than all it is asked for. So whole parts of the guest's addresses where nothing is
//! are looked after ahead ([`Calls::look_after`]): they are one private mapping that may be read and
//! written, and holds no page. A touch of it is a fault, as a touch of nothing is. In there a page of the
//! process's own comes, and loses and gets the right to be written, with no thread of the process. A page
//! goes with a call that leaves the mapping, so the next one there comes the same way.
//!
//! The rest is as it is without this: pages of the pool and of files, a page that the guest may run, one
//! that is kept with no access, and pages that move. Their addresses are not looked after any more, or
//! have rights that are theirs alone ([`How::Aside`]).
//!
//! The parts take addresses and no memory. What is written down of them is by run, not by page.

use crate::calls::{Calls, Shows, NO_ACCESS};
use crate::outside::Outside;
use crate::space::{Along, Ranges};
use crate::{Access, PAGE};
use std::io::{Error, ErrorKind, Result};
use std::ops::Range;
use std::os::fd::RawFd;

/// Gives what the process offered, once and after it made a call that it was asked for. `None` when it
/// had nothing to offer.
pub type Offered = Box<dyn FnOnce() -> Option<Outside> + Send>;

/// The bytes whose entries are one page of the host's page tables.
const TABLE: u64 = 512 * PAGE;

static ZEROS: [u8; PAGE as usize] = [0; PAGE as usize];

/// What the pages of a mapping are that is looked after.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum How {
    /// None is there.
    Missing,
    /// They may be read and written.
    Open,
    /// They may be read, and a write is a fault.
    Closed,
    /// Their part of the mapping has other rights, which only the process changes. `closed` as above, for
    /// when it has the usual ones again.
    Aside { closed: bool },
}

impl Along for How {
    fn along(self, _bytes: u64) -> Self {
        self
    }
}

/// What is done from here once the process made every call it was asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Due {
    /// Pages of zeros come, to be written or not.
    Zeros { write: bool },
    /// The pages may be written.
    Open,
}

/// The calls of an address space, some of them made from here.
pub struct Looked {
    inner: Box<dyn Calls>,
    addresses: Range<u64>,
    offered: Option<Offered>,
    outside: Option<Outside>,
    /// Whether more addresses can be looked after.
    more: bool,
    pages: Ranges<How>,
    due: Vec<(u64, u64, Due)>,
    /// The process was asked for calls that may not have been made yet.
    asked: bool,
}

/// Whether two runs of bytes have one in common.
fn meet(at: u64, len: u64, other: u64, other_len: u64) -> bool {
    at < other + other_len && other < at + len
}

/// Has `what` done to the pages from `at`, at once or page by page: the host takes only pages of one
/// mapping of its, and two may lie side by side.
fn whole_or_by_page(at: u64, len: u64, what: impl Fn(u64, u64) -> Result<()>) -> Result<()> {
    match what(at, len) {
        Err(error) if error.raw_os_error() == Some(libc::ENOENT) && len > PAGE => {
            (0..len / PAGE).try_for_each(|page| what(at + page * PAGE, PAGE))
        }
        done => done,
    }
}

/// The process has no memory any more once it has ended, which is said as its own answers say it.
fn ended(error: Error) -> Error {
    match error.raw_os_error() {
        Some(libc::ESRCH) => ErrorKind::BrokenPipe.into(),
        _ => error,
    }
}

/// Why `what` could not be done from here to the `len` bytes at `at`, which only the message says: the
/// process has no part in it.
fn failed(error: Error, what: &str, at: u64, len: u64) -> Error {
    let error = ended(error);
    match error.raw_os_error() {
        Some(_) => Error::new(
            error.kind(),
            format!("{error}, of {what} from outside at {at:#x}, {len:#x} bytes"),
        ),
        None => error,
    }
}

impl Looked {
    /// `inner` has the process make the calls that are not made from here, and only what is in
    /// `addresses` is looked after. `offered` is asked once.
    pub fn new(inner: Box<dyn Calls>, addresses: Range<u64>, offered: Offered) -> Self {
        Self {
            inner,
            addresses,
            offered: Some(offered),
            outside: None,
            more: true,
            pages: Ranges::default(),
            due: Vec::new(),
            asked: false,
        }
    }

    /// Has the process make every call it was asked for, then does what is due from here.
    fn settle(&mut self) -> Result<()> {
        self.asked = false;
        self.inner.finish()?;
        let due = std::mem::take(&mut self.due);
        let Some(outside) = &self.outside else {
            return Ok(());
        };
        for (at, len, what) in due {
            let done = match what {
                // Written at once: a page of its own, rather than the host's page of zeros first.
                Due::Zeros { write: true } if len == PAGE => outside.put(at, &ZEROS, true),
                Due::Zeros { write: true } => {
                    whole_or_by_page(at, len, |at, len| outside.zeros(at, len))
                }
                Due::Zeros { write: false } => (0..len / PAGE)
                    .try_for_each(|page| outside.put(at + page * PAGE, &ZEROS, false)),
                Due::Open => whole_or_by_page(at, len, |at, len| outside.writable(at, len, true)),
            };
            done.map_err(|error| failed(error, &format!("{what:?}"), at, len))?;
        }
        Ok(())
    }

    /// Nothing is due any more for the pages from `at`, which something else is done to next.
    fn settle_for(&mut self, at: u64, len: u64) -> Result<()> {
        match (self.due.iter()).any(|&(due, due_len, _)| meet(at, len, due, due_len)) {
            true => self.settle(),
            false => Ok(()),
        }
    }

    fn due(&mut self, at: u64, len: u64, what: Due) {
        if let Some((from, before, last)) = self.due.last_mut() {
            if *last == what && *from + *before == at {
                *before += len;
                return;
            }
        }
        self.due.push((at, len, what));
    }

    /// The pages from `at` are `how` now, one run with those beside them that are too.
    fn mark(&mut self, at: u64, len: u64, how: How) {
        self.pages.cut(at, len / PAGE);
        let (mut from, mut to) = (at, at + len);
        let beside = |page| (self.pages.first_in(page, page + PAGE)).filter(|run| run.2 == how);
        if let Some((start, ..)) = beside(from - PAGE) {
            from = start;
        }
        if let Some((start, count, _)) = beside(to) {
            to = start + count * PAGE;
        }
        self.pages.put(from, (to - from) / PAGE, how);
    }

    /// The pages from `at`, part by part, each with where the next begins.
    fn part(&self, at: u64, len: u64, from: u64) -> Option<(u64, u64, Option<How>)> {
        let (start, pages, how) = self.pages.part_from(at, len / PAGE, from)?;
        Some((start, pages * PAGE, how))
    }

    /// The process has other calls to make for the pages next, so it makes this one too.
    fn ask_protect(&mut self, at: u64, len: u64, access: Access) -> Result<()> {
        self.asked = true;
        self.inner.protect(at, len, access)
    }

    /// Whether pages have `access` with the rights every looked after mapping has, and what can be
    /// changed from here.
    fn usual(&self, access: Access) -> bool {
        let protects = self.outside.as_ref().is_some_and(Outside::protects);
        access.read && !access.execute && (access.write || protects)
    }

    /// Has no page be at the pages from `at`, which are `how`, and the mapping there be as it was first.
    fn vacate(&mut self, at: u64, len: u64, how: How) -> Result<()> {
        if how != How::Missing {
            self.asked = true;
            self.inner.empty(at, len)?;
        }
        if matches!(how, How::Aside { .. }) {
            self.ask_protect(at, len, Access::READ_WRITE)?;
        }
        self.mark(at, len, How::Missing);
        Ok(())
    }

    fn ask_map(&mut self, at: u64, len: u64, access: Access, shows: Shows) -> Result<()> {
        self.asked = true;
        self.inner.map(at, len, access, shows)
    }

    fn map_nothing(&mut self, at: u64, len: u64) -> Result<()> {
        // An empty mapping in place of a large one gives back the host's page tables too.
        if len >= TABLE {
            let mut next = at;
            while let Some((start, part, how)) = self.part(at, len, next) {
                next = start + part;
                if how.is_some_and(|how| how != How::Missing) {
                    self.pages.cut(at, len / PAGE);
                    return self.ask_map(at, len, NO_ACCESS, Shows::Nothing);
                }
            }
        }
        let mut next = at;
        while let Some((start, part, how)) = self.part(at, len, next) {
            next = start + part;
            match how {
                Some(how) => self.vacate(start, part, how)?,
                None => self.ask_map(start, part, NO_ACCESS, Shows::Nothing)?,
            }
        }
        Ok(())
    }

    fn map_fresh(&mut self, at: u64, len: u64, access: Access) -> Result<()> {
        let mut next = at;
        while let Some((start, part, how)) = self.part(at, len, next) {
            next = start + part;
            let Some(how) = how else {
                self.ask_map(start, part, access, Shows::Fresh)?;
                continue;
            };
            self.vacate(start, part, how)?;
            if self.usual(access) {
                let write = access.write;
                self.due(start, part, Due::Zeros { write });
                self.mark(start, part, if write { How::Open } else { How::Closed });
            } else {
                // Its rights first, so that no thread meets the pages with others.
                self.ask_protect(start, part, access)?;
                self.due(start, part, Due::Zeros { write: true });
                self.mark(start, part, How::Aside { closed: false });
            }
        }
        Ok(())
    }

    fn protect_part(&mut self, at: u64, len: u64, access: Access, how: How) -> Result<()> {
        let closed = matches!(how, How::Closed | How::Aside { closed: true });
        let wanted = if access.write { How::Open } else { How::Closed };
        let usual = self.usual(access);
        match how {
            How::Open | How::Closed if usual && how == wanted => return Ok(()),
            How::Open | How::Closed if usual && !self.asked => {
                if let Some(outside) = &self.outside {
                    whole_or_by_page(at, len, |at, len| outside.writable(at, len, access.write))
                        .map_err(|error| failed(error, &format!("{wanted:?}"), at, len))?;
                }
                self.mark(at, len, wanted);
                return Ok(());
            }
            // The process is asked for something already. They may be written once that is done.
            How::Closed if usual => {}
            _ => self.ask_protect(at, len, access)?,
        }
        if closed && access.write {
            self.due(at, len, Due::Open);
        }
        let closed = closed && !access.write;
        let usual = access == Access::READ_WRITE;
        self.mark(
            at,
            len,
            if usual {
                How::Open
            } else {
                How::Aside { closed }
            },
        );
        Ok(())
    }
}

impl Calls for Looked {
    fn map(&mut self, address: u64, len: u64, access: Access, shows: Shows) -> Result<()> {
        self.settle_for(address, len)?;
        match shows {
            Shows::Nothing => self.map_nothing(address, len),
            Shows::Fresh => self.map_fresh(address, len, access),
            Shows::Pool(_) | Shows::Empty | Shows::File { .. } => {
                self.pages.cut(address, len / PAGE);
                self.ask_map(address, len, access, shows)
            }
        }
    }

    fn protect(&mut self, address: u64, len: u64, access: Access) -> Result<()> {
        self.settle_for(address, len)?;
        let mut next = address;
        while let Some((start, part, how)) = self.part(address, len, next) {
            next = start + part;
            match how {
                Some(how) => self.protect_part(start, part, access, how)?,
                None => self.ask_protect(start, part, access)?,
            }
        }
        Ok(())
    }

    fn close(&mut self, address: u64, len: u64) -> Result<()> {
        self.settle_for(address, len)?;
        let mut next = address;
        while let Some((start, part, how)) = self.part(address, len, next) {
            next = start + part;
            // Where pages are looked after, a thread faults once one has left.
            if how.is_none() {
                self.ask_protect(start, part, NO_ACCESS)?;
            }
        }
        Ok(())
    }

    fn move_pages(&mut self, from: u64, len: u64, to: u64) -> Result<()> {
        self.settle_for(from, len)?;
        self.settle_for(to, len)?;
        self.pages.cut(to, len / PAGE);
        self.asked = true;
        self.inner.move_pages(from, len, to)?;
        // What the pages leave is looked after still. Where they come to is not.
        let mut next = from;
        while let Some((start, part, how)) = self.part(from, len, next) {
            next = start + part;
            if matches!(how, Some(How::Aside { .. })) {
                self.ask_protect(start, part, Access::READ_WRITE)?;
            }
            if how.is_some() {
                self.mark(start, part, How::Missing);
            }
        }
        Ok(())
    }

    fn empty(&mut self, address: u64, len: u64) -> Result<()> {
        self.settle_for(address, len)?;
        self.asked = true;
        self.inner.empty(address, len)
    }

    fn save(&mut self, from: u64, len: u64, at: u64) -> Result<()> {
        self.settle_for(from, len)?;
        self.asked = true;
        self.inner.save(from, len, at)
    }

    fn load(&mut self, at: u64, len: u64, to: u64) -> Result<()> {
        self.settle_for(to, len)?;
        self.asked = true;
        self.inner.load(at, len, to)
    }

    fn zero(&mut self, at: u64, len: u64) -> Result<()> {
        self.inner.zero(at, len)
    }

    fn give_file(&mut self, number: u32, file: RawFd) -> Result<()> {
        self.inner.give_file(number, file)
    }

    fn take_file(&mut self, number: u32) -> Result<()> {
        self.inner.take_file(number)
    }

    fn finish(&mut self) -> Result<()> {
        self.settle()
    }

    fn unlooked(&mut self, at: u64) -> Result<Option<(u64, u64)>> {
        if let Some(offered) = self.offered.take() {
            // The process says what it offers before it makes its first call.
            self.settle()?;
            self.outside = offered();
        }
        if self.outside.is_none() || !self.more {
            return Ok(None);
        }
        if !self.addresses.contains(&at) || self.pages.first_in(at, at + PAGE).is_some() {
            return Ok(None);
        }
        let (from, to) = self.pages.beside(at);
        Ok(Some((
            from.max(self.addresses.start),
            to.min(self.addresses.end),
        )))
    }

    fn look_after(&mut self, at: u64, len: u64) -> Result<()> {
        // An error of what was asked for before is not one of this.
        self.settle()?;
        self.inner.map(at, len, NO_ACCESS, Shows::Nothing)?;
        self.inner.finish()?;
        let Some(outside) = &self.outside else {
            return Ok(());
        };
        // Looked after before any page can come there: the host would put one there itself.
        let looked = outside.look_after(at, len).map_err(ended).and_then(|()| {
            self.inner.protect(at, len, Access::READ_WRITE)?;
            self.inner.finish()
        });
        match looked {
            Ok(()) => {
                self.mark(at, len, How::Missing);
                Ok(())
            }
            // The host sets no memory aside for so much (vm.overcommit_memory), or has no more
            // mappings: it is as before, a mapping of nothing, and the process is asked from now on.
            Err(error) if error.raw_os_error().is_some() => {
                self.more = false;
                Ok(())
            }
            Err(error) => Err(error),
        }
    }

    fn leave_alone(&mut self, at: u64, len: u64) -> Result<()> {
        self.settle_for(at, len)?;
        self.pages.cut(at, len / PAGE);
        Ok(())
    }

    fn leave_all(&mut self) -> Result<()> {
        self.settle()?;
        for (at, pages, _) in std::mem::take(&mut self.pages).all() {
            self.ask_map(at, pages * PAGE, NO_ACCESS, Shows::Nothing)?;
        }
        Ok(())
    }
}
