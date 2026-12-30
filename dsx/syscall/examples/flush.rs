//! Whether code in ring 0 of a partition can have the hypervisor make every processor of the partition forget
//! what it looked up in the page tables, and what that takes.
//!
//! The kernel's code in a compartment changes a program's page tables itself. Where another thread runs there, its
//! processor has to forget them, and so far only the host's process can have it do so: the thread leaves, the others
//! are taken out of their code, and each comes back. The hypervisor has a call for just that
//! (`HvCallFlushVirtualAddressSpace`, and `HvCallFlushVirtualAddressList` for some pages), and a partition may be
//! given it (`TbFlushHypercalls`).
//!
//! One processor has an entry lead to one page and to another in turns, and the others read there all the while. Each
//! says how often it found the page of before after it was told that the entry leads elsewhere. Without the call
//! that is to be seen now and then, or the test shows nothing. With it, it must never be.
//!
//! The last part asks whether `hlt` still leaves a partition that has local APICs of the hypervisor's: the way out of
//! the kernel's code is one, and only with such APICs could one processor interrupt another without the host.
//!
//!   flush [<processors that read>]
//!
//! It fails where the call is there and a processor still reads the page of before.

#[cfg(all(windows, target_arch = "x86_64"))]
#[path = "common/ran.rs"]
mod ran;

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
    use super::ran::cycles_a_nanosecond;
    use std::io::{BufRead, BufReader};
    use std::process::{Command, Stdio};
    use std::ptr::null;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{Duration, Instant};

    use windows_sys::Win32::System::Hypervisor::*;
    use windows_sys::Win32::System::Memory::*;

    /// All that the partition has: 2 MiB, each page at its own address.
    const LEN: usize = 2 << 20;
    const TABLES: [u64; 4] = [0x1000, 0x2000, 0x3000, 0x4000];
    const CODE: u64 = 0x10000;
    const WORDS: u64 = 0x11000;
    /// Where the hypervisor puts the code that calls it.
    const CALLS: u64 = 0x12000;
    const ASKED: u64 = 0x13000;
    /// The two pages, and where one of them is to be read.
    const PAGES: [u64; 2] = [0x14000, 0x15000];
    const READ_AT: u64 = 0x100000;
    const STACKS: u64 = 0x20000;

    /// The words that the processors share.
    const BEGUN: usize = 0;
    const DONE: usize = 1;
    const STOP: usize = 2;

    // As the SDK's `WHV_SYNTHETIC_PROCESSOR_FEATURES` has them.
    const PRESENT: u64 = 1 << 0;
    const HV1: u64 = 1 << 1;
    const HYPERCALL_REGS: u64 = 1 << 7;
    const FLUSHES: u64 = 1 << 25;
    const CLUSTER_IPI: u64 = 1 << 26;
    const NEEDED: u64 = PRESENT | HV1 | HYPERCALL_REGS | FLUSHES;

    /// `HV_FLUSH_ALL_PROCESSORS` and `HV_FLUSH_ALL_VIRTUAL_ADDRESS_SPACES`.
    const ALL: u64 = 1 | 2;
    const FLUSH_SPACE: u64 = 2;
    /// With one address in its list.
    const FLUSH_LIST: u64 = 3 | 1 << 32;

    std::arch::global_asm!(
        ".pushsection .rdata$flush, \"dr\"",
        ".globl flush_code",
        ".globl flush_code_calls",
        ".globl flush_code_changes",
        ".globl flush_code_reads",
        ".globl flush_code_halts",
        ".globl flush_code_end",
        "flush_code:",
        // Says who it is, and has the hypervisor put its code at `CALLS`.
        "mov ecx, 0x40000000",
        "xor eax, eax",
        "mov edx, 0x81000000",
        "wrmsr",
        "mov ecx, 0x40000001",
        "mov eax, {calls} + 1",
        "xor edx, edx",
        "wrmsr",
        "rdmsr",
        "hlt",
        // rdi: how often. rsi: what is called, 0 for nothing. To rax: cycles. To rbx: the last answer that was none.
        ".balign 16",
        "flush_code_calls:",
        "xor ebx, ebx",
        "mov r9d, {calls}",
        "rdtscp",
        "shl rdx, 32",
        "or rdx, rax",
        "mov r12, rdx",
        "2:",
        "mov rcx, rsi",
        "mov edx, {asked}",
        "xor r8d, r8d",
        "call r9",
        "test ax, ax",
        "cmovnz rbx, rax",
        "dec rdi",
        "jnz 2b",
        "rdtscp",
        "shl rdx, 32",
        "or rax, rdx",
        "sub rax, r12",
        "hlt",
        // rdi: how often. rsi: as above. The entry is at r10, and r14 and r15 are what it has in turns. To rax: the
        // cycles of the calls alone. To rbx as above.
        ".balign 16",
        "flush_code_changes:",
        "xor ebx, ebx",
        "xor r12d, r12d",
        "xor ebp, ebp",
        "mov r9d, {calls}",
        "mov r11d, {words}",
        "2:",
        "inc rbp",
        "mov [r11], rbp",
        "mov rax, r14",
        "test bpl, 1",
        "cmovnz rax, r15",
        "mov [r10], rax",
        "mfence",
        "test rsi, rsi",
        "jz 3f",
        "rdtscp",
        "shl rdx, 32",
        "or rax, rdx",
        "sub r12, rax",
        "mov rcx, rsi",
        "mov edx, {asked}",
        "xor r8d, r8d",
        "call r9",
        "test ax, ax",
        "cmovnz rbx, rax",
        "rdtscp",
        "shl rdx, 32",
        "or rax, rdx",
        "add r12, rax",
        "3:",
        "mov [r11 + 8], rbp",
        // Long enough for the others to look a few times.
        "mov ecx, 200",
        "4:",
        "pause",
        "dec ecx",
        "jnz 4b",
        "dec rdi",
        "jnz 2b",
        "mov rax, r12",
        "hlt",
        // Reads until it is told to stop. To rax: how often. To rbx: how often it was the page of before.
        ".balign 16",
        "flush_code_reads:",
        "xor eax, eax",
        "xor ebx, ebx",
        "mov r11d, {words}",
        "mov r10d, {read_at}",
        "2:",
        "mov rcx, [r11 + 8]",
        "mov rdx, [r10]",
        "mov rsi, [r11]",
        "inc rax",
        // The next change had begun: what was read may be either.
        "cmp rsi, rcx",
        "jne 3f",
        "and ecx, 1",
        "cmp rcx, rdx",
        "je 3f",
        "inc rbx",
        "3:",
        "cmp qword ptr [r11 + 16], 0",
        "je 2b",
        "hlt",
        ".balign 16",
        "flush_code_halts:",
        "mov ebx, 7",
        "hlt",
        "mov ebx, 8",
        "hlt",
        "flush_code_end:",
        ".popsection",
        calls = const CALLS,
        asked = const ASKED,
        words = const WORDS,
        read_at = const READ_AT,
    );

    extern "C" {
        static flush_code: u8;
        static flush_code_calls: u8;
        static flush_code_changes: u8;
        static flush_code_reads: u8;
        static flush_code_halts: u8;
        static flush_code_end: u8;
    }

    /// Where the code at `name` is in the partition.
    fn at(name: *const u8) -> u64 {
        CODE + (name as u64 - &raw const flush_code as u64)
    }

    fn capability(code: WHV_CAPABILITY_CODE) -> Result<u64, i32> {
        let mut value = [0u64; 4];
        let mut written = 0;
        // SAFETY: the buffer is as long as is said.
        let result = unsafe { WHvGetCapability(code, value.as_mut_ptr().cast(), 32, &mut written) };
        match result {
            // The banks begin with how many there are.
            0.. if code == WHvCapabilityCodeSyntheticProcessorFeaturesBanks => Ok(value[1]),
            0.. => Ok(value[0]),
            _ => Err(result),
        }
    }

    struct Partition {
        handle: WHV_PARTITION_HANDLE,
        memory: *mut u8,
        processors: u32,
    }

    // SAFETY: the handle may be used by any thread, and the memory is reached as atomics once code runs.
    unsafe impl Sync for Partition {}

    impl Partition {
        /// With the hypervisor's `features` and local APICs of `apics`. Says which call refused it, and how.
        fn new(
            features: u64,
            apics: WHV_X64_LOCAL_APIC_EMULATION_MODE,
            processors: u32,
        ) -> Result<Self, (&'static str, i32)> {
            let checked = |what, result: i32| match result {
                0.. => Ok(()),
                result => Err((what, result)),
            };
            // SAFETY: each call has what it is documented to take, and the memory stays until this goes.
            unsafe {
                let mut handle = 0;
                checked("create", WHvCreatePartition(&mut handle))?;
                let memory: *mut u8 =
                    VirtualAlloc(null(), LEN, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE).cast();
                assert!(!memory.is_null(), "{}", std::io::Error::last_os_error());
                let made = Self {
                    handle,
                    memory,
                    processors,
                };
                let property = |what, code, value: *const u8, len| {
                    checked(
                        what,
                        WHvSetPartitionProperty(handle, code, value.cast(), len),
                    )
                };
                let count = &raw const processors;
                property(
                    "count",
                    WHvPartitionPropertyCodeProcessorCount,
                    count.cast(),
                    4,
                )?;
                if features != 0 {
                    // How many banks, and the one there is.
                    let banks = [1u64, features];
                    property(
                        "features",
                        WHvPartitionPropertyCodeSyntheticProcessorFeaturesBanks,
                        banks.as_ptr().cast(),
                        16,
                    )?;
                }
                if apics != WHvX64LocalApicEmulationModeNone {
                    property(
                        "local APICs",
                        WHvPartitionPropertyCodeLocalApicEmulationMode,
                        (&raw const apics).cast(),
                        4,
                    )?;
                }
                checked("setup", WHvSetupPartition(handle))?;
                made.fill();
                let flags =
                    WHvMapGpaRangeFlagRead | WHvMapGpaRangeFlagWrite | WHvMapGpaRangeFlagExecute;
                checked(
                    "attach",
                    WHvMapGpaRange(handle, memory.cast(), 0, LEN as u64, flags),
                )?;
                for index in 0..processors {
                    checked("processor", WHvCreateVirtualProcessor(handle, index, 0))?;
                }
                Ok(made)
            }
        }

        fn word(&self, at: u64) -> &AtomicU64 {
            assert!(at as usize + 8 <= LEN && at % 8 == 0);
            // SAFETY: inside the memory, which is there as long as this.
            unsafe { &*self.memory.add(at as usize).cast() }
        }

        /// Puts the code and the page tables there.
        fn fill(&self) {
            let put = |at: u64, value: u64| self.word(at).store(value, Ordering::Relaxed);
            for level in 0..3 {
                put(TABLES[level], TABLES[level + 1] | 7);
            }
            for page in 0..512 {
                put(TABLES[3] + page * 8, page << 12 | 0x67);
            }
            put(TABLES[3] + (READ_AT >> 12) * 8, PAGES[0] | 0x67);
            put(PAGES[1], 1);
            put(ASKED + 8, ALL);
            put(ASKED + 24, READ_AT);
            let start = &raw const flush_code;
            // SAFETY: the bytes between the names are this program's, and the page has room for them.
            unsafe {
                let len = &raw const flush_code_end as usize - start as usize;
                assert!(len <= 4096);
                std::ptr::copy_nonoverlapping(start, self.memory.add(CODE as usize), len);
            }
        }

        /// Has processor `index` run from `ip` until it leaves: why, and what rax and rbx are then. Somebody else
        /// may take it out (`WHvRunVpExitReasonCanceled`).
        fn run(
            &self,
            index: u32,
            ip: u64,
            rdi: u64,
            rsi: u64,
        ) -> (WHV_RUN_VP_EXIT_REASON, u64, u64) {
            #[repr(align(16))]
            struct Values([WHV_REGISTER_VALUE; 13]);
            let segment = |selector: u16, attributes: u16| {
                let mut value = WHV_REGISTER_VALUE::default();
                value.Segment.Limit = u32::MAX;
                value.Segment.Selector = selector;
                value.Segment.Anonymous.Attributes = attributes;
                value
            };
            let word = |word: u64| WHV_REGISTER_VALUE { Reg64: word };
            let names = [
                WHvX64RegisterCr0,
                WHvX64RegisterCr3,
                WHvX64RegisterCr4,
                WHvX64RegisterEfer,
                WHvX64RegisterCs,
                WHvX64RegisterSs,
                WHvX64RegisterRip,
                WHvX64RegisterRsp,
                WHvX64RegisterRflags,
                WHvX64RegisterRdi,
                WHvX64RegisterRsi,
                WHvX64RegisterR10,
                WHvX64RegisterR14,
            ];
            let values = Values([
                word(0x8001_0033),
                word(TABLES[0]),
                word(0x620),
                word(0x500),
                segment(8, 0xA09B),
                segment(16, 0xC093),
                word(ip),
                word(STACKS + 0x1000 * (u64::from(index) + 1) - 8),
                word(2),
                word(rdi),
                word(rsi),
                word(TABLES[3] + (READ_AT >> 12) * 8),
                word(PAGES[0] | 0x67),
            ]);
            let other = Values([word(PAGES[1] | 0x67); 13]);
            let set = |names: &[WHV_REGISTER_NAME], values: &Values| {
                // SAFETY: there are as many values as names, at the least.
                let result = unsafe {
                    WHvSetVirtualProcessorRegisters(
                        self.handle,
                        index,
                        names.as_ptr(),
                        names.len() as u32,
                        values.0.as_ptr(),
                    )
                };
                assert!(result >= 0, "set: {result:#x}");
            };
            set(&names, &values);
            set(&[WHvX64RegisterR15], &other);
            let mut exit = WHV_RUN_VP_EXIT_CONTEXT::default();
            let len = size_of_val(&exit) as u32;
            let mut got = Values([word(0); 13]);
            // SAFETY: the buffers are as long as is said.
            unsafe {
                let result =
                    WHvRunVirtualProcessor(self.handle, index, (&raw mut exit).cast(), len);
                assert!(result >= 0, "run: {result:#x}");
                let result = WHvGetVirtualProcessorRegisters(
                    self.handle,
                    index,
                    [WHvX64RegisterRax, WHvX64RegisterRbx].as_ptr(),
                    2,
                    got.0.as_mut_ptr(),
                );
                assert!(result >= 0, "get: {result:#x}");
                (exit.ExitReason, got.0[0].Reg64, got.0[1].Reg64)
            }
        }

        /// As [`Partition::run`], for code that ends with a `hlt`.
        fn to_its_end(&self, index: u32, ip: u64, rdi: u64, rsi: u64) -> (u64, u64) {
            let (reason, rax, rbx) = self.run(index, ip, rdi, rsi);
            assert_eq!(
                reason, WHvRunVpExitReasonX64Halt,
                "why processor {index} left"
            );
            (rax, rbx)
        }
    }

    impl Drop for Partition {
        fn drop(&mut self) {
            // SAFETY: nothing runs in it any more.
            unsafe {
                WHvDeletePartition(self.handle);
                VirtualFree(self.memory.cast(), 0, MEM_RELEASE);
            }
        }
    }

    /// How often the others found the page of before, in how many looks, how long a call took in nanoseconds, and the
    /// last answer that was no success.
    fn changes(partition: &Partition, rounds: u64, call: u64) -> (u64, u64, f64, u64) {
        let word = |index: usize| partition.word(WORDS + index as u64 * 8);
        for index in [BEGUN, DONE, STOP] {
            word(index).store(0, Ordering::SeqCst);
        }
        // As the first change expects it.
        partition
            .word(TABLES[3] + (READ_AT >> 12) * 8)
            .store(PAGES[0] | 0x67, Ordering::SeqCst);
        std::thread::scope(|scope| {
            let reads: Vec<_> = (1..partition.processors)
                .map(|index| {
                    let ip = at(&raw const flush_code_reads);
                    scope.spawn(move || partition.to_its_end(index, ip, 0, 0))
                })
                .collect();
            // Until they run.
            std::thread::sleep(Duration::from_millis(20));
            let ip = at(&raw const flush_code_changes);
            let (cycles, status) = partition.to_its_end(0, ip, rounds, call);
            word(STOP).store(1, Ordering::SeqCst);
            let (mut looks, mut stale) = (0, 0);
            for one in reads {
                let (looked, old) = one.join().unwrap();
                looks += looked;
                stale += old;
            }
            let each = cycles as f64 / cycles_a_nanosecond() / rounds as f64;
            (stale, looks, each, status)
        })
    }

    /// How many pages the hypervisor has of the host, for everything it runs.
    fn pages() -> i64 {
        let told = Command::new("typeperf")
            .args(["-sc", "1", r"\Hyper-V Hypervisor\Total Pages"])
            .output()
            .expect("typeperf runs");
        // The line with the value is the time and the number, each between quotes.
        let told = String::from_utf8_lossy(&told.stdout).into_owned();
        let value = (told.lines().filter(|line| line.starts_with('"')).nth(1))
            .and_then(|line| line.split('"').nth(3));
        (value.and_then(|value| value.parse::<f64>().ok()))
            .unwrap_or_else(|| panic!("typeperf said: {told}")) as i64
    }

    /// What another run of this program is started with to be one that has a partition, before its features.
    const HOLDS: &str = "holds";

    /// Has a partition of `features` with 2 processors, the first of which ran, until nobody has the other end of the
    /// input any more. A process has the memory of one partition at a time.
    fn holds(features: u64) {
        let partition = Partition::new(features, WHvX64LocalApicEmulationModeNone, 2)
            .unwrap_or_else(|(call, code)| panic!("{call}: {code:#x}"));
        // Without the calls it leaves at the first instruction that is about them, which is a run as well.
        partition.run(0, CODE, 0, 0);
        println!("made");
        std::io::stdin()
            .read_line(&mut String::new())
            .expect("the input ends");
    }

    /// What the hypervisor keeps of the computer's memory for a partition with the calls and for one without. Each
    /// twice, in turns: what else runs on the computer changes the count too.
    fn takes_memory() {
        const PARTITIONS: i64 = 16;
        let program = std::env::current_exe().expect("this program has a name");
        for (what, features) in [
            ("without", 0),
            ("with", NEEDED),
            ("without", 0),
            ("with", NEEDED),
        ] {
            let before = pages();
            let mut have: Vec<_> = (0..PARTITIONS)
                .map(|_| {
                    let mut child = Command::new(&program)
                        .args([HOLDS, &features.to_string()])
                        .stdin(Stdio::piped())
                        .stdout(Stdio::piped())
                        .spawn()
                        .expect("this program runs again");
                    let mut said = String::new();
                    let output = child.stdout.take().expect("it has an output");
                    BufReader::new(output)
                        .read_line(&mut said)
                        .expect("it says something");
                    assert_eq!(said.trim(), "made", "one {what} the calls has no partition");
                    child
                })
                .collect();
            println!(
                "a partition of 2 processors {what} the calls that flush: {:.1} pages of the hypervisor's",
                (pages() - before) as f64 / PARTITIONS as f64
            );
            for child in &mut have {
                // Which closes its input first.
                assert!(child.wait().expect("it ends").success());
            }
        }
    }

    /// Whether `hlt` leaves a partition with local APICs of `apics`.
    fn halts(what: &str, apics: WHV_X64_LOCAL_APIC_EMULATION_MODE) {
        let partition = match Partition::new(0, apics, 1) {
            Ok(partition) => partition,
            Err((call, code)) => return println!("{what}: refused at {call}, {code:#x}"),
        };
        let since = Instant::now();
        std::thread::scope(|scope| {
            let ran = scope.spawn(|| {
                let left = partition.run(0, at(&raw const flush_code_halts), 0, 0);
                (left, since.elapsed())
            });
            while !ran.is_finished() && since.elapsed() < Duration::from_secs(1) {
                std::thread::sleep(Duration::from_millis(1));
            }
            // SAFETY: takes no pointers. One that ended is told nothing by it.
            unsafe { WHvCancelRunVirtualProcessor(partition.handle, 0, 0) };
            let ((reason, _, rbx), took) = ran.join().unwrap();
            let left = if reason == WHvRunVpExitReasonX64Halt {
                "left by itself"
            } else if reason == WHvRunVpExitReasonCanceled {
                "was taken out after a second"
            } else {
                "left for something else"
            };
            println!("{what}: hlt {left} ({reason:#x}, rbx {rbx}) after {took:?}");
        });
    }

    pub fn main() {
        if std::env::args().nth(1).as_deref() == Some(HOLDS) {
            let features = std::env::args().nth(2).and_then(|word| word.parse().ok());
            return holds(features.expect("which features"));
        }
        let readers = (std::env::args().nth(1))
            .and_then(|count| count.parse().ok())
            .unwrap_or(3u32);
        let features = capability(WHvCapabilityCodeSyntheticProcessorFeaturesBanks);
        match features {
            Ok(features) => println!(
                "the hypervisor offers {features:#x}: calls that flush {}, calls that interrupt {}",
                features & FLUSHES != 0,
                features & CLUSTER_IPI != 0
            ),
            Err(code) => println!("the hypervisor does not say what it offers: {code:#x}"),
        }
        takes_memory();
        halts("no local APIC", WHvX64LocalApicEmulationModeNone);
        halts("local APICs (x2APIC)", WHvX64LocalApicEmulationModeX2Apic);
        for (what, features) in [("none of them", 0), ("the calls that flush", NEEDED)] {
            let since = Instant::now();
            let made = Partition::new(features, WHvX64LocalApicEmulationModeNone, 1);
            println!(
                "a partition with {what} was made in {:?}: {:?}",
                since.elapsed(),
                made.map(drop)
            );
        }

        let partition = match Partition::new(NEEDED, WHvX64LocalApicEmulationModeNone, readers + 1)
        {
            Ok(partition) => partition,
            Err((call, code)) => return println!("no such partition: {call}, {code:#x}"),
        };
        let (reason, rax, _) = partition.run(0, CODE, 0, 0);
        if reason != WHvRunVpExitReasonX64Halt || rax & 1 == 0 {
            return println!("the calls were not to be had: {reason:#x}, {rax:#x}");
        }
        const ROUNDS: u64 = 20_000;
        let calls = [
            ("nothing", 0),
            ("everything", FLUSH_SPACE),
            ("one page", FLUSH_LIST),
        ];
        for (what, call) in &calls[1..] {
            let ip = at(&raw const flush_code_calls);
            let (cycles, status) = partition.to_its_end(0, ip, ROUNDS, *call);
            println!(
                "flush of {what}, nobody else runs: {:.0} ns, status {status:#x}",
                cycles as f64 / cycles_a_nanosecond() / ROUNDS as f64
            );
        }
        let mut wrong = false;
        for (what, call) in calls {
            let (stale, looks, each, status) = changes(&partition, ROUNDS, call);
            println!(
                "flush of {what} with {readers} that read: {each:.0} ns, status {status:#x}, {stale} of {looks} \
                 looks found the page of before"
            );
            wrong |= call != 0 && stale != 0;
        }
        assert!(!wrong, "a processor remembered what it was to forget");
    }
}
