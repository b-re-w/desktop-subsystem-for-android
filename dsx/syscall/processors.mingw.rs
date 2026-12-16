//! The virtual processors of a partition, and the threads that take turns on them.
//!
//! A virtual processor takes about 450 KiB of the computer's memory, whatever its thread does
//! (measured on Windows 11 build 26300), and most threads of a process wait nearly all the
//! time. So a thread has a processor only while it uses it. It leaves its registers there when
//! it stops, and finds them when it comes back, which costs it nothing. A thread that has no
//! processor takes one that rested for a while, and keeps the registers it finds there for the
//! thread they are of; that one gets them back on whichever processor it takes next.

use super::{area, check, set_area, Error};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};
use windows_sys::Win32::System::Hypervisor::*;

/// The most virtual processors Windows gives a partition. A partition's processor count is
/// fixed before it is set up, and the 241st processor is refused with 0xC035000E whatever the
/// count says (measured on Windows 11 build 26300).
pub const MOST: u32 = 240;
const NO_PLACE_LEFT: i32 = 0xC035_000Eu32 as i32;

/// How long a processor rests before another thread may have it, while one more can be made.
///
/// To move the registers of two threads takes about 35 us, and to make a processor about 3 ms
/// (measured on Windows 11 build 26300). So threads that wake each other in quick turns keep a
/// processor each, and the others share.
const REST: Duration = Duration::from_millis(2);

/// What [`Processor::holder`] is when no thread's registers are there.
const NOBODY: u32 = u32::MAX;
/// What it has beside the thread's place while the thread uses the processor.
const USED: u32 = 1 << 31;

/// The registers that make up a thread, and those that a new processor needs to run one.
const REGISTERS: [WHV_REGISTER_NAME; 30] = [
    WHvX64RegisterCr0,
    WHvX64RegisterCr3,
    WHvX64RegisterCr4,
    WHvX64RegisterEfer,
    WHvX64RegisterXCr0,
    WHvX64RegisterStar,
    WHvX64RegisterLstar,
    WHvX64RegisterSfmask,
    WHvX64RegisterCs,
    WHvX64RegisterSs,
    WHvX64RegisterFs,
    WHvX64RegisterGs,
    WHvX64RegisterRax,
    WHvX64RegisterRcx,
    WHvX64RegisterRdx,
    WHvX64RegisterRbx,
    WHvX64RegisterRsp,
    WHvX64RegisterRbp,
    WHvX64RegisterRsi,
    WHvX64RegisterRdi,
    WHvX64RegisterR8,
    WHvX64RegisterR9,
    WHvX64RegisterR10,
    WHvX64RegisterR11,
    WHvX64RegisterR12,
    WHvX64RegisterR13,
    WHvX64RegisterR14,
    WHvX64RegisterR15,
    WHvX64RegisterRip,
    WHvX64RegisterRflags,
];

/// The hypervisor's library reads and writes them as 16-byte aligned data, which the type's own
/// alignment (8) does not promise.
#[repr(C, align(16))]
struct Values([WHV_REGISTER_VALUE; REGISTERS.len()]);

/// A thread's registers, as the hypervisor gives them.
struct Registers {
    values: Values,
    area: Vec<u8>,
}

impl Registers {
    fn of(partition: WHV_PARTITION_HANDLE, index: u32) -> Result<Self, Error> {
        let mut values = Values([WHV_REGISTER_VALUE::default(); REGISTERS.len()]);
        // SAFETY: both arrays have as many entries as the call is told.
        check("WHvGetVirtualProcessorRegisters", unsafe {
            WHvGetVirtualProcessorRegisters(
                partition,
                index,
                REGISTERS.as_ptr(),
                REGISTERS.len() as u32,
                values.0.as_mut_ptr(),
            )
        })?;
        let mut area = area(partition, index)?;
        area.shrink_to_fit();
        Ok(Self { values, area })
    }

    fn put(&self, partition: WHV_PARTITION_HANDLE, index: u32) -> Result<(), Error> {
        // Before the area: they say which parts of it there are.
        // SAFETY: both arrays have as many entries as the call is told.
        check("WHvSetVirtualProcessorRegisters", unsafe {
            WHvSetVirtualProcessorRegisters(
                partition,
                index,
                REGISTERS.as_ptr(),
                REGISTERS.len() as u32,
                self.values.0.as_ptr(),
            )
        })?;
        set_area(partition, index, &self.area)
    }
}

// SAFETY: plain values, which any thread may read and write.
unsafe impl Send for Registers {}

/// What a thread has beside the processors while another thread is on the one it used.
#[derive(Default)]
struct Kept {
    registers: Option<Box<Registers>>,
    /// The thread is over: nobody comes back for anything.
    ended: bool,
}

/// A thread's own: which it is, and where its registers are.
pub struct Seat {
    place: u32,
    /// The processor the thread used last. Its registers are there unless another thread took
    /// the processor since.
    at: AtomicU32,
    /// Whoever takes the processor holds this before it does and until the registers are here,
    /// so their owner waits for them.
    kept: Mutex<Kept>,
    /// Whether the thread was asked to stop and has not been told yet.
    ///
    /// The hypervisor keeps a cancel for a processor that is not running until it runs next,
    /// and has no call that takes one back. So a cancel alone cannot say whom it was for: the
    /// processor may have another thread by then. One that arrives without this mark is one
    /// nobody waits for.
    asked: AtomicBool,
}

impl Seat {
    pub fn place(&self) -> usize {
        self.place as usize
    }

    /// Whether the thread was asked to stop. It is told by this, once.
    pub fn take_stop(&self) -> bool {
        self.asked.load(Ordering::SeqCst) && self.asked.swap(false, Ordering::SeqCst)
    }

    fn kept(&self) -> MutexGuard<'_, Kept> {
        self.kept.lock().unwrap_or_else(|held| held.into_inner())
    }
}

/// One virtual processor.
pub struct Processor {
    /// The place of the thread whose registers are here, and whether it uses them now.
    holder: AtomicU32,
    /// When it began to rest, in nanoseconds from the moment the partition was made.
    since: AtomicU64,
    /// Whether a thread is inside the hypervisor's run here.
    pub inside: AtomicBool,
    /// The last telling to forget where the page tables led that it followed.
    pub forgot: AtomicU64,
    /// It remembers a way that the page tables do not have any more.
    pub outdated: AtomicBool,
}

impl Processor {
    /// Whether a thread may be using a way here that telling `told` was to have forgotten.
    pub fn behind(&self, told: u64) -> bool {
        self.inside.load(Ordering::SeqCst) && self.forgot.load(Ordering::SeqCst) < told
    }

    /// Takes the processor for `place` if it rests with the registers of `holder`.
    fn claim(&self, holder: u32, place: u32) -> bool {
        self.holder
            .compare_exchange(holder, place | USED, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok()
    }
}

/// The threads of the compartment, each at its place until it ends.
struct Seats {
    seats: Vec<Option<Arc<Seat>>>,
    free: Vec<u32>,
}

pub struct Processors {
    partition: WHV_PARTITION_HANDLE,
    start: Instant,
    seats: Mutex<Seats>,
    /// The processors that were made, from the lowest index up.
    made: [OnceLock<Box<Processor>>; MOST as usize],
    count: AtomicU32,
    /// Held by the one who looks for a processor that is not its own.
    looking: Mutex<()>,
    /// How many wait for any processor to rest, because every one that can be is used.
    waiting: AtomicU32,
    rested: Condvar,
}

/// A processor while a thread uses it.
pub struct Held<'a> {
    of: &'a Processors,
    processor: &'a Processor,
    index: u32,
    place: u32,
}

impl Held<'_> {
    pub fn index(&self) -> u32 {
        self.index
    }

    pub fn processor(&self) -> &Processor {
        self.processor
    }
}

impl Drop for Held<'_> {
    fn drop(&mut self) {
        let now = self.of.now();
        self.processor.since.store(now, Ordering::Relaxed);
        self.processor.holder.store(self.place, Ordering::SeqCst);
        self.of.rests();
    }
}

impl Processors {
    pub fn new(partition: WHV_PARTITION_HANDLE) -> Self {
        Self {
            partition,
            start: Instant::now(),
            seats: Mutex::new(Seats {
                seats: Vec::new(),
                free: Vec::new(),
            }),
            made: [const { OnceLock::new() }; MOST as usize],
            count: AtomicU32::new(0),
            looking: Mutex::new(()),
            waiting: AtomicU32::new(0),
            rested: Condvar::new(),
        }
    }

    pub fn made(&self) -> usize {
        self.count.load(Ordering::SeqCst) as usize
    }

    /// Every processor there is, from index 0 up.
    pub fn all(&self) -> impl Iterator<Item = &Processor> {
        self.made[..self.made()]
            .iter()
            .filter_map(|one| one.get().map(|one| &**one))
    }

    fn now(&self) -> u64 {
        self.start.elapsed().as_nanos() as u64
    }

    fn seats(&self) -> MutexGuard<'_, Seats> {
        self.seats.lock().unwrap_or_else(|held| held.into_inner())
    }

    fn looking(&self) -> MutexGuard<'_, ()> {
        self.looking.lock().unwrap_or_else(|held| held.into_inner())
    }

    /// A seat for a new thread. It has no registers until it sets them.
    pub fn seat(&self) -> Result<Arc<Seat>, Error> {
        let mut seats = self.seats();
        let place = match seats.free.pop() {
            Some(place) => place,
            None if seats.seats.len() == super::MAX_THREADS => {
                return Err(Error {
                    call: "making room for one more thread",
                    code: NO_PLACE_LEFT,
                })
            }
            None => {
                seats.seats.push(None);
                seats.seats.len() as u32 - 1
            }
        };
        let seat = Arc::new(Seat {
            place,
            at: AtomicU32::new(NOBODY),
            kept: Mutex::new(Kept::default()),
            asked: AtomicBool::new(false),
        });
        seats.seats[place as usize] = Some(seat.clone());
        Ok(seat)
    }

    /// The thread ended: its place and its processor are for others.
    pub fn leave(&self, seat: &Seat) {
        // Whoever was taking its processor is done with it after this.
        *seat.kept() = Kept {
            registers: None,
            ended: true,
        };
        if let Some(processor) = self.used_by(seat) {
            let _ = processor.holder.compare_exchange(
                seat.place,
                NOBODY,
                Ordering::SeqCst,
                Ordering::SeqCst,
            );
            self.rests();
        }
        let mut seats = self.seats();
        seats.seats[seat.place()] = None;
        seats.free.push(seat.place);
    }

    /// The processor the thread used last.
    fn used_by(&self, seat: &Seat) -> Option<&Processor> {
        let at = seat.at.load(Ordering::SeqCst);
        self.made.get(at as usize)?.get().map(|one| &**one)
    }

    /// Tells those who wait for a processor that one came to rest.
    fn rests(&self) {
        if self.waiting.load(Ordering::SeqCst) != 0 {
            drop(self.looking());
            self.rested.notify_all();
        }
    }

    pub fn cancel(&self, index: u32) -> Result<(), Error> {
        // SAFETY: the call takes plain values, and the processor exists.
        check("WHvCancelRunVirtualProcessor", unsafe {
            WHvCancelRunVirtualProcessor(self.partition, index, 0)
        })
    }

    /// Asks the thread in `place` to stop, if there is one.
    pub fn stop(&self, place: usize) -> Result<(), Error> {
        let Some(seat) = self.seats().seats.get(place).cloned().flatten() else {
            return Ok(());
        };
        // The mark first: a thread that the cancel takes out must find it. A thread says which
        // processor it is on before it looks for the mark, so one that missed it is there.
        seat.asked.store(true, Ordering::SeqCst);
        match seat.at.load(Ordering::SeqCst) {
            NOBODY => Ok(()),
            at => self.cancel(at),
        }
    }

    /// Puts the thread of `seat` on a processor, with its registers.
    pub fn take(&self, seat: &Seat) -> Result<Held<'_>, Error> {
        if let Some(processor) = self.used_by(seat) {
            if processor.claim(seat.place, seat.place) {
                let index = seat.at.load(Ordering::SeqCst);
                return Ok(self.held(index, processor, seat));
            }
        }
        let held = self.find(seat)?;
        // Whoever took the old processor put the registers here, or holds the lock until then.
        let registers = seat.kept().registers.take();
        if let Some(registers) = registers {
            registers.put(self.partition, held.index)?;
        }
        seat.at.store(held.index, Ordering::SeqCst);
        Ok(held)
    }

    fn held<'a>(&'a self, index: u32, processor: &'a Processor, seat: &Seat) -> Held<'a> {
        Held {
            of: self,
            processor,
            index,
            place: seat.place,
        }
    }

    /// A processor for a thread that has none.
    fn find(&self, seat: &Seat) -> Result<Held<'_>, Error> {
        let mut looking = self.looking();
        let mut waits = false;
        let found = loop {
            let full = self.made() == MOST as usize;
            let rest = if full { 0 } else { REST.as_nanos() as u64 };
            if let Some((index, processor, holder)) = self.resting(rest) {
                match self.take_from(index, processor, holder, seat) {
                    Ok(true) => break Ok(self.held(index, processor, seat)),
                    Ok(false) => continue,
                    Err(error) => break Err(error),
                }
            }
            if !full {
                break self.make(seat);
            }
            if !waits {
                // One that came to rest before this was seen is found by looking once more.
                self.waiting.fetch_add(1, Ordering::SeqCst);
                waits = true;
                continue;
            }
            looking = (self.rested.wait(looking)).unwrap_or_else(|held| held.into_inner());
        };
        if waits {
            self.waiting.fetch_sub(1, Ordering::SeqCst);
        }
        drop(looking);
        found
    }

    /// The processor whose registers nobody needs, or the one that rested longest of those that
    /// rested `rest` nanoseconds, and whose registers are there.
    fn resting(&self, rest: u64) -> Option<(u32, &Processor, u32)> {
        let now = self.now();
        (0..)
            .zip(self.all())
            .filter_map(|(index, one)| {
                let holder = one.holder.load(Ordering::SeqCst);
                let since = one.since.load(Ordering::Relaxed);
                match holder {
                    NOBODY => Some((0, index, one, holder)),
                    _ if holder & USED == 0 && since + rest <= now => {
                        Some((since.max(1), index, one, holder))
                    }
                    _ => None,
                }
            })
            .min_by_key(|&(since, ..)| since)
            .map(|(_, index, one, holder)| (index, one, holder))
    }

    /// Takes a resting processor for `seat` and puts its holder's registers where the holder
    /// finds them. `false` when it does not rest any more.
    fn take_from(
        &self,
        index: u32,
        processor: &Processor,
        holder: u32,
        seat: &Seat,
    ) -> Result<bool, Error> {
        if holder == NOBODY {
            return Ok(processor.claim(NOBODY, seat.place));
        }
        let Some(owner) = self.seats().seats[holder as usize].clone() else {
            return Ok(false);
        };
        let mut kept = owner.kept();
        // One that ended gave the processor up, and its place may be another thread's by now.
        if kept.ended || !processor.claim(holder, seat.place) {
            return Ok(false);
        }
        match Registers::of(self.partition, index) {
            Ok(registers) => {
                kept.registers = Some(Box::new(registers));
                Ok(true)
            }
            Err(error) => {
                processor.holder.store(holder, Ordering::SeqCst);
                Err(error)
            }
        }
    }

    /// One more processor, for `seat`. Only the one who looks makes one.
    fn make(&self, seat: &Seat) -> Result<Held<'_>, Error> {
        let index = self.made() as u32;
        // SAFETY: the call takes plain values.
        check("WHvCreateVirtualProcessor", unsafe {
            WHvCreateVirtualProcessor(self.partition, index, 0)
        })?;
        let processor = self.made[index as usize].get_or_init(|| {
            Box::new(Processor {
                holder: AtomicU32::new(seat.place | USED),
                since: AtomicU64::new(0),
                inside: AtomicBool::new(false),
                forgot: AtomicU64::new(0),
                outdated: AtomicBool::new(false),
            })
        });
        self.count.store(index + 1, Ordering::SeqCst);
        Ok(self.held(index, processor, seat))
    }
}
