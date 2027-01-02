//! What the processors of a compartment ask of each other, with no way out of it.
//!
//! A page that goes from a process's tables may still be remembered by every processor that runs a thread of
//! it. To take a thread out of its code for that costs the host 80 to 150 us (measured on Windows 11 build
//! 26300). A computer's own kernel sends the other processors an interrupt instead. The hypervisor's own local
//! APIC gives a compartment that: it takes about 2 us from one processor to another and back, and about 5 us from
//! the host.
//!
//! # No interrupt that can be turned off
//!
//! Who asks waits for the answer, and may have a lock that the asked one waits for. Linux therefore never
//! asks with interrupts off, and answers while it waits for a lock with them on. Here the kernel's code
//! always runs with the processor's own interrupts off: it has a word of its own for them. So it is the
//! interrupt that no processor turns off (NMI), which is answered at every instruction, whatever the code
//! holds or waits for. Its handler touches nothing but the processor's own [`Beside`], on a stack there.
//!
//! # Nobody waits for a thread that is out
//!
//! [`Beside::runs`] says whether a thread's code runs on the processor. Who asks changes the page tables first
//! and then looks at that word. The host sets the word first and then looks whether the tables changed. So one of
//! the two sees the other, and a thread that comes later has its processor forget before its code runs.
//!
//! A processor that was asked and was then taken out of its code has the interrupt when it next runs. One that is
//! taken out in the middle of the handler is brought to its end by the host
//! ([`crate::compartment`]'s part for the hypervisor): a processor takes no second one before that.
//!
//! # The way out
//!
//! With that APIC a `hlt` no longer leaves the compartment. The kernel's code leaves by reading a page that leads to
//! where the compartment has no memory. The processor then stands at that instruction and not behind it, and to
//! set its register would cost a call of the hypervisor's. So the host has the page's entry lead to memory
//! instead, and the same instruction goes through. Each processor has two such pages and uses them in turn, since
//! it may remember one that was there: the code has it forget that one page right before it reads.

use crate::door::{Slot, FRAME_END, HERE, SLOT, SLOTS_BASE};
use crate::inside::x86_64::{door_entry, ABSENT, DOORS, PROCESSORS, PROCESSORS_LEN};
use crate::inside::SLOTS;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::OnceLock;

/// The variable of the kernel's process, which every program's has from it, that leaves all of this out, with
/// `off`: for measuring with and without it.
pub const ASKS: &str = "DSX_ASKS";

/// Whether the compartments of this process have it.
pub(crate) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        std::env::var_os(ASKS).is_none_or(|said| said != "off")
            && crate::compartment::host_has_interrupts()
    })
}

/// Where ring 0 has the processors' words, and the pages by which it leaves.
pub(crate) const PROCESSORS_BASE: u64 = SLOTS_BASE + (crate::inside::TOP - SLOTS);
pub(crate) const DOORS_BASE: u64 = SLOTS_BASE + (2 << 20);
const PAGE: u64 = 0x1000;

/// One processor's own, in memory that ring 0 alone reaches, under both sets of tables.
///
/// Its state segment begins at byte 4, so that the two stacks are where a processor reads them in one piece. The
/// segment's other words are for stacks that no handler here names, and hold what is ours.
#[repr(C, align(128))]
#[derive(Debug, Default)]
pub(crate) struct Beside {
    /// Not 0 while a thread's code runs here, or is about to.
    pub runs: AtomicU32,
    /// The first processor's: how many there are.
    pub many: AtomicU32,
    /// How often the processor was asked to forget, and up to which of those it did.
    pub tell: AtomicU32,
    pub heard: AtomicU32,
    /// The first one's: odd while the host keeps entries out of the tables for a while, and another number
    /// each time. The kernel's code takes none then.
    pub hides: AtomicU64,
    /// The first one's: how many of the takings that the process's queue counts
    /// every processor has forgotten already.
    pub seen: AtomicU64,
    /// The last of those takings that this processor forgot because it was asked.
    pub met: AtomicU64,
    /// The stack for a page fault, which is the slot of the thread that is here, and the one for being asked.
    pub faults: AtomicU64,
    pub asked: AtomicU64,
    /// The host's: the code left by its page, which leads somewhere now, and did nothing since.
    pub answered: AtomicU32,
    /// The host's: the processor is to forget everything before it runs.
    pub stale: AtomicU32,
    /// What the handler keeps, and above it what the processor writes for it.
    stack: [u64; 8],
}

const LEN: u64 = size_of::<Beside>() as u64;
const _: () = assert!(LEN == 128 && crate::processors::ROOM as u64 * LEN <= PROCESSORS_LEN);
const _: () = assert!(crate::processors::ROOM * 2 <= DOORS);

/// The state segment of processor `index`, for ring 0, and its last byte's place.
pub(crate) fn state_segment(index: u32) -> u64 {
    PROCESSORS_BASE + u64::from(index) * LEN + 4
}
pub(crate) const STATE_SEGMENT_LIMIT: u32 = 0x24 + 2 * 8 - 1;
const _: () = assert!(
    std::mem::offset_of!(Beside, faults) == 4 + 0x24
        && std::mem::offset_of!(Beside, asked) == 4 + 0x2C
);

/// From where the processor's words for the handler begin: its address, flags, stack and segments.
const FRAME: u64 = LEN - 5 * 8;
/// Where the handler finds the rest, from there.
pub(crate) const KEEPS_RAX: i32 = -8;
pub(crate) const KEEPS_RCX: i32 = -16;
pub(crate) const TELL: i32 = std::mem::offset_of!(Beside, tell) as i32 - FRAME as i32;
pub(crate) const HEARD: i32 = std::mem::offset_of!(Beside, heard) as i32 - FRAME as i32;
const STACK_AT: usize = std::mem::offset_of!(Beside, stack);
const _: () = assert!(STACK_AT as u64 == 64 && FRAME as i32 + KEEPS_RCX >= STACK_AT as i32);

// The kernel's code goes by the same numbers.
const fn said(name: &str) -> u64 {
    crate::door::said(crate::door::KERNELS_DOOR, name)
}
const _: () = {
    assert!(PROCESSORS_BASE == said("HOSTED_PROCESSORS"));
    assert!(DOORS_BASE == said("HOSTED_DOORS"));
    assert!(LEN == 1 << said("HOSTED_PROCESSOR_SHIFT"));
    assert!(std::mem::offset_of!(Beside, many) as u64 == said("HOSTED_PROCESSOR_MANY"));
    assert!(std::mem::offset_of!(Beside, tell) as u64 == said("HOSTED_PROCESSOR_TELL"));
    assert!(std::mem::offset_of!(Beside, heard) as u64 == said("HOSTED_PROCESSOR_HEARD"));
    assert!(std::mem::offset_of!(Beside, hides) as u64 == said("HOSTED_PROCESSOR_HIDES"));
    assert!(std::mem::offset_of!(Beside, seen) as u64 == said("HOSTED_PROCESSOR_SEEN"));
    assert!(std::mem::offset_of!(Beside, met) as u64 == said("HOSTED_PROCESSOR_MET"));
    assert!(std::mem::offset_of!(Slot, ist) as u64 == said("HOSTED_SLOT_DOOR"));
    assert!(std::mem::offset_of!(Slot, asks) as u64 == said("HOSTED_SLOT_ASKS"));
};

/// How often one that asked looks for the answers before it has the host take the others out of their code: about as
/// long as that takes. One that the host keeps from running answers neither way sooner.
pub(crate) const LOOKS: u32 = 4096;
const _: () = assert!(LOOKS as u64 == said("HOSTED_ASKS_LOOKS"));

/// The address of the thread's slot in the compartment's memory, a page of them, for its address in ring 0.
fn page_of(slot: u64) -> u64 {
    SLOTS + (slot - SLOTS_BASE) / PAGE * PAGE
}

/// The processors' words and the entries of their pages, as this process has them.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Asking {
    /// [`PROCESSORS_LEN`] bytes.
    processors: *const Beside,
    /// [`DOORS`] of them.
    doors: *const AtomicU64,
}

// SAFETY: everything behind the two is atomic.
unsafe impl Send for Asking {}
// SAFETY: as above.
unsafe impl Sync for Asking {}

impl Asking {
    /// # Safety
    /// Both are there for as long as the value is used, with as much behind them as they say, and are reached as
    /// atomics alone.
    pub(crate) unsafe fn new(processors: *mut u8, doors: *mut u8) -> Self {
        Asking {
            processors: processors.cast_const().cast(),
            doors: doors.cast_const().cast(),
        }
    }

    pub(crate) fn beside(&self, index: u32) -> &Beside {
        assert!((index as usize) < crate::processors::ROOM);
        // SAFETY: what `new` was promised, and zeros are a value of it.
        unsafe { &*self.processors.add(index as usize) }
    }

    fn entry(&self, page: usize) -> &AtomicU64 {
        assert!(page < DOORS);
        // SAFETY: what `new` was promised.
        unsafe { &*self.doors.add(page) }
    }

    /// Processor `index` was made.
    pub(crate) fn made(&self, index: u32) {
        let one = self.beside(index);
        let top = PROCESSORS_BASE + (u64::from(index) + 1) * LEN;
        one.asked.store(top, Ordering::Relaxed);
        for word in [&one.runs, &one.tell, &one.heard, &one.answered, &one.stale] {
            word.store(0, Ordering::Relaxed);
        }
        one.met.store(0, Ordering::Relaxed);
        for page in [0, 1].map(|side| index as usize * 2 + side) {
            self.entry(page).store(door_entry(page), Ordering::Relaxed);
        }
        self.beside(0).many.fetch_max(index + 1, Ordering::SeqCst);
    }

    /// What the kernel's code counts as taken begins anew, with another program: no processor knows of any of that.
    pub(crate) fn counts_anew(&self) {
        for index in 0..self.beside(0).many.load(Ordering::SeqCst) {
            self.beside(index).met.store(u64::MAX, Ordering::SeqCst);
        }
    }

    /// No processor of the partition before is there any more.
    pub(crate) fn begins(&self) {
        self.beside(0).many.store(0, Ordering::SeqCst);
    }

    /// The thread whose slot ring 0 has at `slot` is about to run on processor `index`. Returns up to which telling
    /// the processor has forgotten once it forgets after this, and the address of the page that the thread leaves by.
    pub(crate) fn comes(&self, index: u32, slot: u64) -> (u32, u64) {
        let one = self.beside(index);
        one.faults.store(slot + FRAME_END, Ordering::Relaxed);
        one.runs.swap(1, Ordering::SeqCst);
        (
            one.tell.load(Ordering::SeqCst),
            self.door(index) + slot % PAGE + HERE_IN_SLOT,
        )
    }

    /// The code is out of processor `index`.
    pub(crate) fn leaves(&self, index: u32) {
        self.beside(index).runs.store(0, Ordering::SeqCst);
    }

    /// Of the two pages of processor `index` the one that leads nowhere.
    fn door(&self, index: u32) -> u64 {
        let first = index as usize * 2;
        let open = self.entry(first).load(Ordering::SeqCst) != door_entry(first);
        DOORS_BASE + (first as u64 + u64::from(open)) * PAGE
    }

    /// Whether the address is one of those pages', and which one's.
    fn page_at(at: u64) -> Option<usize> {
        let page = at.checked_sub(DOORS_BASE)? / PAGE;
        (page < DOORS as u64).then_some(page as usize)
    }

    /// Code of processor `index` left because it read where the compartment has nothing, at `at`. True if that was
    /// one of the pages to leave by: it leads to the thread's own slot now, and the other one of the two nowhere.
    pub(crate) fn opens(&self, index: u32, at: u64) -> bool {
        let Some(page) = at.checked_sub(ABSENT).map(|at| (at / PAGE) as usize) else {
            return false;
        };
        if page / 2 != index as usize {
            return false;
        }
        let one = self.beside(index);
        let slot = one.faults.load(Ordering::Relaxed) - FRAME_END;
        self.entry(page ^ 1)
            .store(door_entry(page ^ 1), Ordering::SeqCst);
        // The same, but for where it leads.
        let open = door_entry(page) - (ABSENT + page as u64 * PAGE) + page_of(slot);
        self.entry(page).store(open, Ordering::SeqCst);
        one.answered.store(1, Ordering::Relaxed);
        true
    }

    /// For a register of a thread that goes from its processor: what the page at `value` holds, if the thread
    /// left by it and was answered, which is the address in its slot that [`Slot::here`] has.
    pub(crate) fn holds(&self, value: u64) -> Option<u64> {
        let page = Self::page_at(value)?;
        let entry = self.entry(page).load(Ordering::SeqCst);
        if entry == door_entry(page) {
            return None;
        }
        let leads = (entry & 0x000F_FFFF_FFFF_F000) - SLOTS;
        Some(SLOTS_BASE + leads + value % PAGE - HERE_IN_SLOT + HERE)
    }

    /// For a register of a thread that comes to processor `index` with the address of the page of another one, which
    /// it was about to read: that of this one's.
    pub(crate) fn instead(&self, index: u32, value: u64) -> Option<u64> {
        Self::page_at(value)?;
        self.beside(index).stale.store(1, Ordering::Relaxed);
        Some(self.door(index) + value % PAGE)
    }

    /// Counts one more telling of processor `index`, which whoever calls this then interrupts. `None` where no
    /// code runs there.
    pub(crate) fn tells(&self, index: u32) -> Option<u32> {
        let one = self.beside(index);
        (one.runs.load(Ordering::SeqCst) != 0)
            .then(|| one.tell.fetch_add(1, Ordering::SeqCst).wrapping_add(1))
    }

    pub(crate) fn heard(&self, index: u32, told: u32) -> bool {
        let heard = self.beside(index).heard.load(Ordering::SeqCst);
        heard.wrapping_sub(told) as i32 >= 0
    }

    /// The host begins to keep entries out of the tables, or is done with that.
    pub(crate) fn hides(&self) {
        self.beside(0).hides.fetch_add(1, Ordering::SeqCst);
    }

    pub(crate) fn seen(&self) -> u64 {
        self.beside(0).seen.load(Ordering::SeqCst)
    }

    /// What the processor wrote for the handler: where the code goes on, its segment, flags and stack, and the
    /// stack's segment. Then rax and rcx as the handler kept them.
    pub(crate) fn kept(&self, index: u32) -> [u64; 7] {
        let one = self.beside(index);
        let word = |from: i64| {
            let at = (FRAME as i64 + from) as usize;
            // SAFETY: the words are in the value, and the processor does not run.
            unsafe {
                std::ptr::from_ref(one)
                    .cast::<u8>()
                    .add(at)
                    .cast::<u64>()
                    .read_volatile()
            }
        };
        [
            word(0),
            word(8),
            word(16),
            word(24),
            word(32),
            word(KEEPS_RAX.into()),
            word(KEEPS_RCX.into()),
        ]
    }

    #[cfg(test)]
    pub(crate) fn keep(&self, index: u32, words: [u64; 7]) {
        let at = std::ptr::from_ref(self.beside(index)).cast_mut();
        let places = [0, 8, 16, 24, 32, KEEPS_RAX.into(), KEEPS_RCX.into()];
        for (word, place) in words.into_iter().zip(places) {
            // SAFETY: as above.
            unsafe {
                at.cast::<u8>()
                    .add((FRAME as i64 + place) as usize)
                    .cast::<u64>()
                    .write_volatile(word)
            };
        }
    }
}

/// Where [`Slot::here`] is in a slot: what the page that a thread leaves by has there once it is answered.
const HERE_IN_SLOT: u64 = std::mem::offset_of!(Slot, here) as u64;
const _: () = assert!(PAGE % SLOT == 0);
const _: () = assert!(PROCESSORS + PROCESSORS_LEN <= SLOTS);

#[cfg(test)]
mod tests {
    use super::*;

    /// The words and the entries in memory of this test's own.
    fn with_asking(test: impl FnOnce(Asking)) {
        let words = crate::Pages::new(PROCESSORS_LEN as usize);
        let doors = crate::Pages::new(DOORS * 8);
        // SAFETY: both outlive the test, and are as long as they have to be.
        let asking = unsafe { Asking::new(words.start, doors.start) };
        asking.begins();
        test(asking);
    }

    #[test]
    fn nfr4_a_processor_leaves_by_its_two_pages_in_turn_and_each_leads_to_the_threads_slot_then() {
        with_asking(|asking| {
            for index in [0, 7] {
                asking.made(index);
                let slot = SLOTS_BASE + 40 * SLOT;
                let mut before = None;
                for turn in 0..4 {
                    let (_, door) = asking.comes(index, slot);
                    let page = Asking::page_at(door).unwrap();
                    assert_eq!(page, index as usize * 2 + turn % 2);
                    assert_ne!(Some(door), before);
                    assert_eq!(asking.holds(door), None, "nobody was answered");
                    // Nothing that another processor reads is this one's.
                    assert!(!asking.opens(index + 1, ABSENT + page as u64 * PAGE));
                    assert!(!asking.opens(index, ABSENT - PAGE));
                    assert!(asking.opens(index, ABSENT + page as u64 * PAGE));
                    assert_eq!(asking.holds(door), Some(slot + HERE));
                    if let Some(before) = before {
                        assert_eq!(asking.holds(before), None, "the other one is shut");
                    }
                    before = Some(door);
                }
            }
        });
    }

    #[test]
    fn nfr4_nobody_waits_for_a_processor_whose_thread_is_out() {
        with_asking(|asking| {
            asking.made(0);
            asking.made(1);
            assert_eq!(asking.beside(0).many.load(Ordering::SeqCst), 2);
            assert_eq!(asking.tells(1), None);
            asking.comes(1, SLOTS_BASE);
            let told = asking.tells(1).unwrap();
            assert!(!asking.heard(1, told));
            asking.beside(1).heard.store(told, Ordering::SeqCst);
            assert!(asking.heard(1, told) && !asking.heard(1, told.wrapping_add(1)));
            asking.leaves(1);
            assert_eq!(asking.tells(1), None);
        });
    }
}
