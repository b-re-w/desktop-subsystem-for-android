//! Whether a processor that is made after memory was taken from a partition still reaches that memory.
//!
//! On GitHub's Windows Server 2025 computers a page taken away with `WHvUnmapGpaRange` was still there for a
//! processor made after it, unless one that was there before ran in between. A guest process has more than
//! that taken from under its partition: pages of its own are given back to the host and made again, and a
//! view of the kernel's memory goes and another comes, at addresses that stay attached. Here one processor
//! touches a page, the page goes in one of these ways, and a second processor reads and writes there. What it
//! finds is the page's old memory, the new one, or nothing.
//!
//! The other half asks the same of a partition that is gone: each guest process has a partition of its own
//! with its page tables at one and the same address, so partitions are made and go one after the other here,
//! each with a page of its own there, and each has to find its own.
//!
//!   stale [<rounds>]
//!
//! What it finds does not make it fail.

#[cfg(all(windows, target_arch = "x86_64"))]
fn main() {
    probe::main();
}

#[cfg(not(all(windows, target_arch = "x86_64")))]
fn main() {
    println!("only Windows on x86-64 has a partition with processors for this code");
}

#[cfg(all(windows, target_arch = "x86_64"))]
mod probe {
    use std::collections::{BTreeMap, VecDeque};
    use std::ptr::null;

    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Hypervisor::*;
    use windows_sys::Win32::System::Memory::*;
    use windows_sys::Win32::System::Threading::{GetCurrentThread, SetThreadAffinityMask};

    const PAGE: usize = 4096;
    /// What is attached at once: a piece of 64 KiB, whose first page is the one that goes.
    const LEN: usize = 64 << 10;
    const DATA_AT: u64 = 1 << 20;
    const CODE_AT: u64 = 0x1000;
    /// What the page has at first, what is there after it went, and what the second processor writes.
    const OLD: u8 = 0x11;
    const NEW: u8 = 0x22;
    const WROTE: u8 = 0x33;

    fn check(what: &str, result: i32) {
        assert!(result >= 0, "{what}: {result:#x}");
    }

    /// How the page goes.
    #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
    enum Goes {
        /// `WHvUnmapGpaRange`, and nothing after it.
        Detached,
        /// The same, and other memory attached there.
        Attached,
        /// The process gives its own page back (`MEM_DECOMMIT`), under what is attached.
        GivenBack,
        /// The same, and has a new one there.
        MadeAgain,
        /// A view of a section goes and one of another comes, under what is attached.
        Viewed,
    }

    /// What is done between that and the second processor's first run.
    #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
    enum Between {
        Nothing,
        /// The second processor was made before the first one ran.
        MadeBefore,
        /// The first one runs an instruction before the second is made.
        Runs,
        /// It is told to stop and run, so that no instruction of its code need run.
        Stopped,
        /// It runs after the second is made.
        RunsAfter,
        /// The page is taken up for writing (`WHvAdviseGpaRange`) after the second is made.
        TakenUp,
        /// Nothing, and the second one is made and runs on another of the computer's processors.
        Elsewhere,
        /// The first one ran on both of the computer's processors before the page went. It runs on one of
        /// them after the second is made, which then runs on the other.
        RunsElsewhere,
        /// The first one ran on both, and another page is attached and detached at another address after the
        /// second is made, which then runs on the other.
        Detaches,
        /// The same, before the second is made.
        DetachesBefore,
        /// The second one itself runs an instruction on another page first.
        Itself,
    }

    impl Between {
        /// Whether the first one runs on both of the computer's processors before the page goes.
        fn on_both(self) -> bool {
            matches!(
                self,
                Between::RunsElsewhere | Between::Detaches | Between::DetachesBefore
            )
        }

        /// Whether the second one is on the computer's other processor.
        fn apart(self) -> bool {
            self.on_both() || self == Between::Elsewhere
        }
    }

    /// Has this thread run on processor `index` of the computer alone.
    fn runs_on(index: u32) {
        // SAFETY: takes no pointers, and the handle is this thread's own.
        assert_ne!(
            unsafe { SetThreadAffinityMask(GetCurrentThread(), 1 << index) },
            0
        );
    }

    const GOES: [Goes; 5] = [
        Goes::Detached,
        Goes::Attached,
        Goes::GivenBack,
        Goes::MadeAgain,
        Goes::Viewed,
    ];
    const BETWEEN: [Between; 11] = [
        Between::Nothing,
        Between::MadeBefore,
        Between::Runs,
        Between::Stopped,
        Between::RunsAfter,
        Between::TakenUp,
        Between::Elsewhere,
        Between::RunsElsewhere,
        Between::Detaches,
        Between::DetachesBefore,
        Between::Itself,
    ];

    struct Partition {
        handle: WHV_PARTITION_HANDLE,
        code: *mut u8,
    }

    const ALL: WHV_MAP_GPA_RANGE_FLAGS =
        WHvMapGpaRangeFlagRead | WHvMapGpaRangeFlagWrite | WHvMapGpaRangeFlagExecute;

    impl Partition {
        fn new() -> Self {
            // SAFETY: each call has what it is documented to take. The code's page stays until this goes.
            unsafe {
                let mut handle = 0;
                check("create", WHvCreatePartition(&mut handle));
                let count = 2u32;
                check(
                    "count",
                    WHvSetPartitionProperty(
                        handle,
                        WHvPartitionPropertyCodeProcessorCount,
                        (&raw const count).cast(),
                        4,
                    ),
                );
                check("setup", WHvSetupPartition(handle));
                let code = own(PAGE);
                // mov al, [bx]; hlt    at 16: mov [bx], al; hlt    at 32: hlt
                std::ptr::copy_nonoverlapping([0x8a, 0x07, 0xf4].as_ptr(), code, 3);
                std::ptr::copy_nonoverlapping([0x88, 0x07, 0xf4].as_ptr(), code.add(16), 3);
                code.add(32).write(0xf4);
                check(
                    "code",
                    WHvMapGpaRange(handle, code.cast(), CODE_AT, PAGE as u64, ALL),
                );
                Self { handle, code }
            }
        }

        fn attach(&self, memory: *mut u8) {
            // SAFETY: the caller keeps the memory for as long as the partition is there.
            check("attach", unsafe {
                WHvMapGpaRange(self.handle, memory.cast(), DATA_AT, LEN as u64, ALL)
            });
        }

        /// Attaches a page elsewhere, that no processor touches, and takes it away again.
        fn detaches(&self) {
            const AT: u64 = 1 << 24;
            // SAFETY: the code's page is there for as long as this.
            check("attach elsewhere", unsafe {
                WHvMapGpaRange(self.handle, self.code.cast(), AT, PAGE as u64, ALL)
            });
            // SAFETY: takes no pointers.
            check("detach elsewhere", unsafe {
                WHvUnmapGpaRange(self.handle, AT, PAGE as u64)
            });
        }

        fn make(&self, index: u32) {
            // SAFETY: takes no pointers.
            check("processor", unsafe {
                WHvCreateVirtualProcessor(self.handle, index, 0)
            });
        }

        /// Runs the code from `ip` with `al`, and says why it left and what `al` is then.
        fn run(&self, index: u32, ip: u64, al: u8) -> (WHV_RUN_VP_EXIT_REASON, u8) {
            #[repr(align(16))]
            struct Values([WHV_REGISTER_VALUE; 6]);
            let segment = |base: u64, attributes: u16| {
                let mut value = WHV_REGISTER_VALUE::default();
                value.Segment.Base = base;
                value.Segment.Limit = 0xffff;
                value.Segment.Anonymous.Attributes = attributes;
                value
            };
            let word = |word: u64| WHV_REGISTER_VALUE { Reg64: word };
            let names = [
                WHvX64RegisterCs,
                WHvX64RegisterDs,
                WHvX64RegisterRip,
                WHvX64RegisterRax,
                WHvX64RegisterRbx,
                WHvX64RegisterRflags,
            ];
            let mut values = Values([
                segment(CODE_AT, 0x9b),
                segment(DATA_AT, 0x93),
                word(ip),
                word(al.into()),
                word(0),
                word(2),
            ]);
            // SAFETY: as in `new`.
            unsafe {
                check(
                    "set",
                    WHvSetVirtualProcessorRegisters(
                        self.handle,
                        index,
                        names.as_ptr(),
                        6,
                        values.0.as_ptr(),
                    ),
                );
                let mut exit = WHV_RUN_VP_EXIT_CONTEXT::default();
                let len = size_of_val(&exit) as u32;
                check(
                    "run",
                    WHvRunVirtualProcessor(self.handle, index, (&raw mut exit).cast(), len),
                );
                check(
                    "get",
                    WHvGetVirtualProcessorRegisters(
                        self.handle,
                        index,
                        [WHvX64RegisterRax].as_ptr(),
                        1,
                        values.0.as_mut_ptr(),
                    ),
                );
                (exit.ExitReason, values.0[0].Reg64 as u8)
            }
        }

        /// What processor `index` finds in the page.
        fn reads(&self, index: u32) -> Found {
            match self.run(index, 0, 0) {
                (reason, _) if reason == WHvRunVpExitReasonMemoryAccess => Found::Nothing,
                (reason, al) if reason == WHvRunVpExitReasonX64Halt => match al {
                    OLD => Found::Old,
                    NEW => Found::New,
                    0 => Found::Zeros,
                    _ => Found::Another,
                },
                _ => Found::Left,
            }
        }
    }

    impl Drop for Partition {
        fn drop(&mut self) {
            // SAFETY: nothing runs in it any more.
            unsafe {
                WHvDeletePartition(self.handle);
                VirtualFree(self.code.cast(), 0, MEM_RELEASE);
            }
        }
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
    enum Found {
        Nothing,
        Old,
        New,
        Zeros,
        Another,
        Left,
    }

    fn own(len: usize) -> *mut u8 {
        // SAFETY: new memory of this process's.
        let at = unsafe { VirtualAlloc(null(), len, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE) };
        assert!(!at.is_null(), "{}", std::io::Error::last_os_error());
        at.cast()
    }

    fn section() -> HANDLE {
        // SAFETY: a section of the page file.
        let made = unsafe {
            CreateFileMappingW(
                INVALID_HANDLE_VALUE,
                null(),
                PAGE_READWRITE,
                0,
                LEN as u32,
                null(),
            )
        };
        assert!(!made.is_null());
        made
    }

    fn view(section: HANDLE, at: *mut u8) -> *mut u8 {
        // SAFETY: a view where nothing is, or where the system chooses.
        let view = unsafe {
            MapViewOfFileEx(
                section,
                FILE_MAP_READ | FILE_MAP_WRITE,
                0,
                0,
                LEN,
                at.cast(),
            )
        };
        assert!(!view.Value.is_null(), "{}", std::io::Error::last_os_error());
        view.Value.cast()
    }

    /// What the second processor found, and whether what it wrote is what the process has there. `None` for a
    /// write that left.
    fn case(goes: Goes, between: Between) -> (Found, Option<bool>) {
        let sections = (goes == Goes::Viewed).then(|| [section(), section()]);
        let memory = match sections {
            Some([first, _]) => view(first, std::ptr::null_mut()),
            None => own(LEN),
        };
        let other = own(LEN);
        let mut now = memory;
        runs_on(0);
        // Before the partition, so that nothing it still had is freed under it.
        let found = {
            let partition = Partition::new();
            // SAFETY: inside the memory made above, which no code uses but the partition's.
            unsafe {
                memory.write_volatile(OLD);
                other.write_volatile(NEW);
            }
            partition.attach(memory);
            partition.make(0);
            if between == Between::MadeBefore {
                partition.make(1);
            }
            assert_eq!(partition.reads(0), Found::Old);
            assert_eq!(partition.run(0, 16, OLD).0, WHvRunVpExitReasonX64Halt);
            if between.on_both() {
                runs_on(1);
                assert_eq!(partition.reads(0), Found::Old);
                runs_on(0);
            }

            // SAFETY: as above. The first processor does not run meanwhile.
            unsafe {
                match goes {
                    Goes::Detached | Goes::Attached => {
                        check(
                            "detach",
                            WHvUnmapGpaRange(partition.handle, DATA_AT, LEN as u64),
                        );
                        if goes == Goes::Attached {
                            now = other;
                            partition.attach(other);
                        }
                    }
                    Goes::GivenBack | Goes::MadeAgain => {
                        assert_ne!(VirtualFree(memory.cast(), PAGE, MEM_DECOMMIT), 0);
                        if goes == Goes::MadeAgain {
                            let again =
                                VirtualAlloc(memory.cast(), PAGE, MEM_COMMIT, PAGE_READWRITE);
                            assert!(!again.is_null());
                            memory.write_volatile(NEW);
                        }
                    }
                    Goes::Viewed => {
                        let was = MEMORY_MAPPED_VIEW_ADDRESS {
                            Value: memory.cast(),
                        };
                        assert_ne!(UnmapViewOfFile(was), 0);
                        view(sections.expect("they were made")[1], memory);
                        memory.write_volatile(NEW);
                    }
                }
            }

            match between {
                Between::Runs => _ = partition.run(0, 32, 0),
                Between::Stopped => {
                    // SAFETY: takes no pointers.
                    check("cancel", unsafe {
                        WHvCancelRunVirtualProcessor(partition.handle, 0, 0)
                    });
                    partition.run(0, 32, 0);
                }
                Between::DetachesBefore => partition.detaches(),
                _ => {}
            }
            if between != Between::MadeBefore {
                partition.make(1);
            }
            match between {
                Between::RunsAfter | Between::RunsElsewhere => _ = partition.run(0, 32, 0),
                Between::Detaches => partition.detaches(),
                Between::Itself => _ = partition.run(1, 32, 0),
                Between::TakenUp => {
                    let range = WHV_MEMORY_RANGE_ENTRY {
                        GuestAddress: DATA_AT,
                        SizeInBytes: PAGE as u64,
                    };
                    let how = WHV_ADVISE_GPA_RANGE_POPULATE {
                        Flags: WHV_ADVISE_GPA_RANGE_POPULATE_FLAGS::default(),
                        AccessType: WHvMemoryAccessWrite,
                    };
                    // SAFETY: both live across the call. It may refuse, where nothing is there.
                    unsafe {
                        WHvAdviseGpaRange(
                            partition.handle,
                            &range,
                            1,
                            WHvAdviseGpaRangeCodePopulate,
                            (&raw const how).cast(),
                            size_of_val(&how) as u32,
                        )
                    };
                }
                _ => {}
            }
            if between.apart() {
                runs_on(1);
            }
            let found = partition.reads(1);
            // Only where there is a page now does the process have something to compare.
            let is_there = matches!(goes, Goes::Attached | Goes::MadeAgain | Goes::Viewed);
            let (left, _) = partition.run(1, 16, WROTE);
            let kept = (is_there && left == WHvRunVpExitReasonX64Halt)
                // SAFETY: the page is there, and nothing runs.
                .then(|| unsafe { now.read_volatile() } == WROTE);
            (found, kept)
        };
        // SAFETY: the partition is gone, and nothing else uses any of these.
        unsafe {
            match sections {
                Some(sections) => {
                    UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS {
                        Value: memory.cast(),
                    });
                    for one in sections {
                        CloseHandle(one);
                    }
                }
                None => _ = VirtualFree(memory.cast(), 0, MEM_RELEASE),
            }
            VirtualFree(other.cast(), 0, MEM_RELEASE);
        }
        found
    }

    /// Makes `count` partitions, of which `ALIVE` are there at a time, and says how many found another page
    /// than their own, had what they wrote go elsewhere, and had their page written to by a later one.
    fn one_after_the_other(count: usize) -> [usize; 3] {
        const ALIVE: usize = 8;
        let mut alive: VecDeque<(Partition, *mut u8, u8)> = VecDeque::new();
        // The pages of those that are gone stay for as long again, to see who writes there.
        let mut gone: VecDeque<(*mut u8, u8)> = VecDeque::new();
        let mut wrong = [0; 3];
        // SAFETY: the page is this function's, its partition is gone, and it is not used after this.
        let checked = |wrong: &mut [usize; 3], (memory, has): (*mut u8, u8)| unsafe {
            wrong[2] += usize::from(memory.read_volatile() != has);
            VirtualFree(memory.cast(), 0, MEM_RELEASE);
        };
        for number in 0..count {
            // Neighbours in time differ, and a page of zeros is nobody's.
            let has = (number % 100 + 1) as u8;
            let writes = has + 100;
            let memory = own(LEN);
            // SAFETY: the page is new, and no processor has it yet.
            unsafe { memory.write_volatile(has) };
            let partition = Partition::new();
            partition.attach(memory);
            partition.make(0);
            let (reason, al) = partition.run(0, 0, 0);
            wrong[0] += usize::from(reason != WHvRunVpExitReasonX64Halt || al != has);
            let (reason, _) = partition.run(0, 16, writes);
            // SAFETY: the page is there, and the processor left.
            let there = unsafe { memory.read_volatile() };
            wrong[1] += usize::from(reason != WHvRunVpExitReasonX64Halt || there != writes);
            alive.push_back((partition, memory, there));
            if alive.len() > ALIVE {
                let (partition, memory, has) = alive.pop_front().expect("there are some");
                drop(partition);
                gone.push_back((memory, has));
            }
            if gone.len() > ALIVE {
                checked(&mut wrong, gone.pop_front().expect("there are some"));
            }
        }
        for (partition, memory, has) in alive {
            drop(partition);
            gone.push_back((memory, has));
        }
        gone.into_iter().for_each(|one| checked(&mut wrong, one));
        wrong
    }

    pub fn main() {
        let rounds = std::env::args()
            .nth(1)
            .map_or(10, |rounds| rounds.parse().expect("how many rounds"));
        println!(
            "processor: {}",
            std::env::var("PROCESSOR_IDENTIFIER").unwrap_or_default()
        );
        let mut wrong = 0;
        for goes in GOES {
            for between in BETWEEN {
                let mut all: BTreeMap<(Found, Option<bool>), usize> = BTreeMap::new();
                for _ in 0..rounds {
                    *all.entry(case(goes, between)).or_default() += 1;
                }
                let right = |&(found, kept): &(Found, Option<bool>)| match goes {
                    Goes::Detached | Goes::GivenBack => found == Found::Nothing,
                    _ => found == Found::New && kept == Some(true),
                };
                let bad: usize = (all.iter().filter(|(one, _)| !right(one)))
                    .map(|(_, times)| times)
                    .sum();
                wrong += bad;
                let said = if bad == 0 { "right" } else { "WRONG" };
                println!(
                    "{said} {goes:?}, {between:?}: {all:?} (found, is what it wrote there: times)"
                );
            }
        }
        let count = rounds * 100;
        let [found, wrote, written] = one_after_the_other(count);
        println!(
            "partitions one after the other, {count}: {found} found another page than their own, \
             {wrote} wrote elsewhere, {written} pages were written to by another"
        );
        println!("stale: {wrong} times another page than the one that is there");
    }
}
