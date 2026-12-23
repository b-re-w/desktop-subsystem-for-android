//! The seccomp filters of a guest process on Linux, made from the list of calls that pass.
//!
//! Every thread of a guest process has the first filter ([`filter`]) from before the guest's
//! first instruction on: it lets the host's kernel carry out the calls the list sends there, and
//! a call of the process's own host code, and has the host's kernel raise SIGSYS for every other
//! call. A thread whose guest program adds a seccomp filter of its own, or that a debugger
//! follows, or that is in a time namespace, gets one more ([`narrowing`]), which raises SIGSYS for
//! the passed calls that must reach the guest's kernel on that thread after all. The host's kernel runs every filter a thread has,
//! and SIGSYS wins over letting a call run.

use super::{
    arch_word, bpf, first_argument, Instruction, List, Narrowed, Processor, Route, Test,
    NARROWED_WORDS, READ, READ_AT, VERDICT_ALLOW, WRITE, WRITE_AT,
};
use std::fs::File;
use std::io::{Error, Result};
use std::ops::Range;
use std::os::fd::AsRawFd;

/// The host's kernel raises SIGSYS on the thread, and the call does not run.
const TRAP: u32 = 0x0003_0000;

/// The word of a program's own memory that holds the answer for a call that does not pass, on the
/// processors that need one worked out ([`answer`]).
const ANSWER: u32 = 0;

/// What a filter does first on `processor` so that [`trap`] can answer.
///
/// An ARM64 host's kernel looks at x0 as it goes to the handler of SIGSYS, and takes a low half
/// that equals one of its own two results of a call to be made again for that result: it then
/// writes -EINTR over the call's first argument (`kill` of the process group 514 is one). The
/// answer of a filter reaches the handler with the signal, so the filter says there which of the
/// two it was and what the argument's upper half held ([`first_argument::answer`]).
fn answer(processor: Processor) -> &'static [Instruction] {
    const LOAD: u16 = bpf::LD | bpf::W | bpf::ABS;
    const IMMEDIATE: u16 = bpf::LD | bpf::IMM;
    const EQUAL: u16 = bpf::JMP | bpf::JEQ | bpf::K;
    const FIRST_LOW: u32 = 16;
    const FIRST_HIGH: u32 = 20;
    const ARM64: [Instruction; ANSWER_LEN] = [
        Instruction::statement(LOAD, FIRST_LOW),
        Instruction::jump(EQUAL, first_argument::TAKEN[0], 1, 0),
        Instruction::jump(EQUAL, first_argument::TAKEN[1], 3, 10),
        Instruction::statement(IMMEDIATE, TRAP | 1),
        Instruction::statement(bpf::MISC | bpf::TAX, 0),
        // On to the upper half, whatever the accumulator holds.
        Instruction::jump(EQUAL, 0, 2, 2),
        Instruction::statement(IMMEDIATE, TRAP | 2),
        Instruction::statement(bpf::MISC | bpf::TAX, 0),
        Instruction::statement(LOAD, FIRST_HIGH),
        Instruction::statement(bpf::ALU | bpf::AND | bpf::K, first_argument::HIGH),
        Instruction::statement(bpf::ALU | bpf::LSH | bpf::K, 1),
        Instruction::statement(bpf::ALU | bpf::ADD | bpf::X, 0),
        Instruction::jump(EQUAL, 0, 1, 1),
        Instruction::statement(IMMEDIATE, TRAP),
        Instruction::statement(bpf::ST, ANSWER),
    ];
    match processor {
        Processor::X86_64 => &[],
        Processor::Arm64 => &ARM64,
    }
}

/// How many instructions [`answer`] has at most.
const ANSWER_LEN: usize = 15;

/// The end of a filter for a call that does not pass: SIGSYS, with what [`answer`] found.
fn trap(processor: Processor) -> &'static [Instruction] {
    const X86_64: [Instruction; 1] = [Instruction::statement(bpf::RET | bpf::K, TRAP)];
    const ARM64: [Instruction; TRAP_LEN] = [
        Instruction::statement(bpf::LD | bpf::MEM, ANSWER),
        Instruction::statement(bpf::RET | bpf::A, 0),
    ];
    match processor {
        Processor::X86_64 => &X86_64,
        Processor::Arm64 => &ARM64,
    }
}

/// How many instructions [`trap`] has at most.
const TRAP_LEN: usize = 2;

/// What `seccomp_data` holds, by its place.
const NR: u32 = 0;
const ARCH: u32 = 4;
const IP_LOW: u32 = 8;
const IP_HIGH: u32 = 12;

fn argument_low(argument: usize) -> u32 {
    16 + 8 * argument as u32
}

fn argument_high(argument: usize) -> u32 {
    argument_low(argument) + 4
}

/// The bit of x86-64's calls numbered for x32, which the guest's kernel has none of.
const X32: u32 = 0x4000_0000;

/// A place in a program being written, which jumps name before it is known.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Label(usize);

enum Op {
    Plain(Instruction),
    /// A conditional jump to two labels.
    Jump {
        code: u16,
        k: u32,
        yes: Label,
        no: Label,
    },
    Here(Label),
}

/// A program written with labels, then laid out with the jumps' distances.
#[derive(Default)]
struct Writer {
    ops: Vec<Op>,
    labels: usize,
}

impl Writer {
    fn label(&mut self) -> Label {
        self.labels += 1;
        Label(self.labels)
    }

    fn put(&mut self, instruction: Instruction) {
        self.ops.push(Op::Plain(instruction));
    }

    fn put_all(&mut self, instructions: &[Instruction]) {
        for instruction in instructions {
            self.put(*instruction);
        }
    }

    fn load(&mut self, offset: u32) {
        self.put(Instruction::statement(bpf::LD | bpf::W | bpf::ABS, offset));
    }

    fn and(&mut self, mask: u32) {
        self.put(Instruction::statement(bpf::ALU | bpf::AND | bpf::K, mask));
    }

    fn ret(&mut self, verdict: u32) {
        self.put(Instruction::statement(bpf::RET | bpf::K, verdict));
    }

    fn jump(&mut self, op: u16, k: u32, yes: Label, no: Label) {
        self.ops.push(Op::Jump {
            code: bpf::JMP | op | bpf::K,
            k,
            yes,
            no,
        });
    }

    fn here(&mut self, label: Label) {
        self.ops.push(Op::Here(label));
    }

    /// The program, or an error when a jump reaches further than an instruction can say.
    fn finish(self) -> Result<Vec<Instruction>> {
        let mut places = vec![usize::MAX; self.labels + 1];
        let mut at = 0;
        for op in &self.ops {
            match op {
                Op::Here(label) => places[label.0] = at,
                _ => at += 1,
            }
        }
        let mut program = Vec::with_capacity(at);
        for op in self.ops {
            match op {
                Op::Plain(instruction) => program.push(instruction),
                Op::Jump { code, k, yes, no } => {
                    let next = program.len() + 1;
                    let distance = |label: Label| {
                        places[label.0]
                            .checked_sub(next)
                            .and_then(|distance| u8::try_from(distance).ok())
                            .ok_or_else(|| Error::other("a filter's jump reaches too far"))
                    };
                    program.push(Instruction::jump(code, k, distance(yes)?, distance(no)?));
                }
                Op::Here(_) => {}
            }
        }
        Ok(program)
    }
}

/// Lets a call made from the host process's own code through: from its pages, `host`. The filter
/// sees the address after the call's instruction, which is in the pages or just past them.
fn allow_host_code(writer: &mut Writer, host: &Range<u64>) {
    let allow = writer.label();
    let guest = writer.label();
    let below_end = writer.label();
    at_least(writer, host.start.saturating_add(1), below_end, guest);
    writer.here(below_end);
    at_least(writer, host.end.saturating_add(1), guest, allow);
    writer.here(allow);
    writer.ret(VERDICT_ALLOW);
    writer.here(guest);
}

/// On to `yes` when the address of the call is `value` or above, to `no` when not.
fn at_least(writer: &mut Writer, value: u64, yes: Label, no: Label) {
    let (high, low) = ((value >> 32) as u32, value as u32);
    writer.load(IP_HIGH);
    if low == 0 {
        writer.jump(bpf::JGE, high, yes, no);
    } else {
        let same = writer.label();
        let low_word = writer.label();
        writer.jump(bpf::JGT, high, yes, same);
        writer.here(same);
        writer.jump(bpf::JEQ, high, low_word, no);
        writer.here(low_word);
        writer.load(IP_LOW);
        writer.jump(bpf::JGE, low, yes, no);
    }
}

/// Checks the architecture: a call of another processor's kind goes to the guest's kernel's host
/// code, which reports it as the fault it would be there.
fn check_arch(writer: &mut Writer, processor: Processor) {
    let native = writer.label();
    let other = writer.label();
    writer.load(ARCH);
    writer.jump(bpf::JEQ, arch_word(processor), native, other);
    writer.here(other);
    writer.ret(TRAP);
    writer.here(native);
}

/// One test: on to `pass` when it holds, to `fail` when not.
fn test(writer: &mut Writer, test: &Test, pass: Label, fail: Label) {
    match test {
        Test::In {
            argument,
            mask,
            values,
        } => {
            writer.load(argument_low(*argument));
            if *mask != u32::MAX {
                writer.and(*mask);
            }
            for value in values {
                let next = writer.label();
                writer.jump(bpf::JEQ, *value, pass, next);
                writer.here(next);
            }
            // None of them: both ways lead to `fail`.
            writer.jump(bpf::JEQ, 0, fail, fail);
        }
        Test::Is { argument, value } => {
            let high = writer.label();
            writer.load(argument_low(*argument));
            writer.jump(bpf::JEQ, *value as u32, high, fail);
            writer.here(high);
            writer.load(argument_high(*argument));
            writer.jump(bpf::JEQ, (*value >> 32) as u32, pass, fail);
        }
        Test::IsNot { argument, value } => {
            let high = writer.label();
            writer.load(argument_low(*argument));
            writer.jump(bpf::JEQ, *value as u32, high, pass);
            writer.here(high);
            writer.load(argument_high(*argument));
            writer.jump(bpf::JEQ, (*value >> 32) as u32, fail, pass);
        }
    }
}

/// Ends with `answer` when one of the lists of tests `when` holds whole, and goes on after it when
/// none does.
fn when_holds(writer: &mut Writer, when: &[Vec<Test>], answer: &[Instruction]) {
    for tests in when {
        let holds = writer.label();
        let alternative = writer.label();
        for (index, one) in tests.iter().enumerate() {
            let pass = if index + 1 == tests.len() {
                holds
            } else {
                writer.label()
            };
            test(writer, one, pass, alternative);
            if pass != holds {
                writer.here(pass);
            }
        }
        writer.here(holds);
        writer.put_all(answer);
        writer.here(alternative);
    }
}

/// The first filter of every thread of a guest process on `processor`: the list's calls that the
/// host's kernel carries out whatever their descriptors are, with none of the program's memory, and
/// every call made from the host process's own pages `host`, run; every other call raises SIGSYS.
pub fn filter(list: &List, processor: Processor, host: &Range<u64>) -> Result<Vec<Instruction>> {
    let mut writer = Writer::default();
    check_arch(&mut writer, processor);
    allow_host_code(&mut writer, host);
    writer.put_all(answer(processor));
    writer.load(NR);
    if processor == Processor::X86_64 {
        let x32 = writer.label();
        let native = writer.label();
        writer.jump(bpf::JSET, X32, x32, native);
        writer.here(x32);
        writer.put_all(trap(processor));
        writer.here(native);
    }
    for entry in list.entries() {
        let (Route::Host, Some(number)) = (entry.route, entry.numbers[processor.column()]) else {
            // A call that passes by its descriptor is the host process's own code's to decide.
            continue;
        };
        if entry.memory.iter().any(Vec::is_empty) {
            // The host process's own code makes it each time.
            continue;
        }
        let body = writer.label();
        let next = writer.label();
        writer.jump(bpf::JEQ, number, body, next);
        writer.here(body);
        // Those that use memory first: the host process's own code makes them.
        when_holds(&mut writer, &entry.memory, trap(processor));
        if entry.when.is_empty() {
            writer.ret(VERDICT_ALLOW);
        } else {
            let allow = Instruction::statement(bpf::RET | bpf::K, VERDICT_ALLOW);
            when_holds(&mut writer, &entry.when, &[allow]);
            writer.put_all(trap(processor));
        }
        writer.here(next);
        // Every entry starts with the call's number in the accumulator: a body that loaded an
        // argument ended in a return.
    }
    writer.put_all(trap(processor));
    writer.finish()
}

/// The most instructions a filter of [`narrowing`] has: the check of the host's code, what works
/// the answer out, the load of the call's number, a jump and the answer for each call it may
/// name, the checks of those that name a time, and the last answer.
pub const NARROWING_MOST: usize = 2 * AT_LEAST_MOST
    + 2
    + ANSWER_LEN
    + (1 + TRAP_LEN) * NARROWED_CALLS
    + MONOTONIC_MOST
    + TRAP_LEN;

/// Room for the checks of the calls that name a time on the monotonic clock.
const MONOTONIC_MOST: usize = 64;

/// The most instructions [`at_least`] writes.
const AT_LEAST_MOST: usize = 5;

/// How many calls a [`Narrowed`] may name.
const NARROWED_CALLS: usize = NARROWED_WORDS * 64;

/// A program written into memory its caller gives, with the jumps' distances worked out as it
/// goes: what a signal handler writes, since it takes nothing from the program's allocator.
struct Fixed<'a> {
    into: &'a mut [Instruction; NARROWING_MOST],
    len: usize,
}

impl Fixed<'_> {
    fn put(&mut self, instruction: Instruction) {
        self.into[self.len] = instruction;
        self.len += 1;
    }

    fn put_all(&mut self, instructions: &[Instruction]) {
        for instruction in instructions {
            self.put(*instruction);
        }
    }

    /// A conditional jump to the instructions at `yes` and `no`, which come after it.
    fn jump(&mut self, op: u16, k: u32, yes: usize, no: usize) {
        let next = self.len + 1;
        let distance = |to: usize| (to - next) as u8;
        self.put(Instruction::jump(
            bpf::JMP | op | bpf::K,
            k,
            distance(yes),
            distance(no),
        ));
    }

    /// As the function [`test`] writes it: on to the instruction after it when `one` holds, to
    /// the one at `fail` when not.
    fn test(&mut self, one: &Test, fail: usize) {
        let pass = self.len + test_len(one);
        let load = |offset| Instruction::statement(bpf::LD | bpf::W | bpf::ABS, offset);
        match one {
            Test::In {
                argument,
                mask,
                values,
            } => {
                self.put(load(argument_low(*argument)));
                if *mask != u32::MAX {
                    let and = bpf::ALU | bpf::AND | bpf::K;
                    self.put(Instruction::statement(and, *mask));
                }
                for (index, value) in values.iter().enumerate() {
                    let last = index + 1 == values.len();
                    let no = if last { fail } else { self.len + 1 };
                    self.jump(bpf::JEQ, *value, pass, no);
                }
            }
            Test::Is { argument, value } => {
                self.put(load(argument_low(*argument)));
                self.jump(bpf::JEQ, *value as u32, self.len + 1, fail);
                self.put(load(argument_high(*argument)));
                self.jump(bpf::JEQ, (*value >> 32) as u32, pass, fail);
            }
            Test::IsNot { argument, value } => {
                self.put(load(argument_low(*argument)));
                self.jump(bpf::JEQ, *value as u32, self.len + 1, pass);
                self.put(load(argument_high(*argument)));
                self.jump(bpf::JEQ, (*value >> 32) as u32, fail, pass);
            }
        }
    }

    /// The call of number `number` raises SIGSYS when one of the lists of tests `when` holds
    /// whole, and runs otherwise. The number is in the accumulator before, and still is for any
    /// other call after.
    fn trap_when(&mut self, number: u32, when: &[Vec<Test>], trap: &[Instruction]) {
        let tests_len = |tests: &[Test]| tests.iter().map(test_len).sum::<usize>() + trap.len();
        let len = when.iter().map(|tests| tests_len(tests)).sum::<usize>() + 1;
        let body = self.len + 1;
        self.jump(bpf::JEQ, number, body, body + len);
        for tests in when {
            let next = self.len + tests_len(tests);
            for one in tests {
                self.test(one, next);
            }
            self.put_all(trap);
        }
        self.put(Instruction::statement(bpf::RET | bpf::K, VERDICT_ALLOW));
    }

    /// As [`at_least`] writes it, with `yes` and `no` where the instructions it goes on to are.
    fn at_least(&mut self, value: u64, yes: usize, no: usize) {
        let (high, low) = ((value >> 32) as u32, value as u32);
        self.put(Instruction::statement(bpf::LD | bpf::W | bpf::ABS, IP_HIGH));
        if low == 0 {
            self.jump(bpf::JGE, high, yes, no);
        } else {
            let same = self.len + 1;
            self.jump(bpf::JGT, high, yes, same);
            let low_word = self.len + 1;
            self.jump(bpf::JEQ, high, low_word, no);
            self.put(Instruction::statement(bpf::LD | bpf::W | bpf::ABS, IP_LOW));
            self.jump(bpf::JGE, low, yes, no);
        }
    }
}

/// How many instructions [`Fixed::test`] writes for `one`.
fn test_len(one: &Test) -> usize {
    match one {
        Test::In { mask, values, .. } => 1 + usize::from(*mask != u32::MAX) + values.len(),
        Test::Is { .. } | Test::IsNot { .. } => 4,
    }
}

/// How many instructions [`at_least`] writes for `value`.
fn at_least_len(value: u64) -> usize {
    if value as u32 == 0 {
        2
    } else {
        AT_LEAST_MOST
    }
}

/// The filter a thread gets on top of its first one when calls the list passes must reach the
/// guest's kernel on that thread: those `narrowed` names raise SIGSYS, and on a thread with a
/// monotonic clock of its own ([`Narrowed::add_monotonic`]) those that name a time on it, unless
/// the host process's own code makes them. It is written into `into`, and is the start of it.
///
/// The trap writes it from its signal handler, so nothing here takes memory from the program's
/// allocator.
pub fn narrowing<'a>(
    list: &List,
    processor: Processor,
    host: &Range<u64>,
    narrowed: &Narrowed,
    into: &'a mut [Instruction; NARROWING_MOST],
) -> &'a [Instruction] {
    let mut program = Fixed { into, len: 0 };
    // As [`allow_host_code`] writes it.
    let (start, end) = (host.start.saturating_add(1), host.end.saturating_add(1));
    let below_end = at_least_len(start);
    let allow = below_end + at_least_len(end);
    let guest = allow + 1;
    program.at_least(start, below_end, guest);
    program.at_least(end, guest, allow);
    program.put(Instruction::statement(bpf::RET | bpf::K, VERDICT_ALLOW));
    program.put_all(answer(processor));
    program.put(Instruction::statement(bpf::LD | bpf::W | bpf::ABS, NR));
    let trap = trap(processor);
    if narrowed.is_all() {
        program.put_all(trap);
    } else {
        // A list names each number once, and a narrowing no more than it has room for.
        for number in narrowed.of_list(list, processor).take(NARROWED_CALLS) {
            let here = program.len + 1;
            program.jump(bpf::JEQ, number, here, here + trap.len());
            program.put_all(trap);
        }
        for entry in (list.entries().iter()).filter(|_| narrowed.monotonic()) {
            if let (Some(number), false) = (
                entry.numbers[processor.column()],
                entry.monotonic.is_empty(),
            ) {
                program.trap_when(number, &entry.monotonic, trap);
            }
        }
        program.put(Instruction::statement(bpf::RET | bpf::K, VERDICT_ALLOW));
    }
    let Fixed { into, len } = program;
    &into[..len]
}

/// Whether the host opened `file` for no more than a passed descriptor with `rights` may do.
///
/// Only a file with contents, a regular one, is looked at. The filter cannot see the rights, so the
/// open file itself must hold to them: one that the guest may only read, or only add to at its end,
/// is not passed when the host has it open for writing.
pub fn opened_within(file: &File, rights: u8) -> Result<bool> {
    if !file.metadata()?.is_file() {
        return Ok(true);
    }
    // SAFETY: plain values; the descriptor is open for as long as `file`.
    let flags = unsafe { libc::fcntl(file.as_raw_fd(), libc::F_GETFL) };
    if flags < 0 {
        return Err(Error::last_os_error());
    }
    let mode = flags & libc::O_ACCMODE;
    let reads = mode == libc::O_RDONLY || mode == libc::O_RDWR;
    let writes = mode == libc::O_WRONLY || mode == libc::O_RDWR;
    Ok((!reads || rights & (READ | READ_AT) != 0) && (!writes || rights & (WRITE | WRITE_AT) != 0))
}

/// Gives the calling thread `program` as one more seccomp filter, and with `all_threads` every
/// other thread of the process too. The thread may not gain privileges from then on, which a
/// guest process never asks of the host.
pub fn install(program: &[Instruction], all_threads: bool) -> Result<()> {
    match install_now(program, all_threads) {
        Ok(()) => Ok(()),
        Err(Refused::TooLong) => Err(Error::other("the filter is too long")),
        Err(Refused::Thread(id)) => Err(Error::other(format!(
            "thread {id} of the process could not take the filter"
        ))),
        Err(Refused::Host(number)) => Err(Error::from_raw_os_error(number)),
    }
}

/// Why a thread did not take a filter ([`install_now`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refused {
    /// The filter has more instructions than one may.
    TooLong,
    /// With every thread, the thread of this id could not take it.
    Thread(i64),
    /// The host's kernel refused it with this error number.
    Host(i32),
}

impl Refused {
    /// The error number a call that asked for the filter returns.
    pub fn number(self) -> i32 {
        match self {
            Refused::Host(number) => number,
            Refused::TooLong | Refused::Thread(_) => libc::EINVAL,
        }
    }
}

/// As [`install`], taking nothing from the program's allocator, so that a signal handler may
/// call it.
pub fn install_now(program: &[Instruction], all_threads: bool) -> std::result::Result<(), Refused> {
    #[repr(C)]
    struct Program {
        len: u16,
        filter: *const Instruction,
    }
    let len = u16::try_from(program.len()).map_err(|_| Refused::TooLong)?;
    let program = Program {
        len,
        filter: program.as_ptr(),
    };
    let last = || {
        Refused::Host(
            Error::last_os_error()
                .raw_os_error()
                .unwrap_or(libc::EINVAL),
        )
    };
    // SAFETY: plain values; the call changes nothing but this thread's flags.
    if unsafe { libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) } != 0 {
        return Err(last());
    }
    let flags = if all_threads {
        libc::SECCOMP_FILTER_FLAG_TSYNC
    } else {
        0
    };
    // SAFETY: `program` points at `len` instructions, which the host's kernel copies before the
    // call returns.
    let done = unsafe {
        libc::syscall(
            libc::SYS_seccomp,
            libc::SECCOMP_SET_MODE_FILTER,
            flags,
            std::ptr::from_ref(&program),
        )
    };
    match done {
        0 => Ok(()),
        // With TSYNC, a thread that could not take the filter: its id.
        id if id > 0 => Err(Refused::Thread(id)),
        _ => Err(last()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fr49_a_file_open_for_more_than_its_rights_is_not_within_them() {
        let place = std::env::temp_dir().join(format!("dsx-opened-{}", std::process::id()));
        let open = |read: bool, write: bool| {
            (File::options().read(read).write(write))
                .create(write)
                .truncate(false)
                .open(&place)
                .unwrap()
        };
        let both = open(true, true);
        let (reads, writes) = (open(true, false), open(false, true));
        std::fs::remove_file(&place).unwrap();
        let within = |file: &File, rights| opened_within(file, rights).unwrap();
        assert!(within(&both, READ_AT | WRITE_AT));
        // Such as one the guest opened to add to its end, or whose size its limits hold.
        assert!(!within(&both, READ_AT));
        assert!(!within(&both, WRITE_AT));
        assert!(within(&reads, READ_AT));
        assert!(!within(&reads, 0));
        assert!(within(&writes, WRITE_AT));
        assert!(!within(&writes, READ_AT));
        // What has no contents to read or change is not looked at.
        assert!(within(&File::open("/dev/null").unwrap(), 0));
    }

    /// What the filter answers a call `number` made with the address `ip` after its instruction,
    /// arguments all 0.
    fn run(program: &[Instruction], processor: Processor, number: u32, ip: u64) -> u32 {
        run_with(program, processor, number, ip, &[0; 6])
    }

    /// As [`run`], with the call's arguments: a plain run of the few instructions the filters
    /// here are made of.
    fn run_with(
        program: &[Instruction],
        processor: Processor,
        number: u32,
        ip: u64,
        arguments: &[u64; 6],
    ) -> u32 {
        let mut data = [0u32; 16];
        for (index, argument) in arguments.iter().enumerate() {
            data[(argument_low(index) / 4) as usize] = *argument as u32;
            data[(argument_high(index) / 4) as usize] = (*argument >> 32) as u32;
        }
        data[(NR / 4) as usize] = number;
        data[(ARCH / 4) as usize] = arch_word(processor);
        data[(IP_LOW / 4) as usize] = ip as u32;
        data[(IP_HIGH / 4) as usize] = (ip >> 32) as u32;
        let (mut a, mut x, mut at) = (0u32, 0u32, 0usize);
        let mut memory = [None; 16];
        loop {
            let instruction = program[at];
            at += 1;
            match instruction.code & 0x07 {
                bpf::LD => {
                    a = match instruction.code & 0xe0 {
                        bpf::ABS => data[(instruction.k / 4) as usize],
                        bpf::IMM => instruction.k,
                        bpf::MEM => memory[instruction.k as usize].expect("written before"),
                        other => panic!("no such load here: {other:#x}"),
                    }
                }
                bpf::ST => memory[instruction.k as usize] = Some(a),
                bpf::MISC => {
                    assert_eq!(instruction.code & 0xf8, bpf::TAX);
                    x = a;
                }
                bpf::ALU => {
                    let with = if instruction.code & bpf::X != 0 {
                        x
                    } else {
                        instruction.k
                    };
                    a = match instruction.code & 0xf0 {
                        bpf::AND => a & with,
                        bpf::ADD => a + with,
                        bpf::LSH => a << with,
                        other => panic!("no such sum here: {other:#x}"),
                    };
                }
                bpf::JMP => {
                    let taken = match instruction.code & 0xf0 {
                        bpf::JEQ => a == instruction.k,
                        bpf::JGT => a > instruction.k,
                        bpf::JGE => a >= instruction.k,
                        bpf::JSET => a & instruction.k != 0,
                        other => panic!("no such jump here: {other:#x}"),
                    };
                    at += usize::from(if taken {
                        instruction.jt
                    } else {
                        instruction.jf
                    });
                }
                bpf::RET if instruction.code & bpf::A != 0 => return a,
                bpf::RET => return instruction.k,
                other => panic!("no such instruction here: {other:#x}"),
            }
        }
    }

    /// The host's pages of the process the tests below ask about, and an address of the guest's.
    const HOST: Range<u64> = 0x7f12_3456_7000..0x7f12_3466_7000;
    const GUEST: u64 = 0x1000_0000;

    /// The calls the host may carry out for a guest thread at all, whatever their arguments: those
    /// of the list but ioctl(), whose commands no filter can tell for each descriptor, and the few
    /// the handler of a call needs to come back from it, to wait and to end.
    fn fixed(processor: Processor) -> Vec<u32> {
        let ioctl = [16, 29][processor.column()];
        let listed = List::first();
        let mut numbers: Vec<u32> = (listed.entries().iter())
            .filter_map(|entry| entry.numbers[processor.column()])
            .filter(|&number| number != ioctl)
            .collect();
        numbers.extend(match processor {
            // rt_sigprocmask, rt_sigreturn, exit, sigaltstack, arch_prctl, exit_group, seccomp
            Processor::X86_64 => &[14, 15, 60, 131, 158, 231, 317][..],
            // exit, exit_group, sigaltstack, rt_sigprocmask, rt_sigreturn, seccomp
            Processor::Arm64 => &[93, 94, 132, 135, 139, 277][..],
        });
        numbers
    }

    /// Arguments that calls differ by: none, a descriptor of the guest's, small numbers, and each
    /// with something in the upper half of the argument, which the calls that take a whole number
    /// do not look at.
    fn arguments() -> Vec<[u64; 6]> {
        let mut all = Vec::new();
        for first in [0, 3, 1 << 32, 1 << 32 | 3, u64::MAX] {
            for second in [0, 1, 128, 9 | 128, 1 << 32 | 128, 1 << 32] {
                for last in [0, 1 << 32, u64::MAX] {
                    all.push([first, second, 0, last, 0, last]);
                }
            }
        }
        all
    }

    #[test]
    fn fr49_a_guest_threads_filter_answers_from_the_number_and_the_arguments_alone() {
        for processor in [Processor::X86_64, Processor::Arm64] {
            let program = filter(&List::first(), processor, &HOST).unwrap();
            let mut by_address = Vec::new();
            for number in 0..600 {
                let differs = arguments().iter().any(|arguments| {
                    let from = |ip| run_with(&program, processor, number, ip, arguments);
                    let guest = from(GUEST);
                    [HOST.start + 4, HOST.start + 0x1234, HOST.end]
                        .iter()
                        .any(|&ip| from(ip) != guest)
                });
                if differs {
                    by_address.push(number);
                }
            }
            assert!(
                by_address.is_empty(),
                "{processor:?}: who makes them decides for {} calls: {by_address:?}",
                by_address.len()
            );
        }
    }

    #[test]
    fn fr49_a_guest_threads_filter_refuses_every_call_outside_the_fixed_list() {
        for processor in [Processor::X86_64, Processor::Arm64] {
            let program = filter(&List::first(), processor, &HOST).unwrap();
            let fixed = fixed(processor);
            let ran: Vec<u32> = (0..600)
                .chain([X32, X32 | 1, u32::MAX])
                .filter(|number| !fixed.contains(number))
                .filter(|&number| {
                    arguments().iter().any(|arguments| {
                        [GUEST, HOST.start + 4, HOST.end].iter().any(|&ip| {
                            let answer = run_with(&program, processor, number, ip, arguments);
                            answer & 0xffff_0000 != TRAP
                        })
                    })
                })
                .collect();
            assert!(
                ran.is_empty(),
                "{processor:?}: {} calls run that are not on the fixed list: {ran:?}",
                ran.len()
            );
        }
    }

    #[test]
    fn fr49_a_guest_threads_filter_refuses_a_descriptor_of_the_processs_own() {
        let own_from = super::super::DESCRIPTORS;
        for processor in [Processor::X86_64, Processor::Arm64] {
            let list = List::first();
            let program = filter(&list, processor, &HOST).unwrap();
            for entry in list.entries() {
                let (Route::Descriptor { .. }, Some(number)) =
                    (entry.route, entry.numbers[processor.column()])
                else {
                    continue;
                };
                for own in [own_from, own_from + 7, u64::from(u32::MAX)] {
                    // The host's kernel looks at the lower half of a descriptor alone.
                    for descriptor in [own, own | 1 << 32, own | u64::from(u32::MAX) << 32] {
                        for ip in [GUEST, HOST.start + 4] {
                            let arguments = [descriptor, 0, 0, 0, 0, 0];
                            let answer = run_with(&program, processor, number, ip, &arguments);
                            assert_eq!(
                                answer & 0xffff_0000,
                                TRAP,
                                "{processor:?}: {} on descriptor {descriptor:#x} from {ip:#x}",
                                entry.name
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn fr49_only_a_call_from_the_host_pages_runs_whatever_it_is() {
        let host = 0x7f12_3456_7000..0x7f12_3466_7000;
        let program = filter(&List::first(), Processor::X86_64, &host).unwrap();
        let getpid = 39;
        // From the host's pages, the address after the call's instruction is in them or just
        // past their end.
        for ip in [host.start + 2, host.start + 0x1234, host.end] {
            assert_eq!(run(&program, Processor::X86_64, getpid, ip), VERDICT_ALLOW);
        }
        // From anywhere else, even right beside them, the guest's kernel gets it.
        for ip in [
            host.start,
            host.start - 0x1000,
            host.end + 1,
            host.end + 0x1000,
            0x1000_0000,
            0x7ff0_0000_0000,
        ] {
            assert_eq!(
                run(&program, Processor::X86_64, getpid, ip),
                TRAP,
                "{ip:#x}"
            );
        }
    }

    #[test]
    fn fr49_an_arm64_filter_says_the_first_argument_the_hosts_kernel_writes_over() {
        let host = 0x7f12_3456_7000..0x7f12_3466_7000;
        let guest = 0x1000_0000;
        let arm = Processor::Arm64;
        let list = List::first();
        let first = filter(&list, arm, &host).unwrap();
        let mut room = [Instruction::statement(0, 0); NARROWING_MOST];
        let all = Narrowed::from_words([0; NARROWED_WORDS], true);
        let narrowed = narrowing(&list, arm, &host, &all, &mut room).to_vec();
        let kill = 129;
        let mapped = 0xffff_ffff_fdfe_u64;
        for program in [&first[..], &narrowed[..]] {
            for argument in [
                0,
                1,
                -514i32 as u32 as u64,
                -514i64 as u64,
                -516i32 as u32 as u64,
                -516i64 as u64,
                0x7f_ffff_fdfe,
                0xaaaa_ffff_fdfc,
                mapped,
                mapped - 2,
            ] {
                let answer = run_with(program, arm, kill, guest, &[argument, 0, 0, 0, 0, 0]);
                assert_eq!(answer & 0xffff_0000, TRAP);
                let seen = if first_argument::TAKEN.contains(&(argument as u32)) {
                    // What the host's kernel leaves in x0.
                    -4i64 as u64
                } else {
                    argument
                };
                let found = first_argument::of((answer & 0xffff) as u16, seen, |at| at == argument);
                assert_eq!(found, argument, "{argument:#x}");
            }
            assert_eq!(run(program, arm, kill, host.start + 4), VERDICT_ALLOW);
        }
    }

    #[test]
    fn fr49_host_pages_on_a_four_gib_line_are_found_as_well() {
        // Pages whose ends have 0 in their low word: the high word alone decides.
        let host = 0x7f00_0000_0000..0x7f01_0000_0000;
        let program = filter(&List::first(), Processor::X86_64, &host).unwrap();
        assert_eq!(
            run(&program, Processor::X86_64, 39, host.start + 2),
            VERDICT_ALLOW
        );
        assert_eq!(
            run(&program, Processor::X86_64, 39, host.end),
            VERDICT_ALLOW
        );
        assert_eq!(run(&program, Processor::X86_64, 39, host.end + 2), TRAP);
        assert_eq!(run(&program, Processor::X86_64, 39, host.start - 2), TRAP);
    }

    #[test]
    fn fr49_in_a_time_namespace_only_the_calls_that_name_a_time_trap() {
        let host = 0x7f12_3456_7000..0x7f12_3466_7000;
        let guest = 0x1000_0000;
        let list = List::first();
        let mut narrowed = Narrowed::NONE;
        narrowed.add_monotonic();
        // A pointer whose low word alone is 0 is one all the same.
        let (time, high) = (0x7fff_1234_5678, 0x5_0000_0000);
        for processor in [Processor::X86_64, Processor::Arm64] {
            let (futex, gettime) = match processor {
                Processor::X86_64 => (202, 228),
                Processor::Arm64 => (98, 113),
            };
            let mut room = [Instruction::statement(0, 0); NARROWING_MOST];
            let program = narrowing(&list, processor, &host, &narrowed, &mut room);
            for (number, arguments, answer) in [
                // FUTEX_WAIT_BITSET until a monotonic time, private or not.
                (futex, [1, 9, 0, time, 0, 0], TRAP),
                (futex, [1, 9 | 128, 0, high, 0, 0], TRAP),
                // For ever, until a time of the wall clock, and for so long.
                (futex, [1, 9, 0, 0, 0, 0], VERDICT_ALLOW),
                (futex, [1, 9 | 256, 0, time, 0, 0], VERDICT_ALLOW),
                (futex, [1, 0, 0, time, 0, 0], VERDICT_ALLOW),
                // A wake, and a requeue, whose count is where a time would be.
                (futex, [1, 1, 1, time, 0, 0], VERDICT_ALLOW),
                (futex, [1, 4, 1, 1, 0, 0], VERDICT_ALLOW),
                (gettime, [1, time, 0, 0, 0, 0], TRAP),
                (gettime, [6, time, 0, 0, 0, 0], TRAP),
                (gettime, [0, time, 0, 0, 0, 0], VERDICT_ALLOW),
            ] {
                let got = run_with(program, processor, number, guest, &arguments);
                assert_eq!(got, answer, "{processor:?}: call {number} {arguments:?}");
                let got = run_with(program, processor, number, host.start + 2, &arguments);
                assert_eq!(got, VERDICT_ALLOW, "the host's own call {number}");
            }
        }
    }

    #[test]
    fn fr49_a_passed_call_that_uses_memory_is_left_to_the_host_code() {
        let host = 0x7f12_3456_7000..0x7f12_3466_7000;
        let guest = 0x1000_0000;
        let list = List::first();
        for processor in [Processor::X86_64, Processor::Arm64] {
            let (futex, gettime, getrandom, yields) = match processor {
                Processor::X86_64 => (202, 228, 318, 24),
                Processor::Arm64 => (98, 113, 278, 124),
            };
            let program = filter(&list, processor, &host).unwrap();
            for (number, arguments, answer) in [
                // Wakes and a move without a look at the word: only the queue.
                (futex, [1, 1 | 128, 1, 0, 0, 0], VERDICT_ALLOW),
                (futex, [1, 3 | 128, 1, 1, 0, 0], VERDICT_ALLOW),
                (futex, [1, 10 | 128, 1, 0, 0, 1], VERDICT_ALLOW),
                // The same of a futex the guest's kernel has.
                (futex, [1, 1, 1, 0, 0, 0], TRAP),
                // Waits, and the calls that read or change a word.
                (futex, [1, 128, 0, 0, 0, 0], TRAP),
                (futex, [1, 9 | 128 | 256, 0, 0, 0, 1], TRAP),
                (futex, [1, 4 | 128, 1, 1, 0, 0], TRAP),
                (futex, [1, 5 | 128, 1, 1, 0, 0], TRAP),
                (gettime, [1, 2, 0, 0, 0, 0], TRAP),
                (getrandom, [1, 2, 0, 0, 0, 0], TRAP),
                (yields, [0; 6], VERDICT_ALLOW),
            ] {
                let got = run_with(&program, processor, number, guest, &arguments);
                assert_eq!(got, answer, "{processor:?}: call {number} {arguments:?}");
            }
        }
    }

    #[test]
    fn fr49_a_narrowing_traps_the_narrowed_calls_of_the_guest_and_no_other() {
        let host = 0x7f12_3456_7000..0x7f12_3466_7000;
        let guest = 0x1000_0000;
        let (read, write) = (0, 1);
        let mut words = [0u64; NARROWED_WORDS];
        words[0] = 1 << write;
        let mut room = [Instruction::statement(0, 0); NARROWING_MOST];
        let narrowed = Narrowed::from_words(words, false);
        let program = narrowing(
            &List::first(),
            Processor::X86_64,
            &host,
            &narrowed,
            &mut room,
        );
        assert_eq!(run(program, Processor::X86_64, write, guest), TRAP);
        assert_eq!(run(program, Processor::X86_64, read, guest), VERDICT_ALLOW);
        assert_eq!(
            run(program, Processor::X86_64, write, host.start + 2),
            VERDICT_ALLOW
        );
        let all = Narrowed::from_words([0; NARROWED_WORDS], true);
        let program = narrowing(&List::first(), Processor::X86_64, &host, &all, &mut room);
        assert_eq!(run(program, Processor::X86_64, read, guest), TRAP);
        assert_eq!(
            run(program, Processor::X86_64, read, host.end),
            VERDICT_ALLOW
        );
    }
}
