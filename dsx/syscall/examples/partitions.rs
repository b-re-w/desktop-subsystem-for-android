//! What the hypervisor keeps of this Windows computer's memory for a partition itself, beside its processors, and
//! what that goes by. Run it where no other program makes compartments or virtual machines meanwhile, in release
//! mode:
//!
//!   cargo run --release -p dsx-syscall --example partitions
//!
//! The pages are the hypervisor's own count of all it was given by the host (`\Hyper-V Hypervisor\Total Pages`),
//! without those there were before each part. Each line is of several partitions at once, and says what one of
//! them takes, as the hypervisor may take its memory in larger pieces.
//!
//! The first part has partitions that may have so many processors, which is fixed before one is set up, with none
//! made and with one. The second has partitions that see 128 pieces of 64 KiB: side by side, and each in 2 MiB of
//! its own, which is how a process's memory may lie.

#[cfg(not(all(windows, target_arch = "x86_64")))]
fn main() {
    eprintln!("this measures partitions of an x86-64 computer with Windows");
}

#[cfg(all(windows, target_arch = "x86_64"))]
fn main() {
    windows::main()
}

#[cfg(all(windows, target_arch = "x86_64"))]
mod windows {
    use dsx_syscall::Compartment;
    use std::process::Command;
    use std::ptr::null;
    use windows_sys::Win32::System::Hypervisor::{
        WHvAdviseGpaRange, WHvAdviseGpaRangeCodePopulate, WHvCreatePartition,
        WHvCreateVirtualProcessor, WHvDeletePartition, WHvMapGpaRange, WHvMapGpaRangeFlagRead,
        WHvMapGpaRangeFlagWrite, WHvPartitionPropertyCodeProcessorCount, WHvSetPartitionProperty,
        WHvSetupPartition, WHV_ADVISE_GPA_RANGE_POPULATE, WHV_MEMORY_RANGE_ENTRY,
        WHV_PARTITION_HANDLE,
    };
    use windows_sys::Win32::System::Memory::{
        VirtualAlloc, VirtualFree, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_READWRITE,
    };

    const PIECE: usize = 64 << 10;
    const PIECES: usize = 128;
    const AT_ONCE: usize = 8;

    pub fn main() {
        if !Compartment::available() {
            return eprintln!("this computer's hypervisor is off");
        }
        println!("KiB of one partition, by how many processors it may have:");
        println!("may have  with none  with one  gone");
        for most in [1, 4, 16, 64, 240] {
            by_most(most);
        }
        println!("\nKiB of one partition that sees {PIECES} pieces of 64 KiB:");
        println!("apart, KiB  nothing seen  seen  all taken up  gone");
        for apart in [64, 256, 2048] {
            by_place(apart << 10);
        }
    }

    struct Partition(WHV_PARTITION_HANDLE);

    impl Drop for Partition {
        fn drop(&mut self) {
            // SAFETY: it is this one's own and not used again.
            unsafe { WHvDeletePartition(self.0) };
        }
    }

    impl Partition {
        fn new(most: u32) -> Self {
            let mut partition = Partition(0);
            // SAFETY: the calls take the handle and a value that lives across the call.
            unsafe {
                assert_eq!(WHvCreatePartition(&mut partition.0), 0);
                let asked = WHvSetPartitionProperty(
                    partition.0,
                    WHvPartitionPropertyCodeProcessorCount,
                    (&raw const most).cast(),
                    size_of::<u32>() as u32,
                );
                assert_eq!(asked, 0);
                assert_eq!(WHvSetupPartition(partition.0), 0);
            }
            partition
        }

        fn processor(&self) {
            // SAFETY: the partition is there. No code runs in it.
            assert_eq!(unsafe { WHvCreateVirtualProcessor(self.0, 0, 0) }, 0);
        }
    }

    fn by_most(most: u32) {
        let before = pages();
        let all: Vec<Partition> = (0..AT_ONCE).map(|_| Partition::new(most)).collect();
        let none = pages() - before;
        all.iter().for_each(Partition::processor);
        let one = pages() - before;
        drop(all);
        let gone = pages() - before;
        println!(
            "{most:8} {:10} {:9} {:5}",
            each(none),
            each(one),
            each(gone)
        );
    }

    /// Addresses of the process's own, of which the pieces have memory.
    struct Memory(*mut u8);

    impl Memory {
        fn new(apart: usize) -> Self {
            // SAFETY: new addresses, and memory in them for each piece, which is written inside its length.
            unsafe {
                let at = VirtualAlloc(null(), apart * PIECES, MEM_RESERVE, PAGE_READWRITE);
                assert!(!at.is_null());
                let at = at.cast::<u8>();
                for piece in 0..PIECES {
                    let piece = at.add(piece * apart);
                    assert!(
                        !VirtualAlloc(piece.cast(), PIECE, MEM_COMMIT, PAGE_READWRITE).is_null()
                    );
                    piece.write_bytes(1, PIECE);
                }
                Memory(at)
            }
        }
    }

    impl Drop for Memory {
        fn drop(&mut self) {
            // SAFETY: the partitions that saw it are gone.
            unsafe { VirtualFree(self.0.cast(), 0, MEM_RELEASE) };
        }
    }

    fn by_place(apart: usize) {
        let memory: Vec<Memory> = (0..AT_ONCE).map(|_| Memory::new(apart)).collect();
        let before = pages();
        let all: Vec<Partition> = (0..AT_ONCE).map(|_| Partition::new(64)).collect();
        all.iter().for_each(Partition::processor);
        let nothing = pages() - before;
        let ranges: Vec<WHV_MEMORY_RANGE_ENTRY> = (0..PIECES)
            .map(|piece| WHV_MEMORY_RANGE_ENTRY {
                GuestAddress: (piece * apart) as u64,
                SizeInBytes: PIECE as u64,
            })
            .collect();
        for (partition, memory) in all.iter().zip(&memory) {
            for piece in 0..PIECES {
                let flags = WHvMapGpaRangeFlagRead | WHvMapGpaRangeFlagWrite;
                // SAFETY: the memory outlives the partition.
                let seen = unsafe {
                    let from = memory.0.add(piece * apart).cast();
                    WHvMapGpaRange(
                        partition.0,
                        from,
                        (piece * apart) as u64,
                        PIECE as u64,
                        flags,
                    )
                };
                assert_eq!(seen, 0);
            }
        }
        let seen = pages() - before;
        for partition in &all {
            // SAFETY: zeros are a value of the type.
            let mut how: WHV_ADVISE_GPA_RANGE_POPULATE = unsafe { std::mem::zeroed() };
            // For writing (WHvMemoryAccessWrite).
            how.AccessType = 1;
            // SAFETY: the ranges and the parameters live across the call and are of the sizes given.
            let taken = unsafe {
                WHvAdviseGpaRange(
                    partition.0,
                    ranges.as_ptr(),
                    ranges.len() as u32,
                    WHvAdviseGpaRangeCodePopulate,
                    (&raw const how).cast(),
                    size_of::<WHV_ADVISE_GPA_RANGE_POPULATE>() as u32,
                )
            };
            assert!(taken >= 0, "the pages are not taken up: {taken:#010x}");
        }
        let taken = pages() - before;
        drop(all);
        let gone = pages() - before;
        println!(
            "{:10} {:13} {:5} {:13} {:5}",
            apart >> 10,
            each(nothing),
            each(seen),
            each(taken),
            each(gone)
        );
    }

    /// The KiB of one partition.
    fn each(pages: i64) -> i64 {
        pages * 4 / AT_ONCE as i64
    }

    /// How many pages the hypervisor has of the host, for everything it runs.
    fn pages() -> i64 {
        let told = Command::new("typeperf")
            .args(["-sc", "1", r"\Hyper-V Hypervisor\Total Pages"])
            .output()
            .expect("typeperf runs");
        // The line with the value is the time and the number, each between quotes.
        let told = String::from_utf8_lossy(&told.stdout).into_owned();
        let value = told.lines().filter(|line| line.starts_with('"')).nth(1);
        let value = value.and_then(|line| line.split('"').nth(3));
        value
            .and_then(|value| value.parse::<f64>().ok())
            .unwrap_or_else(|| panic!("typeperf said: {told}")) as i64
    }
}
