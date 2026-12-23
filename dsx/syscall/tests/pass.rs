//! Which of a guest process's calls a host whose kernel is Linux carries out itself, and what
//! decides it: the list, the descriptors the guest's kernel passed, and the guest's own filters.

use dsx_syscall::pass::{
    always_allows, arch_word, bpf, narrowed_by, Decision, Descriptors, Instruction, List, Narrowed,
    Processor, Route, DESCRIPTORS, DESCRIPTORS_LEN, IOCTL, NEVER, READ, READ_AT, VERDICT_ALLOW,
    WRITE, WRITE_AT,
};

const X86: Processor = Processor::X86_64;

// x86-64's numbers of the calls the tests make.
const READ_CALL: u64 = 0;
const PREAD64: u64 = 17;
const WRITE_CALL: u64 = 1;
const PWRITE64: u64 = 18;
const PWRITEV2: u64 = 328;
const IOCTL_CALL: u64 = 16;
const RESTART_SYSCALL: u64 = 219;
const FUTEX: u64 = 202;
/// FUTEX_PRIVATE_FLAG.
const PRIVATE: u64 = 128;
const CLOCK_GETTIME: u64 = 228;
const CLOCK_GETRES: u64 = 229;
const CLOCK_SETTIME: u64 = 227;
const GETTIMEOFDAY: u64 = 96;
const SETTIMEOFDAY: u64 = 164;
const TIME: u64 = 201;
const OPENAT: u64 = 257;
const LSEEK: u64 = 8;
const MADVISE: u64 = 28;

/// A table of passed descriptors in memory of the test's own.
struct Table {
    memory: Vec<u64>,
}

impl Table {
    fn new() -> Self {
        Self {
            memory: vec![0; DESCRIPTORS_LEN / 8],
        }
    }

    fn view(&mut self) -> Descriptors<'_> {
        // SAFETY: the vector is DESCRIPTORS_LEN bytes, aligned to 8, and lives as long as the
        // view borrows it.
        unsafe { Descriptors::at(self.memory.as_mut_ptr().cast()) }
    }
}

fn args(values: &[u64]) -> [u64; 6] {
    let mut arguments = [0; 6];
    arguments[..values.len()].copy_from_slice(values);
    arguments
}

fn decide(list: &List, table: &Descriptors<'_>, number: u64, arguments: &[u64]) -> Decision {
    list.decide(X86, number, &args(arguments), table, &Narrowed::NONE)
}

#[test]
fn fr49_the_first_list_reads_and_passes_no_call_that_skips_a_check() {
    let list = List::first();
    assert!(!list.entries().is_empty());
    for entry in list.entries() {
        assert!(
            !NEVER.contains(&entry.name.as_str()),
            "{} must never pass",
            entry.name
        );
    }
    // Opening a file is SELinux's check, and a list that passes it is refused.
    let refused = List::parse("openat 257 56 host\n").unwrap_err();
    assert!(refused.contains("never passes"), "{refused}");
    for never in [
        "mmap", "mprotect", "close", "dup2", "lseek", "kill", "getpid", "rseq",
    ] {
        let line = format!("{never} 900 900 host\n");
        assert!(List::parse(&line).is_err(), "{never} was accepted");
    }
}

#[test]
fn fr49_a_call_the_list_does_not_name_reaches_the_guest_kernel() {
    let list = List::first();
    let mut table = Table::new();
    let table = table.view();
    // Even with every right on the descriptor: opening and seeking are the guest kernel's.
    table.set(3, READ | WRITE | READ_AT | WRITE_AT);
    assert_eq!(decide(&list, &table, OPENAT, &[3]), Decision::Guest);
    assert_eq!(decide(&list, &table, LSEEK, &[3, 0, 0]), Decision::Guest);
    assert!(list.entry(X86, OPENAT).is_none());
}

#[test]
fn fr49_a_barrier_passes_and_what_registers_a_process_for_one_does_not() {
    const MEMBARRIER: u64 = 324;
    let list = List::first();
    let mut table = Table::new();
    let table = table.view();
    // To ask what there is, the barriers, and to ask what is registered.
    for command in [0, 1, 1 << 1, 1 << 3, 1 << 5, 1 << 7, 1 << 9] {
        let decision = decide(&list, &table, MEMBARRIER, &[command]);
        assert_eq!(decision, Decision::Host, "{command}");
    }
    // The guest's kernel keeps these for the processes this one makes.
    for command in [1 << 2, 1 << 4, 1 << 6, 1 << 8] {
        let decision = decide(&list, &table, MEMBARRIER, &[command]);
        assert_eq!(decision, Decision::Guest, "{command}");
    }
}

#[test]
fn fr49_a_descriptor_passes_only_with_the_right_the_guest_kernel_gave() {
    let list = List::first();
    let mut table = Table::new();
    let table = table.view();
    // Not passed: the guest's kernel reads it.
    assert_eq!(
        decide(&list, &table, READ_CALL, &[5, 0, 1]),
        Decision::Guest
    );
    table.set(5, READ);
    assert_eq!(decide(&list, &table, READ_CALL, &[5, 0, 1]), Decision::Host);
    assert_eq!(
        decide(&list, &table, WRITE_CALL, &[5, 0, 1]),
        Decision::Guest
    );
    // Another descriptor keeps its own rights.
    assert_eq!(
        decide(&list, &table, READ_CALL, &[6, 0, 1]),
        Decision::Guest
    );
    table.set(5, 0);
    assert_eq!(
        decide(&list, &table, READ_CALL, &[5, 0, 1]),
        Decision::Guest
    );
    // Past the table, a descriptor is the guest kernel's alone.
    table.set(DESCRIPTORS, READ);
    assert_eq!(table.rights(DESCRIPTORS), 0);
}

#[test]
fn fr49_a_regular_file_passes_only_reads_and_writes_at_a_place() {
    let list = List::first();
    let mut table = Table::new();
    let table = table.view();
    // A regular file's position is the guest kernel's: only the calls that name a place pass.
    table.set(7, READ_AT | WRITE_AT);
    assert_eq!(
        decide(&list, &table, PREAD64, &[7, 0, 8, 0]),
        Decision::Host
    );
    assert_eq!(
        decide(&list, &table, PWRITE64, &[7, 0, 8, 0]),
        Decision::Host
    );
    assert_eq!(
        decide(&list, &table, READ_CALL, &[7, 0, 8]),
        Decision::Guest
    );
    assert_eq!(
        decide(&list, &table, WRITE_CALL, &[7, 0, 8]),
        Decision::Guest
    );
    // preadv2 at place -1 reads at the position, which is the guest kernel's.
    let preadv2 = list
        .entries()
        .iter()
        .find(|entry| entry.name == "preadv2")
        .unwrap();
    let number = u64::from(preadv2.numbers[0].unwrap());
    assert_eq!(
        decide(&list, &table, number, &[7, 0, 1, u64::MAX, 0, 0]),
        Decision::Guest
    );
    assert_eq!(
        decide(&list, &table, number, &[7, 0, 1, 4096, 0, 0]),
        Decision::Host
    );
}

#[test]
fn fr49_an_ioctl_passes_only_for_the_commands_the_guest_kernel_allowed() {
    let list = List::first();
    let mut table = Table::new();
    let table = table.view();
    table.set(9, READ | WRITE | IOCTL);
    assert_eq!(
        decide(&list, &table, IOCTL_CALL, &[9, 0xc010_6400]),
        Decision::Guest
    );
    assert!(table.allow_command(9, 0xc010_6400));
    assert_eq!(
        decide(&list, &table, IOCTL_CALL, &[9, 0xc010_6400]),
        Decision::Host
    );
    assert_eq!(
        decide(&list, &table, IOCTL_CALL, &[9, 0xc010_6401]),
        Decision::Guest
    );
    // Another descriptor has none of this one's commands.
    table.set(10, IOCTL);
    assert_eq!(
        decide(&list, &table, IOCTL_CALL, &[10, 0xc010_6400]),
        Decision::Guest
    );
    // Taking the right takes the commands.
    table.set(9, READ);
    table.set(9, READ | IOCTL);
    assert_eq!(
        decide(&list, &table, IOCTL_CALL, &[9, 0xc010_6400]),
        Decision::Guest
    );
}

#[test]
fn fr49_commands_stay_found_as_others_are_taken_away() {
    let mut table = Table::new();
    let table = table.view();
    // Many descriptors, each with a few commands, then every other descriptor goes.
    for descriptor in 0..200 {
        table.set(descriptor, IOCTL);
        for command in 0..4 {
            assert!(table.allow_command(descriptor, 0x6400 + command));
        }
    }
    for descriptor in (0..200).step_by(2) {
        table.set(descriptor, READ);
    }
    for descriptor in 0..200 {
        for command in 0..4 {
            assert_eq!(
                table.allows_command(descriptor, 0x6400 + command),
                descriptor % 2 == 1,
                "descriptor {descriptor} command {command}"
            );
        }
    }
}

#[test]
fn fr49_only_a_futex_private_to_its_process_passes_and_not_what_reads_a_thread_id() {
    let list = List::first();
    let mut table = Table::new();
    let table = table.view();
    let futex = |op: u64, timeout: u64| decide(&list, &table, FUTEX, &[0x1000, op, 1, timeout]);
    const CLOCK_REALTIME: u64 = 256;
    // Waits for ever and for some time by either clock, wakes and moves: one queue holds every
    // waiter of a word, so that a wake finds them all.
    for op in [0, 1, 3, 4, 5, 9, 10, 9 | CLOCK_REALTIME] {
        for timeout in [0, 0x7fff_0000] {
            assert_eq!(futex(op | PRIVATE, timeout), Decision::Host, "op {op}");
            // Without the flag the word is known by the memory behind it, which the guest's
            // kernel moves: the waiters are in its own queues.
            assert_eq!(futex(op, timeout), Decision::Guest, "op {op}");
        }
    }
    // PI locks read a thread's id out of the word, and the ids are the guest's.
    for pi in [6, 7, 8, 11, 12, 13] {
        assert_eq!(futex(pi, 0), Decision::Guest, "op {pi}");
        assert_eq!(futex(pi | PRIVATE, 0), Decision::Guest, "op {pi}");
    }
    // futex_waitv, futex_wake, futex_wait and futex_requeue say in memory, or for each word, what
    // they are: the guest's kernel tells the private ones.
    for number in [449, 454, 455, 456] {
        let call = decide(&list, &table, number, &[0x1000, 1, 1, PRIVATE]);
        assert_eq!(call, Decision::Guest, "call {number}");
    }
}

#[test]
fn fr49_a_call_that_may_wait_is_made_where_the_guest_kernel_can_take_the_thread_out() {
    // The host's restart of a wait of its own is made by nobody: the guest's kernel has every wait
    // made again.
    let list = List::first();
    let mut table = Table::new();
    let table = table.view();
    assert_eq!(decide(&list, &table, RESTART_SYSCALL, &[]), Decision::Guest);
    // Under the filter alone nothing would end the wait.
    let refused = List::parse("futex 202 98 host waits\n").unwrap_err();
    assert!(refused.contains("waits"), "{refused}");
    let list = List::parse("futex 202 98 host waits ; memory if arg1 in 128\n").unwrap();
    assert!(list.entries()[0].waits);
    assert!(List::parse("time 201 - host ; memory ; often\n").is_err());
}

#[test]
fn fr49_a_write_at_the_files_end_stays_with_the_guest_kernel() {
    let list = List::first();
    let mut table = Table::new();
    let table = table.view();
    table.set(7, WRITE_AT);
    // pwritev2 at a place, and with RWF_APPEND, which writes at the end whatever the place is.
    let write = |flags: u64| decide(&list, &table, PWRITEV2, &[7, 0x1000, 1, 4096, 0, flags]);
    assert_eq!(write(0), Decision::Host);
    assert_eq!(write(0x10), Decision::Guest);
}

#[test]
fn fr49_only_the_clock_both_kernels_share_passes() {
    let list = List::first();
    let mut table = Table::new();
    let table = table.view();
    // CLOCK_REALTIME, CLOCK_MONOTONIC and their coarse forms are the host's own.
    for clock in [0, 1, 5, 6] {
        for number in [CLOCK_GETTIME, CLOCK_GETRES] {
            assert_eq!(
                decide(&list, &table, number, &[clock, 0]),
                Decision::Host,
                "call {number}, clock {clock}"
            );
        }
    }
    // The clocks of processor time, the raw monotonic clock and the clock of the time since boot
    // are the guest's.
    for clock in [2, 3, 4, 7] {
        assert_eq!(
            decide(&list, &table, CLOCK_GETTIME, &[clock, 0]),
            Decision::Guest,
            "clock {clock}"
        );
    }
    // The wall clock read by the older calls is the host's too, but the time zone is the one the
    // guest's kernel was given.
    assert_eq!(
        decide(&list, &table, GETTIMEOFDAY, &[0x1000, 0]),
        Decision::Host
    );
    assert_eq!(
        decide(&list, &table, GETTIMEOFDAY, &[0x1000, 0x2000]),
        Decision::Guest
    );
    assert_eq!(decide(&list, &table, TIME, &[0x1000]), Decision::Host);
    // Setting it never passes.
    for number in [SETTIMEOFDAY, CLOCK_SETTIME] {
        assert_eq!(decide(&list, &table, number, &[0, 0]), Decision::Guest);
    }
}

#[test]
fn fr49_advice_that_changes_what_a_page_holds_stays_with_the_guest_kernel() {
    let list = List::first();
    let mut table = Table::new();
    let table = table.view();
    let advise = |advice: u64| decide(&list, &table, MADVISE, &[0x1000, 4096, advice]);
    // MADV_WILLNEED, MADV_COLD, MADV_PAGEOUT: which pages are in memory is the host's.
    for advice in [3, 20, 21] {
        assert_eq!(advise(advice), Decision::Host, "advice {advice}");
    }
    // MADV_DONTNEED, MADV_FREE, MADV_REMOVE, MADV_DONTFORK: the memory map's owner decides.
    for advice in [4, 8, 9, 10] {
        assert_eq!(advise(advice), Decision::Guest, "advice {advice}");
    }
}

#[test]
fn fr49_a_thread_in_a_time_namespace_keeps_every_futex_call_that_names_no_time_of_it() {
    let list = List::first();
    let mut table = Table::new();
    let table = table.view();
    let mut narrowed = Narrowed::NONE;
    narrowed.add_monotonic();
    let decide = |number: u64, arguments: &[u64]| {
        list.decide(X86, number, &args(arguments), &table, &narrowed)
    };
    // Wakes, waits for ever, for so long and until a time of the wall clock: the host's queue.
    for (op, timeout) in [
        (1, 0),
        (0, 0),
        (0, 0x7fff_0000),
        (9 | 256, 0x7fff_0000),
        (9, 0),
    ] {
        let call = [0x1000, op | PRIVATE, 1, timeout];
        assert_eq!(decide(FUTEX, &call), Decision::Host, "op {op}");
    }
    // Until a time of the namespace's clock: the guest's kernel knows which that is.
    assert_eq!(
        decide(FUTEX, &[0x1000, 9 | PRIVATE, 1, 0x7fff_0000]),
        Decision::Guest
    );
    assert_eq!(decide(CLOCK_GETTIME, &[1, 0x1000]), Decision::Guest);
    assert_eq!(decide(CLOCK_GETTIME, &[0, 0x1000]), Decision::Host);
}

#[test]
fn fr49_a_thread_a_debugger_follows_sends_every_call_to_the_guest_kernel() {
    let list = List::first();
    let mut table = Table::new();
    let table = table.view();
    table.set(5, READ);
    for (number, arguments) in [(CLOCK_GETTIME, args(&[1])), (READ_CALL, args(&[5, 0, 1]))] {
        assert_eq!(
            list.decide(X86, number, &arguments, &table, &Narrowed::ALL),
            Decision::Guest
        );
    }
}

/// A filter as Android gives an app: by the call's number alone, with one call checked by an
/// argument, and one refused.
fn app_filter() -> Vec<Instruction> {
    use bpf::*;
    let errno = 0x0005_0000 | 1;
    vec![
        // 0: the architecture.
        Instruction::statement(LD | W | ABS, 4),
        Instruction::jump(JMP | JEQ | K, arch_word(X86), 1, 0),
        Instruction::statement(RET | K, 0),
        // 3: the number.
        Instruction::statement(LD | W | ABS, 0),
        // 4: futex: allowed only for some operations.
        Instruction::jump(JMP | JEQ | K, FUTEX as u32, 0, 3),
        Instruction::statement(LD | W | ABS, 16 + 8),
        Instruction::jump(JMP | JEQ | K, 0, 4, 5),
        Instruction::statement(LD | W | ABS, 0),
        // 8: getrandom refused.
        Instruction::jump(JMP | JEQ | K, 318, 0, 1),
        Instruction::statement(RET | K, errno),
        // 10: everything else allowed.
        Instruction::statement(RET | K, VERDICT_ALLOW),
        Instruction::statement(RET | K, VERDICT_ALLOW),
        Instruction::statement(RET | K, errno),
    ]
}

#[test]
fn fr49_a_guest_filter_keeps_passed_only_the_calls_it_allows_whatever_their_arguments() {
    let program = app_filter();
    assert!(always_allows(&program, X86, READ_CALL as u32));
    assert!(always_allows(&program, X86, CLOCK_GETTIME as u32));
    // It looks at an argument of futex, so the guest's kernel has to run it for each call.
    assert!(!always_allows(&program, X86, FUTEX as u32));
    // It refuses getrandom.
    assert!(!always_allows(&program, X86, 318));

    let list = List::first();
    let narrowed = narrowed_by(&program, &list, X86);
    assert!(narrowed.contains(FUTEX));
    assert!(narrowed.contains(318));
    assert!(!narrowed.contains(READ_CALL));
    let mut table = Table::new();
    let table = table.view();
    let wake = args(&[0x1000, 1 | PRIVATE]);
    assert_eq!(
        list.decide(X86, FUTEX, &wake, &table, &Narrowed::NONE),
        Decision::Host
    );
    assert_eq!(
        list.decide(X86, FUTEX, &wake, &table, &narrowed),
        Decision::Guest
    );
}

#[test]
fn fr49_a_filter_this_cannot_follow_is_taken_as_one_that_might_refuse() {
    use bpf::*;
    // A backward jump cannot be written, and a load past the call's data is no seccomp filter's.
    let odd = vec![
        Instruction::statement(LD | W | ABS, 1000),
        Instruction::statement(RET | K, VERDICT_ALLOW),
    ];
    assert!(!always_allows(&odd, X86, READ_CALL as u32));
    // Falling off the end.
    let short = vec![Instruction::statement(LD | W | ABS, 0)];
    assert!(!always_allows(&short, X86, READ_CALL as u32));
    // A filter for another processor kind refuses this one's calls.
    let other = vec![
        Instruction::statement(LD | W | ABS, 4),
        Instruction::jump(JMP | JEQ | K, arch_word(Processor::Arm64), 0, 1),
        Instruction::statement(RET | K, VERDICT_ALLOW),
        Instruction::statement(RET | K, 0),
    ];
    assert!(!always_allows(&other, X86, READ_CALL as u32));
}

#[test]
fn fr49_every_call_of_the_list_has_its_number_on_each_processor_once() {
    let list = List::first();
    for entry in list.entries() {
        assert!(
            entry.numbers[0].is_some(),
            "{} has no x86-64 number",
            entry.name
        );
        if let Route::Descriptor { argument, .. } = entry.route {
            assert!(argument < 6);
        }
    }
    assert!(List::parse("read 0 63 fd 0 read\nwrite 0 64 fd 0 write\n").is_err());
}
