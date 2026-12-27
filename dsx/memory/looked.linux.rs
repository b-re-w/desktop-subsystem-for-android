//! The calls of an address space, where the host lets the process's memory be changed from outside
//! ([`crate::outside`]): what the kernel's process can do by itself it does, and a thread of the guest
//! process is asked for the rest.
//!
//! A thread that is asked has to get its turn on a processor first, and when every processor is busy
//! that takes longer than all it is asked for. So whole parts of the guest's addresses where nothing is
//! are looked after ahead ([`Calls::look_after`]): they are one private mapping that may be read and
//! written, and holds no page. A touch of it is a fault, as a touch of nothing is. In there a page of the
//! process's own comes, and loses and gets the right to be written, with no thread of the process. A page
//! goes with a call that leaves the mapping, so the next one there comes the same way: nobody waits for
//! that call where the host can move the page away first ([`Looked::with_away`]). What a program
//! reads where it wrote nothing yet is the host's own page of zeros, which is no memory of anybody's
//! ([`Calls::show_zeros`]), and its first write there only needs the right to.
//!
//! New pages that come many at a time are left to the host ([`How::Free`]): it puts each there at the first
//! touch, as for any program, which costs it less than to make one of its zeros into a page. They are looked
//! after again before anything is done to them that needs it, and so are pages that moved or that the
//! process mapped itself.
//!
//! The rest is as it is without this: pages of the pool and of files, a page that the guest may run, and one
//! that is kept with no access. Their addresses are not looked after any more, or have rights that are
//! theirs alone ([`How::Aside`]).
//!
//! What is written down here is all there is of what the host looks after, and the host changes that by
//! itself in some cases:
//!
//! - It looks after no page that was moved, nor after what that became one mapping with
//!   ([`Outside::look_after`]). So pages are moved only once nobody looks after them.
//! - A page that goes by madvise() leaves its place looked after, or not, as it was. So a place that is left
//!   to the host is looked after again before its pages go: a touch would bring one there otherwise.
//! - A new mapping is not looked after.
//! - It has only so many mappings for a process (`vm.max_map_count`), and refuses to look after a part of one, or
//!   to leave it, when that would make one too many. What it refused goes the way it goes without this.
//! - What it no longer looks after can be written again, whatever was said of it before.
//!
//! The parts take addresses and no memory. What is written down of them is by run, not by page.

use crate::calls::{Calls, Empties, Shows, NO_ACCESS};
use crate::outside::Outside;
use crate::space::{joined, Along, Ranges};
use crate::{Access, PAGE};
use std::io::{Error, ErrorKind, Result};
use std::ops::Range;
use std::os::fd::RawFd;
use std::sync::Arc;

/// Gives what the process offered, once and after it made a call that it was asked for. `None` when it
/// had nothing to offer.
pub type Offered = Box<dyn FnOnce() -> Option<Outside> + Send>;

/// The bytes whose entries are one page of the host's page tables.
const TABLE: u64 = 512 * PAGE;

/// New pages that come together are left to the host ([`How::Free`]) from so many bytes on. The host puts a
/// page there at the first touch as it does for any program, and one that is never touched takes no
/// memory. For fewer it is not worth that the host has one mapping more meanwhile.
const FREE_LEAST: u64 = 16 * PAGE;

/// Pages whose right to write changes are one request to the host with those up to so many bytes
/// further on, if what is between has nothing to lose by it. To look at as many pages takes the host
/// less than another request does.
const NEAR: u64 = 64 * PAGE;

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
    /// As `Closed`, and none is the process's own: they read as zeros.
    Zeros,
    /// Their part of the mapping has other rights, which only the process changes. `closed` as above, for
    /// when it has the usual ones again, and `free` for one that is as `Free` then.
    Aside { closed: bool, free: bool },
    /// They may be read and written, and nobody looks after them: the host itself puts a page of zeros where
    /// one is touched. The kernel has all of them, whether they were touched or not.
    Free,
}

impl How {
    fn closed(self) -> bool {
        matches!(
            self,
            How::Closed | How::Zeros | How::Aside { closed: true, .. }
        )
    }

    fn free(self) -> bool {
        matches!(self, How::Free | How::Aside { free: true, .. })
    }

    /// The same pages with other rights, which their process gives them.
    fn aside(self) -> Self {
        How::Aside {
            closed: self.closed(),
            free: self.free(),
        }
    }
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
    /// The host's page of zeros comes, to be read.
    Shown,
    /// Nobody looks after the pages any more, and the host puts one where a touch is ([`How::Free`]).
    Free,
    /// A page comes with what is in the one at `from` by then, to be written or not.
    As { from: u64, write: bool },
    /// The pages may be written, or not any more. Others in between are not there or are so already.
    Rights { write: bool },
    /// The pages go, to `to` among those that the process gives back ([`Away`]).
    Away { to: u64 },
}

#[cfg(feature = "history")]
impl Due {
    fn name(self) -> &'static str {
        match self {
            Due::Zeros { write: true } => "made: zeros to write",
            Due::Zeros { write: false } => "made: zeros to read",
            Due::Shown => "made: the page of zeros",
            Due::Free => "made: left to the host",
            Due::As { .. } => "made: a copy",
            Due::Rights { write: true } => "made: may be written",
            Due::Rights { write: false } => "made: may be read alone",
            Due::Away { .. } => "made: moved away",
        }
    }
}

/// Addresses that pages go to which the guest has no more. The host takes them back only from a thread of
/// their process, but they are gone from the guest once they were moved, so nobody waits for that thread.
struct Away {
    at: u64,
    len: u64,
    /// How many of the bytes have a page, from the first on.
    used: u64,
    /// The process was asked to give those back, and may be at it.
    going: bool,
}

/// What was done to the pages of a process, the last some hundred things: for a message about a change that the
/// host refused.
#[cfg(feature = "history")]
#[derive(Default)]
struct History {
    /// The pass, what was done, where, and to how many bytes.
    done: std::collections::VecDeque<(u64, &'static str, u64, u64)>,
    passes: u64,
}

#[cfg(feature = "history")]
impl History {
    const MOST: usize = 512;

    /// The things that were done to a page at the `len` bytes from `at`, the last at the end.
    fn of(&self, at: u64, len: u64) -> String {
        let its = |&&(_, _, from, bytes): &&(u64, &str, u64, u64)| meet(at, len, from, bytes);
        let mut said = format!("pass {}; done there:", self.passes);
        for (pass, what, from, bytes) in self.done.iter().filter(its) {
            said += &format!(" [{pass}: {what}, {from:#x} for {bytes:#x}]");
        }
        said
    }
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
    /// Who may take pages away before its code runs on ([`Calls::goes_by`]).
    thread: Option<Arc<dyn Empties>>,
    /// The pages that go so once the changes of this pass were made.
    going: Option<(u64, u64)>,
    /// Those a thread was told of last, which may be there until its code runs.
    told: Option<(u64, u64, Arc<dyn Empties>)>,
    away: Option<Away>,
    /// The rights of the pages that move next ([`Calls::protect_to_move`]).
    come_with: Option<(u64, u64, Access)>,
    #[cfg(feature = "history")]
    history: History,
}

/// Whether two runs of bytes have one in common.
fn meet(at: u64, len: u64, other: u64, other_len: u64) -> bool {
    at < other + other_len && other < at.saturating_add(len)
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

/// Has the host's page of zeros come at each of the pages from `at` that is not there.
fn come_where_none_is(outside: &Outside, at: u64, len: u64) -> Result<()> {
    (0..len / PAGE).try_for_each(|page| match outside.zeros(at + page * PAGE, PAGE) {
        // A thread touched it while nobody looked after it.
        Err(error) if error.raw_os_error() == Some(libc::EEXIST) => Ok(()),
        done => done,
    })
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
            thread: None,
            going: None,
            told: None,
            away: None,
            come_with: None,
            #[cfg(feature = "history")]
            history: History::default(),
        }
    }

    /// Writes down that `what` is done to the `len` bytes from `at`, in a build that keeps that.
    fn note(&mut self, _what: &'static str, _at: u64, _len: u64) {
        #[cfg(feature = "history")]
        {
            let History { done, passes } = &mut self.history;
            if done.len() == History::MOST {
                done.pop_front();
            }
            done.push_back((*passes, _what, _at, _len));
        }
    }

    /// `error`, of a change that the host refused at the `len` bytes from `at`, with all that is known of
    /// them.
    fn with_history(&self, error: Error, _at: u64, _len: u64) -> Error {
        #[cfg(feature = "history")]
        if error.kind() != ErrorKind::BrokenPipe {
            let (kind, now) = (error.kind(), self.inner.said_of(_at));
            let done = self.history.of(_at, _len);
            return Error::new(kind, format!("{error}; {now}; {done}"));
        }
        error
    }

    /// `away` is looked after by the process itself, before any code of its guest runs, and used for
    /// nothing else: pages that go are moved there from here, where the host can.
    pub fn with_away(mut self, away: Range<u64>) -> Self {
        self.away = Some(Away {
            at: away.start,
            len: away.end - away.start,
            used: 0,
            going: false,
        });
        self
    }

    /// Has the process make every call it was asked for, then does what is due from here.
    fn settle(&mut self) -> Result<()> {
        self.inner.finish()?;
        let due = std::mem::take(&mut self.due);
        let Some(outside) = &self.outside else {
            return Ok(());
        };
        let mut refused = Vec::new();
        #[cfg(feature = "history")]
        let mut made = Vec::new();
        for (at, len, what) in due {
            let done = match what {
                // Written at once: a page of its own, rather than the host's page of zeros first.
                Due::Zeros { write: true } if len == PAGE => outside.put(at, &ZEROS, true),
                Due::Zeros { write: true } => {
                    whole_or_by_page(at, len, |at, len| outside.zeros(at, len))
                }
                Due::Zeros { write: false } => (0..len / PAGE)
                    .try_for_each(|page| outside.put(at + page * PAGE, &ZEROS, false)),
                // A host that has no more mappings for the process has its pages of zeros come at once.
                Due::Free => match outside.forget(at, len) {
                    Err(error) if error.raw_os_error() == Some(libc::ENOMEM) => outside
                        .look_after(at, len)
                        .and_then(|()| come_where_none_is(outside, at, len))
                        .map(|()| refused.push((at, len))),
                    done => done,
                },
                // By the host's mapping no write is refused before the second request.
                Due::Shown => whole_or_by_page(at, len, |at, len| outside.zeros(at, len))
                    .and_then(|()| self.change_rights(outside, at, len, false)),
                Due::As { from, write } => {
                    let mut bytes = [0; PAGE as usize];
                    (self.inner.read(from, &mut bytes))
                        .and_then(|()| outside.put(at, &bytes, write))
                }
                Due::Rights { write } => self.change_rights(outside, at, len, write),
                Due::Away { to } => {
                    // Some pages the host moves for nobody.
                    outside.take(at, to, len).or_else(|_| {
                        self.inner.empty(at, len)?;
                        self.inner.finish()
                    })
                }
            };
            if let Err(error) = done {
                let error = failed(error, &format!("{what:?}"), at, len);
                // Those of this very pass too.
                #[cfg(feature = "history")]
                for (what, at, len) in made {
                    self.note(what, at, len);
                }
                return Err(self.with_history(error, at, len));
            }
            #[cfg(feature = "history")]
            made.push((what.name(), at, len));
        }
        #[cfg(feature = "history")]
        for (what, at, len) in made {
            self.note(what, at, len);
        }
        for (at, len) in refused {
            self.mark(at, len, How::Open);
        }
        Ok(())
    }

    /// Has the pages from `at` looked after again, which are [`How::Free`] and as every call asked for so far
    /// leaves them. With `stay` each of them is there from then on, touched or not. Without it they go next,
    /// and only after this, so that no touch brings one meanwhile. Whether they are looked after: when the
    /// host has no more mappings for the process they are not, and the process has to do what is next.
    fn take_back(&mut self, at: u64, len: u64, stay: bool) -> Result<bool> {
        self.settle()?;
        self.note("looked after again", at, len);
        if stay {
            // Before: one that is looked after and not there can be written by nobody, and the kernel may
            // be about to.
            self.inner.fill(at, len)?;
        }
        let Some(outside) = &self.outside else {
            return Ok(false);
        };
        match outside.look_after(at, len).map_err(ended) {
            Ok(()) => {
                self.mark(at, len, How::Open);
                Ok(true)
            }
            Err(error) if error.raw_os_error() == Some(libc::ENOMEM) => {
                // Some of it may be. To undo it takes no mapping more than there were before, which
                // the limit let be.
                outside.forget(at, len).map_err(ended)?;
                self.pages.cut(at, len / PAGE);
                Ok(false)
            }
            Err(error) => Err(error),
        }
    }

    /// Whether the pages from `at` are left to the host once the process mapped them there, to be read and
    /// written: they can be looked after again when that is of use.
    fn leaves(&self, at: u64, len: u64) -> bool {
        self.more
            && self.usual(Access::READ)
            && self.addresses.start <= at
            && at + len <= self.addresses.end
    }

    /// The pages from `at`, which move next, are not looked after any more ([`Outside::forget`]). Those that
    /// the guest reaches may not be touched meanwhile: with `closed` their process has made the call that says
    /// so when this looks at them.
    fn forget(&mut self, at: u64, len: u64, closed: bool) -> Result<()> {
        if self.pages.first_in(at, at + len).is_none() {
            return Ok(());
        }
        if closed {
            self.settle()?;
        }
        let mut next = at;
        while let Some((start, part, how)) = self.part(at, len, next) {
            next = start + part;
            if let (true, Some(outside)) = (how.is_some_and(|how| !how.free()), &self.outside) {
                (outside.forget(start, part))
                    .map_err(|error| failed(error, "Forget", start, part))?;
            }
        }
        self.pages.cut(at, len / PAGE);
        Ok(())
    }

    /// Nothing is due any more for the pages from `at`, which something else is done to next.
    fn settle_for(&mut self, at: u64, len: u64) -> Result<()> {
        self.empty_for(at, len)?;
        let has = |&(due, due_len, what): &(u64, u64, Due)| {
            // What a copy is of stays as it is until the copy is made.
            let from = matches!(what, Due::As { from, .. } if meet(at, len, from, PAGE));
            from || meet(at, len, due, due_len)
        };
        match self.due.iter().any(has) {
            true => self.settle(),
            false => Ok(()),
        }
    }

    /// No thread takes pages away from the pages from `at` any more: those that are there still go now.
    fn empty_for(&mut self, at: u64, len: u64) -> Result<()> {
        if let Some((from, bytes)) = self.going.take_if(|it| meet(at, len, it.0, it.1)) {
            self.note("emptied, as it was to be told", from, bytes);
            self.inner.empty(from, bytes)?;
        }
        if let Some((from, bytes, thread)) = self.told.take_if(|it| meet(at, len, it.0, it.1)) {
            let there = thread.takes_back();
            let there = there.map_err(|error| self.with_history(error, from, bytes))?;
            let what = match there {
                true => "emptied, as its thread had not",
                false => "its thread had emptied it",
            };
            self.note(what, from, bytes);
            if there {
                self.inner.empty(from, bytes)?;
            }
        }
        Ok(())
    }

    /// The pages from `at`, which are `how`, go and nothing comes there with this change.
    fn go(&mut self, at: u64, len: u64, mut how: How) -> Result<()> {
        if how == How::Free {
            if !self.take_back(at, len, false)? {
                return self.inner.map(at, len, NO_ACCESS, Shows::Nothing);
            }
            how = How::Open;
        }
        let there = matches!(how, How::Open | How::Closed | How::Zeros);
        if !there {
            return self.vacate(at, len, how);
        }
        if self.thread.is_none() {
            return match self.goes_away(at, len)? {
                true => Ok(()),
                false => self.vacate(at, len, how),
            };
        }
        match &mut self.going {
            None => self.going = Some((at, len)),
            Some((from, bytes)) if *from + *bytes == at => *bytes += len,
            // It is told of one run alone.
            Some(_) => return self.vacate(at, len, how),
        }
        self.mark(at, len, How::Missing);
        Ok(())
    }

    /// Whether the pages from `at`, which are there, are to be moved away once the process made its calls.
    fn goes_away(&mut self, at: u64, len: u64) -> Result<bool> {
        let moves = self.outside.as_ref().is_some_and(Outside::moves);
        let Some(away) = self.away.as_mut().filter(|_| moves) else {
            return Ok(false);
        };
        if len > away.len {
            return Ok(false);
        }
        if away.going {
            // Mostly it has done so long before.
            self.inner.finish()?;
            (away.used, away.going) = (0, false);
        }
        if away.used + len > away.len {
            return Ok(false);
        }
        let to = away.at + away.used;
        away.used += len;
        self.mark(at, len, How::Missing);
        if let Some((from, before, Due::Away { to: first })) = self.due.last_mut() {
            if *from + *before == at && *first + *before == to {
                *before += len;
                return Ok(true);
            }
        }
        self.due.push((at, len, Due::Away { to }));
        Ok(true)
    }

    /// Has the process give back what was moved away, in its own time.
    fn give_back(&mut self) -> Result<()> {
        match &mut self.away {
            Some(away) if away.used > 0 && !away.going => {
                away.going = true;
                self.inner.empty(away.at, away.used)?;
                self.inner.leave()
            }
            _ => Ok(()),
        }
    }

    /// Tells the thread of the pages that it is to take away.
    fn tell(&mut self) -> Result<()> {
        let Some((at, len)) = self.going.take() else {
            return Ok(());
        };
        if let Some(thread) = self.thread.clone() {
            if thread.empties(at, len) {
                self.note("its thread is told to empty it", at, len);
                self.told = Some((at, len, thread));
                return Ok(());
            }
        }
        self.note("emptied, as its thread has others", at, len);
        self.inner.empty(at, len)?;
        self.inner.finish()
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

    /// New pages come from `at`, to be written, once the process made its calls. Together with those asked for
    /// just before them they may be enough to be left to the host ([`FREE_LEAST`]): the kernel tells of a page
    /// that a program touched and of those it brings with it as two runs, since they lie apart in the pool.
    fn due_new(&mut self, at: u64, len: u64) {
        let (mut from, mut all) = (at, len);
        if let Some(&(before, bytes, what)) = self.due.last() {
            let new = matches!(what, Due::Zeros { write: true } | Due::Free);
            let its = self.part(before, bytes, before);
            // All of them, with the usual rights: what else was done to one had these settled first.
            let usual = |(start, part, how)| {
                (start, part) == (before, bytes) && matches!(how, Some(How::Open | How::Free))
            };
            if new && before + bytes == at && its.is_some_and(usual) {
                self.due.pop();
                (from, all) = (before, bytes + len);
            }
        }
        let (what, how) = match all >= FREE_LEAST {
            true => (Due::Free, How::Free),
            false => (Due::Zeros { write: true }, How::Open),
        };
        self.due.push((from, all, what));
        self.mark(from, all, how);
    }

    fn change_rights(&self, outside: &Outside, at: u64, len: u64, write: bool) -> Result<()> {
        match outside.writable(at, len, write) {
            // More than one of the host's mappings: the pages alone, and not what is between them.
            Err(error) if error.raw_os_error() == Some(libc::ENOENT) => {}
            done => return done,
        }
        let mut next = at;
        while let Some((start, part, how)) = self.part(at, len, next) {
            next = start + part;
            if how.is_some_and(|how| how != How::Missing) {
                whole_or_by_page(start, part, |at, len| outside.writable(at, len, write))?;
            }
        }
        Ok(())
    }

    /// The pages from `at` may be written, or not any more, once the process made its calls.
    fn due_rights(&mut self, at: u64, len: u64, write: bool) {
        let what = Due::Rights { write };
        if let Some(&(from, before, last)) = self.due.last() {
            let end = from + before;
            if last == what && end <= at && at - end <= NEAR && self.are_so(end, at, write) {
                self.due.pop();
                self.due.push((from, at + len - from, what));
                return;
            }
        }
        self.due.push((at, len, what));
    }

    /// Whether all that is between two addresses is looked after, and is not there or has the right to
    /// write already as `write` says.
    fn are_so(&self, from: u64, to: u64, write: bool) -> bool {
        let is_so = |how| match how {
            How::Missing => true,
            How::Open => write,
            How::Closed | How::Zeros => !write,
            How::Aside { .. } | How::Free => false,
        };
        let mut next = from;
        while next < to {
            match self.part(from, to - from, next) {
                Some((start, part, Some(how))) if is_so(how) => next = start + part,
                _ => return false,
            }
        }
        true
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

    /// Whether the page at `at` is written down here at all.
    fn looks_after(&self, at: u64) -> bool {
        self.pages.first_in(at, at + PAGE).is_some()
    }

    /// Whether pages have `access` with the rights every looked after mapping has, and what can be
    /// changed from here.
    fn usual(&self, access: Access) -> bool {
        let protects = self.outside.as_ref().is_some_and(Outside::protects);
        access.read && !access.execute && (access.write || protects)
    }

    /// Has no page be at the pages from `at`, which are `how`, and the mapping there be as it was first.
    fn vacate(&mut self, at: u64, len: u64, how: How) -> Result<()> {
        if how == How::Free && !self.take_back(at, len, false)?
            || matches!(how, How::Aside { free: true, .. })
        {
            // Nothing looks after them, so nothing may be there that a touch brings a page to.
            self.pages.cut(at, len / PAGE);
            return self.inner.map(at, len, NO_ACCESS, Shows::Nothing);
        }
        if how != How::Missing {
            self.note("emptied", at, len);
            self.inner.empty(at, len)?;
        }
        if matches!(how, How::Aside { .. }) {
            self.inner.protect(at, len, Access::READ_WRITE)?;
        }
        self.mark(at, len, How::Missing);
        Ok(())
    }

    fn map_nothing(&mut self, at: u64, len: u64) -> Result<()> {
        // An empty mapping in place of a large one gives back the host's page tables too.
        if len >= TABLE {
            let mut next = at;
            while let Some((start, part, how)) = self.part(at, len, next) {
                next = start + part;
                if how.is_some_and(|how| how != How::Missing) {
                    self.pages.cut(at, len / PAGE);
                    return self.inner.map(at, len, NO_ACCESS, Shows::Nothing);
                }
            }
        }
        let mut next = at;
        while let Some((start, part, how)) = self.part(at, len, next) {
            next = start + part;
            match how {
                Some(how) => self.go(start, part, how)?,
                None => self.inner.map(start, part, NO_ACCESS, Shows::Nothing)?,
            }
        }
        Ok(())
    }

    fn map_fresh(&mut self, at: u64, len: u64, access: Access) -> Result<()> {
        let mut next = at;
        while let Some((start, part, how)) = self.part(at, len, next) {
            next = start + part;
            let Some(how) = how else {
                if access == Access::READ_WRITE && self.leaves(start, part) {
                    // As the mapping around, so that the host can make them one again.
                    self.inner.map(start, part, access, Shows::Nothing)?;
                    self.mark(start, part, How::Free);
                } else {
                    self.inner.map(start, part, access, Shows::Fresh)?;
                }
                continue;
            };
            if how == How::Zeros && access == Access::READ_WRITE {
                // A write has the host put a page there, and it is zeros like what was read.
                self.due_rights(start, part, true);
                self.mark(start, part, How::Open);
                continue;
            }
            self.vacate(start, part, how)?;
            if !self.looks_after(start) {
                // The host has no more mappings for it.
                self.inner.map(start, part, access, Shows::Fresh)?;
            } else if access == Access::READ_WRITE && self.usual(Access::READ) {
                self.due_new(start, part);
            } else if self.usual(access) {
                let write = access.write;
                self.due(start, part, Due::Zeros { write });
                self.mark(start, part, if write { How::Open } else { How::Closed });
            } else {
                // Its rights first, so that no thread meets the pages with others.
                self.inner.protect(start, part, access)?;
                self.due(start, part, Due::Zeros { write: true });
                self.mark(start, part, How::Open.aside());
            }
        }
        Ok(())
    }

    fn protect_part(&mut self, at: u64, len: u64, access: Access, mut how: How) -> Result<()> {
        if how == How::Free && access != Access::READ_WRITE && self.usual(access) {
            if !self.take_back(at, len, true)? {
                return self.inner.protect(at, len, access);
            }
            how = How::Open;
        }
        if how == How::Zeros {
            // They are not the process's own, and the kernel lets nobody write them.
            if access.write {
                return Err(ErrorKind::InvalidInput.into());
            }
            if access == Access::READ {
                return Ok(());
            }
        }
        let (closed, free) = (how.closed(), how.free());
        let wanted = if access.write { How::Open } else { How::Closed };
        let usual = self.usual(access);
        match how {
            How::Open | How::Closed if usual && how == wanted => return Ok(()),
            How::Free if access == Access::READ_WRITE => return Ok(()),
            How::Open | How::Closed if usual => {
                self.due_rights(at, len, access.write);
                self.mark(at, len, wanted);
                return Ok(());
            }
            _ => self.inner.protect(at, len, access)?,
        }
        if closed && access.write {
            self.due_rights(at, len, true);
        }
        let closed = closed && !access.write;
        let usual = access == Access::READ_WRITE;
        self.mark(
            at,
            len,
            match (usual, free) {
                (true, true) => How::Free,
                (true, false) => How::Open,
                (false, free) => How::Aside { closed, free },
            },
        );
        Ok(())
    }
}

impl Calls for Looked {
    fn map(&mut self, address: u64, len: u64, access: Access, shows: Shows) -> Result<()> {
        self.settle_for(address, len)?;
        let what = match shows {
            Shows::Nothing => "nothing is there",
            Shows::Fresh => "a new page",
            Shows::Empty => "an empty place",
            Shows::Pool(_) => "a page of the pool",
            Shows::File { .. } => "a page of a file",
        };
        self.note(what, address, len);
        match shows {
            Shows::Nothing => self.map_nothing(address, len),
            Shows::Fresh => self.map_fresh(address, len, access),
            // Where pages are looked after a touch of none fails too, whoever makes it.
            Shows::Empty => {
                let mut next = address;
                while let Some((start, part, how)) = self.part(address, len, next) {
                    next = start + part;
                    match how {
                        Some(how) => self.vacate(start, part, how)?,
                        None => self.inner.map(start, part, access, shows)?,
                    }
                }
                Ok(())
            }
            Shows::Pool(_) | Shows::File { .. } => {
                self.pages.cut(address, len / PAGE);
                self.inner.map(address, len, access, shows)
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
                None => self.inner.protect(start, part, access)?,
            }
        }
        Ok(())
    }

    fn close(&mut self, address: u64, len: u64) -> Result<()> {
        self.settle_for(address, len)?;
        let mut next = address;
        while let Some((start, part, how)) = self.part(address, len, next) {
            next = start + part;
            self.inner.protect(start, part, NO_ACCESS)?;
            if let Some(how) = how {
                self.mark(start, part, how.aside());
            }
        }
        Ok(())
    }

    fn move_pages(&mut self, from: u64, len: u64, to: u64) -> Result<()> {
        self.settle_for(from, len)?;
        self.settle_for(to, len)?;
        self.note("moved from here", from, len);
        self.note("moved to here", to, len);
        // What pages leave and where they come to are not looked after.
        self.forget(from, len, true)?;
        self.pages.cut(to, len / PAGE);
        self.inner.move_pages(from, len, to)?;
        if self.leaves(to, len) {
            // They came with the rights they had, which their process changes next or has given them.
            let has = self
                .come_with
                .take()
                .filter(|it| (it.0, it.1) == (from, len));
            let how = match has {
                Some((.., Access::READ_WRITE)) => How::Free,
                _ => How::Free.aside(),
            };
            self.mark(to, len, how);
        }
        Ok(())
    }

    fn empty(&mut self, address: u64, len: u64) -> Result<()> {
        self.settle_for(address, len)?;
        self.inner.empty(address, len)
    }

    fn save(&mut self, from: u64, len: u64, at: u64) -> Result<()> {
        self.settle_for(from, len)?;
        self.inner.save(from, len, at)
    }

    fn load(&mut self, at: u64, len: u64, to: u64) -> Result<()> {
        self.settle_for(to, len)?;
        self.inner.load(at, len, to)
    }

    fn read(&mut self, from: u64, into: &mut [u8]) -> Result<()> {
        self.settle()?;
        self.inner.read(from, into)
    }

    fn copy(&mut self, from: u64, to: u64) -> Result<()> {
        self.settle()?;
        self.inner.copy(from, to)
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
        #[cfg(feature = "history")]
        {
            self.history.passes += 1;
        }
        self.settle()?;
        self.tell()?;
        self.give_back()
    }

    fn unlooked(&mut self, at: u64) -> Result<Option<(u64, u64)>> {
        let around = self.unlooked_place(at)?;
        Ok(around
            .filter(|_| self.addresses.contains(&at))
            .map(|(from, to)| (from.max(self.addresses.start), to.min(self.addresses.end))))
    }

    fn unlooked_place(&mut self, at: u64) -> Result<Option<(u64, u64)>> {
        if let Some(offered) = self.offered.take() {
            // The process says what it offers before it makes its first call.
            self.settle()?;
            self.outside = offered();
        }
        if self.outside.is_none() || !self.more {
            return Ok(None);
        }
        if self.pages.first_in(at, at + PAGE).is_some() {
            return Ok(None);
        }
        Ok(Some(self.pages.beside(at)))
    }

    fn look_after(&mut self, at: u64, len: u64, still: bool) -> Result<()> {
        // An error of what was asked for before is not one of this.
        self.settle()?;
        let what = match still {
            true => "looked after from now on, while no code runs",
            false => "looked after from now on",
        };
        self.note(what, at, len);
        let Some(outside) = &self.outside else {
            return Ok(());
        };
        // Looked after before any page can come there: the host would put one there itself. Where no code
        // runs nobody touches it before, and it has its rights from the start.
        let first = if still { Access::READ_WRITE } else { NO_ACCESS };
        self.inner.map(at, len, first, Shows::Nothing)?;
        let looked = (self.inner.finish())
            .and_then(|()| outside.look_after(at, len).map_err(ended))
            .and_then(|()| match still {
                true => Ok(()),
                false => {
                    self.inner.protect(at, len, Access::READ_WRITE)?;
                    self.inner.finish()
                }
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
                self.inner.map(at, len, NO_ACCESS, Shows::Nothing)
            }
            Err(error) => Err(error),
        }
    }

    fn take_in(&mut self, at: u64, len: u64) -> Result<()> {
        let free = self.unlooked(at)?;
        if !self.usual(Access::READ) || free.is_none_or(|(_, end)| end < at + len) {
            return Ok(());
        }
        // The process is asked for them, as before, when that cannot be.
        self.take_back(at, len, true).map(|_| ())
    }

    fn goes_by(&mut self, thread: Option<Arc<dyn Empties>>) {
        self.thread = thread;
    }

    fn show_zeros(&mut self, at: u64, len: u64) -> Result<bool> {
        if !self.usual(Access::READ) {
            return Ok(false);
        }
        let mut next = at;
        while let Some((start, part, how)) = self.part(at, len, next) {
            next = start + part;
            if how.is_none() {
                return Ok(false);
            }
        }
        self.settle_for(at, len)?;
        let mut next = at;
        while let Some((start, part, Some(how))) = self.part(at, len, next) {
            next = start + part;
            self.vacate(start, part, how)?;
            if !self.looks_after(start) {
                return Ok(false);
            }
        }
        self.due(at, len, Due::Shown);
        self.mark(at, len, How::Zeros);
        Ok(true)
    }

    fn come_as(&mut self, from: u64, to: u64, access: Access) -> Result<bool> {
        let Some((.., Some(how))) = self.part(to, PAGE, to) else {
            return Ok(false);
        };
        if !self.usual(access) {
            return Ok(false);
        }
        self.settle_for(to, PAGE)?;
        self.vacate(to, PAGE, how)?;
        if !self.looks_after(to) {
            return Ok(false);
        }
        let write = access.write;
        self.due(to, PAGE, Due::As { from, write });
        self.mark(to, PAGE, if write { How::Open } else { How::Closed });
        Ok(true)
    }

    fn leave_copy(&mut self, at: u64, aside: u64, access: Access) -> Result<bool> {
        let how = |place| self.part(place, PAGE, place).and_then(|(.., how)| how);
        // Nobody writes the page until it was copied.
        if how(at) != Some(How::Closed)
            || how(aside) != Some(How::Missing)
            || !self.usual(access)
            || !self.usual(Access::READ)
        {
            return Ok(false);
        }
        self.settle_for(at, PAGE)?;
        self.settle_for(aside, PAGE)?;
        let copy = Due::As {
            from: at,
            write: true,
        };
        self.due(aside, PAGE, copy);
        self.mark(aside, PAGE, How::Open);
        if access.write {
            self.due_rights(at, PAGE, true);
            self.mark(at, PAGE, How::Open);
        }
        Ok(true)
    }

    fn protect_to_move(&mut self, address: u64, len: u64, access: Access) -> Result<()> {
        self.settle_for(address, len)?;
        // The guest has none of these addresses, so it makes no difference to it when.
        self.forget(address, len, false)?;
        self.come_with = Some((address, len, access));
        self.inner.protect(address, len, access)
    }

    fn leave_alone(&mut self, at: u64, len: u64) -> Result<()> {
        self.settle_for(at, len)?;
        self.note("left alone", at, len);
        self.pages.cut(at, len / PAGE);
        Ok(())
    }

    fn leave_all(&mut self) -> Result<()> {
        self.empty_for(0, u64::MAX)?;
        self.settle()?;
        self.note("all let go of", 0, u64::MAX);
        let looked = std::mem::take(&mut self.pages);
        for (at, len) in joined(looked.all().map(|(at, pages, _)| (at, pages * PAGE))) {
            self.inner.map(at, len, NO_ACCESS, Shows::Nothing)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A process that makes every call it is asked for.
    struct Makes;

    impl Calls for Makes {
        fn map(&mut self, _: u64, _: u64, _: Access, _: Shows) -> Result<()> {
            Ok(())
        }
        fn protect(&mut self, _: u64, _: u64, _: Access) -> Result<()> {
            Ok(())
        }
        fn move_pages(&mut self, _: u64, _: u64, _: u64) -> Result<()> {
            Ok(())
        }
        fn empty(&mut self, _: u64, _: u64) -> Result<()> {
            Ok(())
        }
        fn save(&mut self, _: u64, _: u64, _: u64) -> Result<()> {
            Ok(())
        }
        fn load(&mut self, _: u64, _: u64, _: u64) -> Result<()> {
            Ok(())
        }
        fn read(&mut self, _: u64, _: &mut [u8]) -> Result<()> {
            Ok(())
        }
        fn copy(&mut self, _: u64, _: u64) -> Result<()> {
            Ok(())
        }
        fn zero(&mut self, _: u64, _: u64) -> Result<()> {
            Ok(())
        }
        fn give_file(&mut self, _: u32, _: RawFd) -> Result<()> {
            Ok(())
        }
        fn take_file(&mut self, _: u32) -> Result<()> {
            Ok(())
        }
        fn finish(&mut self) -> Result<()> {
            Ok(())
        }
    }

    /// A process that has every other page read only takes one request when all of it becomes so.
    #[test]
    fn nfr1_rights_that_change_near_each_other_are_one_request() {
        let Some(outside) = offered().filter(Outside::protects) else {
            return;
        };
        let page = |index: u64| 0x10_0000 + index * PAGE;
        let mut looked = Looked::new(Box::new(Makes), 0..u64::MAX, Box::new(|| None));
        looked.outside = Some(outside);
        looked.mark(page(0), 300 * PAGE, How::Open);
        for index in (1..40).step_by(2) {
            looked.mark(page(index), PAGE, How::Closed);
        }
        let closes = Due::Rights { write: false };
        for index in (0..40).step_by(2) {
            looked.protect(page(index), PAGE, Access::READ).unwrap();
        }
        assert_eq!(looked.due, [(page(0), 39 * PAGE, closes)]);

        // Nothing is there in between, and then one that may be written and stays so.
        looked.mark(page(40), PAGE, How::Missing);
        looked.protect(page(41), PAGE, Access::READ).unwrap();
        looked.protect(page(43), PAGE, Access::READ).unwrap();
        let first = (page(0), 42 * PAGE, closes);
        assert_eq!(looked.due, [first, (page(43), PAGE, closes)]);

        // Nor is it one where nobody looks after the pages in between, or far on.
        looked.pages.cut(page(44), 1);
        looked.protect(page(45), PAGE, Access::READ).unwrap();
        looked.mark(page(46), 200 * PAGE, How::Closed);
        looked.protect(page(246), PAGE, Access::READ).unwrap();
        assert_eq!(looked.due.len(), 4);
        // Another change comes after them.
        let opens = Due::Rights { write: true };
        looked.protect(page(248), PAGE, Access::READ).unwrap();
        looked.protect(page(200), PAGE, Access::READ_WRITE).unwrap();
        assert_eq!(looked.due.last(), Some(&(page(200), PAGE, opens)));
    }

    fn offered() -> Option<Outside> {
        crate::outside::offer().ok()
    }
}
