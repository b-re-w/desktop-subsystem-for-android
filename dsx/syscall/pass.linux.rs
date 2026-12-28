//! The seccomp filters of a guest process on Linux, made from the list of calls that pass.
//!
//! Every thread of a guest process has the first filter ([`filter`]) from before the guest's
//! first instruction on. It answers from the call's number and its arguments, and from nothing
//! else: the guest's code runs in the same addresses as the process's own host code, may jump
//! into it with any registers and may write whatever that code reads, so where a call comes from
//! says nothing about who asked for it. What a thread may have the host's kernel do is therefore a
//! fixed list, whoever asks:
//!
//! - what the guest's code calls and the host's kernel carries out at once, with none of the
//!   program's memory ([`Route::Host`]);
//! - with a mark in the upper half of an argument that the host's kernel does not look at
//!   ([`marked`]), what the handler of SIGSYS makes: the calls of the list, on no descriptor that the
//!   process has for itself, the requests of graphics devices ([`GRAPHICS`]), and the few calls
//!   that a handler needs to wait, to come back and to end ([`own_calls`]).
//!
//! Everything else raises SIGSYS, whatever its arguments are.
//!
//! The mark is no secret and guards nothing. It tells a call that the handler looked at from one
//! that the guest's code makes in its own name, which has to reach the handler to be looked at. Code
//! that forges it has a listed call run that the guest's kernel would have refused or seen: a
//! read or a write that its own seccomp filter forbids, or that a lease, a freeze or a limit of the
//! guest's holds back, on a descriptor it was passed, and a request of a graphics device that
//! Android's own policy denies the app. For those the guest's kernel is no boundary against a
//! hostile program. What holds is the host's kernel, by how the descriptor was opened: a file is
//! passed only when it is open for no more than the guest may do ([`opened_within`]), and of a
//! graphics device only its render node ([`may_be_given`]).
//!
//! A thread whose guest program adds a seccomp filter of its own, or that a debugger follows, or
//! that is in a time namespace, gets one more ([`narrowing`]), which raises SIGSYS for the calls of
//! the guest's code that must reach the guest's kernel on that thread after all. The host's kernel
//! runs every filter a thread has, and SIGSYS wins over letting a call run.
//!
//! The host's kernel translates a filter each time a thread takes one, which costs a new thread more
//! the longer it is. A thread begins with those of the thread that makes it, for nothing. So the first
//! filter comes in two parts ([`Filters`]): the thread that makes the guest's threads takes the long
//! one, which lets it make the few calls that it is there for ([`MAKERS`]), and a new thread adds the
//! short one, which decides those few as the whole filter does. Together they answer as it does.

use super::{
    arch_word, bpf, first_argument, Entry, Instruction, List, Narrowed, Processor, Route, Test,
    IOCTL, NARROWED_WORDS, READ, READ_AT, VERDICT_ALLOW, WRITE, WRITE_AT,
};
use std::fs::File;
use std::io::{Error, Result};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{FileTypeExt, MetadataExt};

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

/// What the first filter ends with where a call does not pass, once for all of them: they go there. A call
/// that passes is not kept waiting for an answer that nobody reads. Nothing where [`End::Trap`] is the whole
/// answer.
fn trap_worked_out(processor: Processor) -> impl Iterator<Item = Instruction> {
    let work = answer(processor).split_last().map(|(_store, work)| work);
    let give = work.map(|_| Instruction::statement(bpf::RET | bpf::A, 0));
    work.into_iter().flatten().copied().chain(give)
}

/// What `seccomp_data` holds, by its place.
const NR: u32 = 0;
pub(crate) const CALL_NUMBER: u32 = NR;
const ARCH: u32 = 4;

/// What a call of the handler's has in the upper half of an argument that the host's kernel takes
/// 32 bits of or none ([`marked`]). A pointer or a sign never looks like it.
const MARK: u32 = 0x5d5a_d5a5;

/// The argument that a call by a descriptor is marked in: the descriptor, an `int`.
const MARKED_DESCRIPTOR: usize = 0;
/// The argument that any other call is marked in. None of the calls here has a sixth but futex(),
/// whose own is 32 bits.
const MARKED_LAST: usize = 5;

/// `arguments` as the handler of SIGSYS makes the call `number` with them, on a descriptor
/// (`by_descriptor`) or not.
pub fn marked(by_descriptor: bool, mut arguments: [u64; 6]) -> [u64; 6] {
    let at = if by_descriptor {
        MARKED_DESCRIPTOR
    } else {
        MARKED_LAST
    };
    arguments[at] = arguments[at] & u64::from(u32::MAX) | u64::from(MARK) << 32;
    arguments
}

/// The last argument of a marked call that has fewer than six.
pub const MARKED: u64 = (MARK as u64) << 32;

/// The type of a graphics device's requests (`DRM_IOCTL_BASE`), whose drivers number their own.
const DRM: u32 = b'd' as u32;

/// The requests of a graphics device that only the holder of a screen has a use for, by number: a
/// range each. The host's kernel refuses them on a render node, which is all a guest process has.
const SCREEN_REQUESTS: [(u32, u32); 4] = [
    // GEM_FLINK and GEM_OPEN: a buffer by a name that every program can guess.
    (0x0a, 0x0b),
    // AUTH_MAGIC.
    (0x11, 0x11),
    // SET_MASTER and DROP_MASTER.
    (0x1e, 0x1f),
    // The modes of a screen, up to the first request of a shared object.
    (0xa0, 0xbe),
];

/// The other requests that a passed file of graphics takes, whole: those of a shared buffer
/// (`linux/dma-buf.h`: SYNC, SET_NAME twice, EXPORT_SYNC_FILE, IMPORT_SYNC_FILE) and of a fence
/// (`linux/sync_file.h`: MERGE, FILE_INFO, SET_DEADLINE). Other drivers use the same letters.
const GRAPHICS: [u32; 8] = [
    0x4008_6200,
    0x4004_6201,
    0x4008_6201,
    0xc008_6202,
    0x4008_6203,
    0xc030_3e03,
    0xc038_3e04,
    0x4010_3e05,
];

/// What a marked call of [`own_calls`] may be: any, or one whose arguments are of these.
type Limits = &'static [(usize, &'static [u32])];

/// The calls that the handler of SIGSYS makes for itself and for the kernel and that the list does
/// not name, by number.
///
/// - rt_sigprocmask(), rt_sigreturn() and sigaltstack(): it begins and ends.
/// - arch_prctl() on x86-64: FS and GS, where the processor has no instruction for them.
/// - exit() and exit_group().
/// - seccomp(): one more filter for this thread alone. It can only take away. With a listener the kernel's
///   process hears of the thread's calls that hand over ([`crate::hand`]); one the guest's code makes for itself
///   lets no call run that the filters before it refuse.
/// - futex_waitv(), futex_wake(), futex_wait() and futex_requeue(): the guest's kernel has the
///   thread make the program's own call on a futex that is private to the process.
/// - prctl() on ARM64: whether the host's kernel takes this thread's tagged addresses.
/// - getrusage() of this thread alone: how the host shares out what it ran ([`crate::channel`]).
/// - gettid(): a process that cannot go on says which of its threads it was.
fn own_calls(processor: Processor) -> &'static [(u32, Limits)] {
    const FILTER: Limits = &[(0, &[1]), (1, &[0, 8])];
    const OF_THREAD: Limits = &[(0, &[libc::RUSAGE_THREAD as u32])];
    const X86_64: [(u32, Limits); 13] = [
        (14, &[]),
        (15, &[]),
        (60, &[]),
        (98, OF_THREAD),
        (131, &[]),
        (158, &[(0, &[0x1001, 0x1002, 0x1003, 0x1004])]),
        (186, &[]),
        (231, &[]),
        (317, FILTER),
        (449, &[]),
        (454, &[]),
        (455, &[]),
        (456, &[]),
    ];
    const ARM64: [(u32, Limits); 13] = [
        (93, &[]),
        (94, &[]),
        (132, &[]),
        (135, &[]),
        (139, &[]),
        (165, OF_THREAD),
        (167, &[(0, &[55]), (1, &[0, 1])]),
        (178, &[]),
        (277, FILTER),
        (449, &[]),
        (454, &[]),
        (455, &[]),
        (456, &[]),
    ];
    match processor {
        Processor::X86_64 => &X86_64,
        Processor::Arm64 => &ARM64,
    }
}

/// What the handler has futex() do that the guest's code may not: to wait on and to wake the shared
/// word of a channel ([`crate::channel`]), and what the guest's kernel has the thread do with a
/// futex of the program's own.
const FUTEX_MARKED: &[u32] = &[
    0, 1, 128, 129, 131, 132, 133, 134, 135, 136, 137, 138, 139, 140, 141,
];

fn argument_low(argument: usize) -> u32 {
    16 + 8 * argument as u32
}

pub(crate) fn argument_word(argument: usize) -> u32 {
    argument_high(argument)
}

fn argument_high(argument: usize) -> u32 {
    argument_low(argument) + 4
}

/// The bit of x86-64's calls numbered for x32, which the guest's kernel has none of.
const X32: u32 = 0x4000_0000;

/// A place in a program being written, which jumps name before it is known.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Label(usize);

/// An answer of a filter, which ends it.
#[derive(Clone, Copy, PartialEq, Eq)]
enum End {
    Allow,
    /// SIGSYS: at once, or by way of [`trap_worked_out`] where this processor has one.
    Trap(Processor),
}

impl End {
    fn instructions(self) -> &'static [Instruction] {
        const ALLOW: [Instruction; 1] = [Instruction::statement(bpf::RET | bpf::K, VERDICT_ALLOW)];
        // How far it goes is known once the program is laid out.
        const GOES: [Instruction; 1] = [Instruction::statement(GO, 0)];
        match self {
            End::Allow => &ALLOW,
            End::Trap(Processor::X86_64) => trap(Processor::X86_64),
            End::Trap(Processor::Arm64) => &GOES,
        }
    }
}

/// Goes on so many instructions further down, however many.
const GO: u16 = bpf::JMP | bpf::JA | bpf::K;

enum Op {
    Plain(Instruction),
    End(End),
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

    fn load(&mut self, offset: u32) {
        self.put(Instruction::statement(bpf::LD | bpf::W | bpf::ABS, offset));
    }

    fn and(&mut self, mask: u32) {
        self.put(Instruction::statement(bpf::ALU | bpf::AND | bpf::K, mask));
    }

    fn end(&mut self, end: End) {
        self.ops.push(Op::End(end));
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

    /// Where each label is, by its number, and how long the program is.
    fn places(&self) -> (Vec<usize>, usize) {
        let mut places = vec![usize::MAX; self.labels + 1];
        let mut at = 0;
        for op in &self.ops {
            match op {
                Op::Here(label) => places[label.0] = at,
                Op::End(end) => at += end.instructions().len(),
                Op::Plain(_) | Op::Jump { .. } => at += 1,
            }
        }
        (places, at)
    }

    /// Leaves out each answer that only jumps lead to and that they reach as well further on, and has
    /// them go there.
    fn share_ends(&mut self) {
        let (places, _) = self.places();
        // The first jump to each label, which has the longest way. What is left out only brings two
        // places closer to each other.
        let mut from = vec![usize::MAX; self.labels + 1];
        let mut at = 0;
        for op in &self.ops {
            match op {
                Op::Here(_) => {}
                Op::End(end) => at += end.instructions().len(),
                Op::Plain(_) => at += 1,
                Op::Jump { yes, no, .. } => {
                    at += 1;
                    for label in [yes, no] {
                        from[label.0] = from[label.0].min(at);
                    }
                }
            }
        }
        let mut goes: Vec<usize> = (0..=self.labels).collect();
        // The nearest one further on of each answer, by the label it has.
        let mut kept: Vec<(End, usize)> = Vec::new();
        let mut left_out = Vec::new();
        for index in (0..self.ops.len()).rev() {
            let Op::End(end) = self.ops[index] else {
                continue;
            };
            let labels: Vec<usize> = (self.ops[..index].iter().rev())
                .map_while(|op| match op {
                    Op::Here(label) => Some(label.0),
                    _ => None,
                })
                .collect();
            let Some(&own) = labels.first() else {
                continue;
            };
            let before = self.ops[..index - labels.len()].last();
            let jumped_to = matches!(before, Some(Op::Jump { .. } | Op::End(_)));
            let first = labels.iter().map(|label| from[*label]).min();
            let first = first.unwrap_or(usize::MAX);
            let next = kept.iter_mut().find(|(other, _)| *other == end);
            match next {
                Some((_, there))
                    if jumped_to
                        && places[*there].saturating_sub(first) <= usize::from(u8::MAX) =>
                {
                    for label in labels {
                        goes[label] = *there;
                    }
                    from[*there] = from[*there].min(first);
                    left_out.push(index);
                }
                Some((_, there)) => *there = own,
                None => kept.push((end, own)),
            }
        }
        for index in left_out {
            self.ops.remove(index);
        }
        for op in &mut self.ops {
            if let Op::Jump { yes, no, .. } = op {
                (yes.0, no.0) = (goes[yes.0], goes[no.0]);
            }
        }
    }

    /// The program, or an error when a jump reaches further than an instruction can say.
    fn finish(mut self) -> Result<Vec<Instruction>> {
        self.share_ends();
        let (places, len) = self.places();
        let mut program = Vec::with_capacity(len);
        let mut traps = None;
        for op in self.ops {
            match op {
                Op::Plain(instruction) => program.push(instruction),
                Op::End(end) => {
                    for instruction in end.instructions() {
                        let mut instruction = *instruction;
                        if let (GO, End::Trap(processor)) = (instruction.code, end) {
                            instruction.k = (len - program.len() - 1) as u32;
                            traps = Some(processor);
                        }
                        program.push(instruction);
                    }
                }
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
        program.extend(traps.into_iter().flat_map(trap_worked_out));
        Ok(program)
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
    writer.put(Instruction::statement(bpf::RET | bpf::K, TRAP));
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
            for (index, value) in values.iter().enumerate() {
                if index + 1 == values.len() {
                    writer.jump(bpf::JEQ, *value, pass, fail);
                } else {
                    let next = writer.label();
                    writer.jump(bpf::JEQ, *value, pass, next);
                    writer.here(next);
                }
            }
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

/// Ends with `end` when one of the lists of tests `when` holds whole, and goes on after it when
/// none does.
fn when_holds(writer: &mut Writer, when: &[Vec<Test>], end: End) {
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
        writer.end(end);
        writer.here(alternative);
    }
}

/// On to `yes` when the upper half of `argument` holds the mark, to `no` when not.
fn is_marked(writer: &mut Writer, argument: usize, yes: Label, no: Label) {
    writer.load(argument_high(argument));
    writer.jump(bpf::JEQ, MARK, yes, no);
}

/// The calls of the thread that makes the guest's threads, by their numbers on each processor, which
/// it makes for the kernel's process and without a mark: mmap(), clone(), recvmsg(), dup3(), close(),
/// close_range(), prctl(), getpid() and write().
const MAKERS: [[u32; 2]; 9] = [
    [9, 222],
    [56, 220],
    [47, 212],
    [292, 24],
    [3, 57],
    [436, 436],
    [157, 167],
    [39, 172],
    [1, 64],
];

/// What of the first filter is written.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Part {
    Whole,
    /// All but what it says of [`MAKERS`], which run.
    Maker,
    /// What it says of [`MAKERS`] alone. Any other call runs.
    Thread,
}

/// The first filter ([`filter`]) in two parts, which refuse together what it refuses.
pub struct Filters {
    /// For the thread that makes the guest's threads, before it makes any.
    pub maker: Vec<Instruction>,
    /// For each thread that it makes, before that runs anything else.
    pub thread: Vec<Instruction>,
}

/// As [`filter`], in two parts.
pub fn filters(list: &List, processor: Processor, named_from: u32) -> Result<Filters> {
    Ok(Filters {
        maker: part(list, processor, named_from, Part::Maker)?,
        thread: part(list, processor, named_from, Part::Thread)?,
    })
}

/// The first filter of every thread of a guest process on `processor`. No call that it lets run names
/// a descriptor below `named_from`, where those are that the process has for itself. The bell that the
/// thread rings ([`crate::Channel::rings`]) is at that number or behind it. See the module.
pub fn filter(list: &List, processor: Processor, named_from: u32) -> Result<Vec<Instruction>> {
    part(list, processor, named_from, Part::Whole)
}

fn part(list: &List, processor: Processor, named_from: u32, of: Part) -> Result<Vec<Instruction>> {
    let mut writer = Writer::default();
    // The maker's part refuses the calls of another kind, whatever a thread's own says of them.
    let kinds = of != Part::Thread;
    if kinds {
        check_arch(&mut writer, processor);
    }
    writer.load(NR);
    if kinds && processor == Processor::X86_64 {
        let x32 = writer.label();
        let native = writer.label();
        writer.jump(bpf::JSET, X32, x32, native);
        writer.here(x32);
        writer.end(End::Trap(processor));
        writer.here(native);
    }
    let mut bodies: Vec<(Body, Label)> = Vec::new();
    let mut calls: Vec<(u32, Label)> = Vec::new();
    let listed = (list.entries().iter())
        .filter_map(|entry| Some((entry.numbers[processor.column()]?, Body::of(entry))));
    let own = own_calls(processor).iter();
    let makers = MAKERS.map(|numbers| numbers[processor.column()]);
    for (number, body) in listed.chain(own.map(|(number, limits)| (*number, Body::own(limits)))) {
        let here = match of {
            Part::Whole => true,
            Part::Maker => !makers.contains(&number),
            Part::Thread => makers.contains(&number),
        };
        if !here {
            continue;
        }
        let known = bodies.iter().find(|(other, _)| *other == body);
        let label = known.map(|(_, label)| *label).unwrap_or_else(|| {
            let label = writer.label();
            bodies.push((body, label));
            label
        });
        calls.push((number, label));
    }
    let (refused, runs) = (writer.label(), writer.label());
    let none = match of {
        Part::Whole => refused,
        Part::Maker => {
            calls.extend(makers.map(|number| (number, runs)));
            refused
        }
        Part::Thread => {
            for number in makers {
                if calls.iter().all(|(known, _)| *known != number) {
                    calls.push((number, refused));
                }
            }
            runs
        }
    };
    calls.sort_unstable_by_key(|(number, _)| *number);
    find(&mut writer, &calls, none);
    writer.here(refused);
    writer.end(End::Trap(processor));
    if of != Part::Whole {
        writer.here(runs);
        writer.end(End::Allow);
    }
    for (body, label) in &bodies {
        writer.here(*label);
        body.put(&mut writer, processor, named_from);
    }
    writer.finish()
}

/// On to the label of the call whose number is in the accumulator, or to `none`. `calls` is in the
/// order of the numbers, and is halved until few are left: the host's kernel goes through a filter for
/// every number there is when a thread takes it.
fn find(writer: &mut Writer, calls: &[(u32, Label)], none: Label) {
    const FEW: usize = 3;
    if calls.len() > FEW {
        let (lower, upper) = calls.split_at(calls.len() / 2);
        let (below, above) = (writer.label(), writer.label());
        writer.jump(bpf::JGE, upper[0].0, above, below);
        writer.here(below);
        find(writer, lower, none);
        writer.here(above);
        return find(writer, upper, none);
    }
    for (index, (number, body)) in calls.iter().enumerate() {
        if index + 1 == calls.len() {
            writer.jump(bpf::JEQ, *number, *body, none);
        } else {
            let next = writer.label();
            writer.jump(bpf::JEQ, *number, *body, next);
            writer.here(next);
        }
    }
}

/// What a filter does with a call it knows, once for all the calls that are alike: each instruction
/// costs every thread that takes the filter.
#[derive(PartialEq, Eq)]
enum Body<'a> {
    /// By a descriptor, once the handler makes it.
    Descriptor {
        graphics: bool,
        when: &'a [Vec<Test>],
    },
    /// Any other call. The handler may make it once `ours` holds, whatever it is with `None`; the
    /// guest's code, with `theirs`, once its first tests hold and its second, those of a call that uses
    /// memory, do not.
    Other {
        ours: Option<Vec<Vec<Test>>>,
        theirs: Option<[&'a [Vec<Test>]; 2]>,
    },
}

impl<'a> Body<'a> {
    fn of(entry: &'a Entry) -> Self {
        if let Route::Descriptor { right, .. } = entry.route {
            return Body::Descriptor {
                graphics: right == IOCTL,
                when: &entry.when,
            };
        }
        let ours = match entry.name.as_str() {
            "futex" => Some(vec![vec![Test::In {
                argument: 1,
                mask: 0xff,
                values: FUTEX_MARKED.to_vec(),
            }]]),
            // A barrier's other commands, those that register the process among them, are the guest's
            // kernel's to hear of, and it has the thread make each one: what there is no such command
            // for, the host's kernel says.
            "membarrier" => None,
            // Pages go from the process's own memory, which its code may write as well. The handler has
            // that done for the guest's kernel, when it takes them from the program.
            "madvise" => {
                let mut when = entry.when.clone();
                when.push(vec![Test::In {
                    argument: 2,
                    mask: u32::MAX,
                    values: vec![libc::MADV_DONTNEED as u32],
                }]);
                Some(when)
            }
            // What this thread ran, beside the clocks that the guest's code may ask too.
            "clock_gettime" => {
                let mut when = entry.when.clone();
                when.push(vec![Test::In {
                    argument: 0,
                    mask: u32::MAX,
                    values: vec![libc::CLOCK_THREAD_CPUTIME_ID as u32],
                }]);
                Some(when)
            }
            _ if entry.when.is_empty() => None,
            _ => Some(entry.when.clone()),
        };
        // Those that use memory go to the handler, which makes them.
        let uses_memory = entry.memory.iter().any(Vec::is_empty);
        Body::Other {
            ours,
            theirs: (!uses_memory).then_some([&entry.when, &entry.memory]),
        }
    }

    /// Of a call that only the handler makes, within `limits`.
    fn own(limits: Limits) -> Self {
        let one = |(argument, values): &(usize, &[u32])| Test::In {
            argument: *argument,
            mask: u32::MAX,
            values: values.to_vec(),
        };
        Body::Other {
            ours: (!limits.is_empty()).then(|| vec![limits.iter().map(one).collect()]),
            theirs: None,
        }
    }

    /// Writes it. Every way through it ends in a return.
    fn put(&self, writer: &mut Writer, processor: Processor, named_from: u32) {
        let (ours, theirs) = (writer.label(), writer.label());
        match self {
            Body::Descriptor { graphics, when } => {
                // Which descriptors were passed is in the process's table, which only the handler
                // can read: a call of the guest's code goes there.
                is_marked(writer, MARKED_DESCRIPTOR, ours, theirs);
                writer.here(ours);
                let may_name = writer.label();
                writer.load(argument_low(MARKED_DESCRIPTOR));
                writer.jump(bpf::JGE, named_from, may_name, theirs);
                writer.here(may_name);
                if *graphics {
                    allow_graphics(writer, theirs);
                } else if when.is_empty() {
                    writer.end(End::Allow);
                } else {
                    when_holds(writer, when, End::Allow);
                }
                writer.here(theirs);
            }
            Body::Other {
                ours: marked,
                theirs: guests,
            } => {
                is_marked(writer, MARKED_LAST, ours, theirs);
                writer.here(ours);
                match marked {
                    None => writer.end(End::Allow),
                    Some(when) => {
                        when_holds(writer, when, End::Allow);
                        if guests.is_some() {
                            writer.end(End::Trap(processor));
                        }
                    }
                }
                writer.here(theirs);
                if let Some([when, memory]) = guests {
                    when_holds(writer, memory, End::Trap(processor));
                    if when.is_empty() {
                        return writer.end(End::Allow);
                    }
                    when_holds(writer, when, End::Allow);
                }
            }
        }
        writer.end(End::Trap(processor));
    }
}

/// Lets ioctl() run with a request of a graphics device ([`GRAPHICS`]), and goes on to `refused`
/// with any other.
fn allow_graphics(writer: &mut Writer, refused: Label) {
    let allowed = writer.label();
    writer.load(argument_low(1));
    for request in GRAPHICS {
        let next = writer.label();
        writer.jump(bpf::JEQ, request, allowed, next);
        writer.here(next);
    }
    let device = writer.label();
    writer.and(0xff00);
    writer.jump(bpf::JEQ, DRM << 8, device, refused);
    writer.here(device);
    writer.load(argument_low(1));
    writer.and(0xff);
    for (first, last) in SCREEN_REQUESTS {
        let (from, next) = (writer.label(), writer.label());
        writer.jump(bpf::JGE, first, from, next);
        writer.here(from);
        writer.jump(bpf::JGT, last, next, refused);
        writer.here(next);
    }
    writer.here(allowed);
    writer.end(End::Allow);
}

/// The error number of `request` to a device, when no thread's filter lets it run
/// ([`allow_graphics`]): what the host's kernel says of it where a guest process could make it. A
/// render node takes no request of a screen's, and no other file one it does not know. The handler
/// asks before it makes one, since a call that its filter refuses ends the process.
pub(crate) fn refused_request(request: u64) -> Option<i32> {
    // The host's kernel looks at the lower half alone.
    let request = request as u32;
    let number = request & 0xff;
    if GRAPHICS.contains(&request) {
        None
    } else if request & 0xff00 != DRM << 8 {
        Some(libc::ENOTTY)
    } else {
        (SCREEN_REQUESTS.iter())
            .any(|(first, last)| (*first..=*last).contains(&number))
            .then_some(libc::EACCES)
    }
}

/// The most instructions a filter of [`narrowing`] has: the look for the mark, what works the
/// answer out, the load of the call's number, a jump and the answer for each call it may
/// name, the checks of those that name a time, and the last answer.
pub const NARROWING_MOST: usize =
    MARKS_LEN + 1 + ANSWER_LEN + (1 + TRAP_LEN) * NARROWED_CALLS + MONOTONIC_MOST + TRAP_LEN;

/// Room for the checks of the calls that name a time on the monotonic clock.
const MONOTONIC_MOST: usize = 64;

/// How many instructions let a marked call through.
const MARKS_LEN: usize = 5;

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
}

/// How many instructions [`Fixed::test`] writes for `one`.
fn test_len(one: &Test) -> usize {
    match one {
        Test::In { mask, values, .. } => 1 + usize::from(*mask != u32::MAX) + values.len(),
        Test::Is { .. } | Test::IsNot { .. } => 4,
    }
}

/// The filter a thread gets on top of its first one when calls the list passes must reach the
/// guest's kernel on that thread: those `narrowed` names raise SIGSYS, and on a thread with a
/// monotonic clock of its own ([`Narrowed::add_monotonic`]) those that name a time on it. A call that
/// the handler makes ([`marked`]) is left to the first filter, since the handler knows what is
/// narrowed, and the guest's kernel has the thread make calls that it carried out itself. The filter
/// is written into `into`, and is the start of it.
///
/// The trap writes it from its signal handler, so nothing here takes memory from the program's
/// allocator.
pub fn narrowing<'a>(
    list: &List,
    processor: Processor,
    narrowed: &Narrowed,
    into: &'a mut [Instruction; NARROWING_MOST],
) -> &'a [Instruction] {
    let mut program = Fixed { into, len: 0 };
    let load = |offset| Instruction::statement(bpf::LD | bpf::W | bpf::ABS, offset);
    let (allow, guests) = (MARKS_LEN - 1, MARKS_LEN);
    program.put(load(argument_high(MARKED_DESCRIPTOR)));
    program.jump(bpf::JEQ, MARK, allow, 2);
    program.put(load(argument_high(MARKED_LAST)));
    program.jump(bpf::JEQ, MARK, allow, guests);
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

/// Whether the host may give a guest process a descriptor of `file` at all. Of a graphics device only
/// its render node: a card's node sets the modes of the host's screens, and which requests a driver
/// takes no filter can tell.
pub fn may_be_given(file: &File) -> Result<bool> {
    /// Linux's number for graphics devices (`DRM_MAJOR`).
    const DRM_MAJOR: u32 = 226;
    let about = file.metadata()?;
    if !about.file_type().is_char_device() || libc::major(about.rdev()) as u32 != DRM_MAJOR {
        return Ok(true);
    }
    // What the host's kernel calls the device, whatever its file is named and wherever its number
    // lies.
    let minor = libc::minor(about.rdev());
    let device = std::fs::read_link(format!("/sys/dev/char/{DRM_MAJOR}:{minor}"))?;
    Ok((device.file_name()).is_some_and(|name| name.to_string_lossy().starts_with("renderD")))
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

/// As [`install`], taking nothing from the program's allocator.
pub fn install_now(program: &[Instruction], all_threads: bool) -> std::result::Result<(), Refused> {
    let program = Program::new(program)?;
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
    // SAFETY: `program` points at as many instructions as it says, which the host's kernel copies before the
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

/// Gives the calling guest thread `program` as one more filter, from the handler of SIGSYS under the
/// first one ([`filter`]): marked, and with nothing of the C library's or the allocator's. The thread
/// may gain no privileges already, or it would have no filter. 0, or the error's number negated.
pub(crate) fn add(program: &[Instruction]) -> u64 {
    add_as(program, 0)
}

/// [`add`] with seccomp()'s `flags`.
pub(crate) fn add_as(program: &[Instruction], flags: u64) -> u64 {
    let Ok(program) = Program::new(program) else {
        return (-i64::from(libc::EINVAL)) as u64;
    };
    let arguments = [
        u64::from(libc::SECCOMP_SET_MODE_FILTER),
        flags,
        std::ptr::from_ref(&program) as u64,
        0,
        0,
        0,
    ];
    // SAFETY: as in [`install_now`].
    unsafe { crate::own_call::own(libc::SYS_seccomp, arguments) }
}

/// A filter as seccomp() takes it (`struct sock_fprog`).
#[repr(C)]
struct Program {
    len: u16,
    filter: *const Instruction,
}

impl Program {
    fn new(program: &[Instruction]) -> std::result::Result<Self, Refused> {
        Ok(Self {
            len: u16::try_from(program.len()).map_err(|_| Refused::TooLong)?,
            filter: program.as_ptr(),
        })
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

    /// What the filter answers the call `number` made with `arguments` from the address `ip`: a plain
    /// run of the few instructions the filters here are made of.
    fn run_from(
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
        data[2] = ip as u32;
        data[3] = (ip >> 32) as u32;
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
                bpf::JMP if instruction.code == GO => at += instruction.k as usize,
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

    fn run_with(
        program: &[Instruction],
        processor: Processor,
        number: u32,
        arguments: &[u64; 6],
    ) -> u32 {
        run_from(program, processor, number, GUEST, arguments)
    }

    /// Pages of the host's in a guest process, where its handler is, and an address of the guest's.
    const HOST: std::ops::Range<u64> = 0x7f12_3456_7000..0x7f12_3466_7000;
    const GUEST: u64 = 0x1000_0000;
    /// The first descriptor that a call may name.
    const NAMED_FROM: u32 = 16;
    /// One of the guest's.
    const THEIRS: u64 = super::super::DESCRIPTORS + 5;
    const BOTH: [Processor; 2] = [Processor::X86_64, Processor::Arm64];

    fn first(processor: Processor) -> Vec<Instruction> {
        filter(&List::first(), processor, NAMED_FROM).unwrap()
    }

    /// Whether a filter's `answer` raises SIGSYS, whatever it says with it.
    fn trapped(answer: u32) -> bool {
        assert!(answer & 0xffff_0000 == TRAP || answer == VERDICT_ALLOW);
        answer != VERDICT_ALLOW
    }

    /// The calls the host may carry out for a guest thread at all, whatever their arguments: those
    /// of the list, and the few the handler of a call needs to come back from it, to wait and to
    /// end, or that the guest's kernel has the thread itself make.
    fn fixed(processor: Processor) -> Vec<u32> {
        let listed = List::first();
        let mut numbers: Vec<u32> = (listed.entries().iter())
            .filter_map(|entry| entry.numbers[processor.column()])
            .collect();
        numbers.extend(match processor {
            // rt_sigprocmask, rt_sigreturn, exit, getrusage, sigaltstack, arch_prctl, gettid,
            // exit_group, seccomp
            Processor::X86_64 => &[14, 15, 60, 98, 131, 158, 186, 231, 317][..],
            // exit, exit_group, sigaltstack, rt_sigprocmask, rt_sigreturn, getrusage, prctl, gettid,
            // seccomp
            Processor::Arm64 => &[93, 94, 132, 135, 139, 165, 167, 178, 277][..],
        });
        // futex_waitv, futex_wake, futex_wait and futex_requeue, whose numbers every processor
        // shares.
        numbers.extend([449, 454, 455, 456]);
        numbers
    }

    /// Arguments that calls differ by: none, small numbers, a descriptor of the guest's, and each
    /// with something in the upper half of the argument, which the calls that take a whole number
    /// do not look at, the mark among it.
    fn arguments() -> Vec<[u64; 6]> {
        let mut all = Vec::new();
        for first in [
            0,
            1,
            3,
            55,
            0x1002,
            1 << 32,
            1 << 32 | 3,
            MARKED,
            MARKED | 3,
            THEIRS,
            MARKED | THEIRS,
            u64::MAX,
        ] {
            for second in [
                0,
                1,
                128,
                9 | 128,
                1 << 32 | 128,
                1 << 32,
                0xc030_3e03,
                0x6400,
            ] {
                for last in [0, 1 << 32, MARKED, u64::MAX] {
                    all.push([first, second, 0, last, 0, last]);
                }
            }
        }
        all
    }

    #[test]
    fn fr49_a_guest_threads_filter_answers_from_the_number_and_the_arguments_alone() {
        for processor in BOTH {
            let program = first(processor);
            let mut by_address = Vec::new();
            for number in 0..600 {
                let differs = arguments().iter().any(|arguments| {
                    let from = |ip| run_from(&program, processor, number, ip, arguments);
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
        for processor in BOTH {
            let program = first(processor);
            let fixed = fixed(processor);
            let runs = |number: u32| {
                arguments()
                    .iter()
                    .any(|arguments| !trapped(run_with(&program, processor, number, arguments)))
            };
            let ran: Vec<u32> = (0..600)
                .chain([X32, X32 | 1, u32::MAX])
                .filter(|number| !fixed.contains(number))
                .filter(|&number| runs(number))
                .collect();
            assert!(
                ran.is_empty(),
                "{processor:?}: {} calls run that are not on the fixed list: {ran:?}",
                ran.len()
            );
            // Nor is a call on the list that never runs.
            let never: Vec<&u32> = fixed.iter().filter(|&&number| !runs(number)).collect();
            assert!(never.is_empty(), "{processor:?}: {never:?} never run");
        }
    }

    /// A second copy of an answer is there only where a jump does not reach the first, and nothing is
    /// left that no way leads to.
    #[test]
    fn nfr1_the_answers_of_a_filter_that_jumps_reach_are_there_once() {
        for processor in BOTH {
            let Filters { thread, .. } = parts(processor);
            // Every jump of it reaches its end.
            let allows = (thread.iter())
                .filter(|one| (one.code, one.k) == (bpf::RET | bpf::K, VERDICT_ALLOW));
            assert_eq!(allows.count(), 1, "{processor:?}");
            for program in [thread, first(processor), parts(processor).maker] {
                let mut led_to = vec![false; program.len() + 1];
                led_to[0] = true;
                for (at, one) in program.iter().enumerate() {
                    assert!(
                        led_to[at],
                        "{processor:?}: nothing leads to instruction {at}"
                    );
                    match one.code & 0x07 {
                        bpf::RET => {}
                        bpf::JMP if one.code == GO => led_to[at + 1 + one.k as usize] = true,
                        bpf::JMP => {
                            for distance in [one.jt, one.jf] {
                                led_to[at + 1 + usize::from(distance)] = true;
                            }
                        }
                        _ => led_to[at + 1] = true,
                    }
                }
                assert!(
                    !led_to[program.len()],
                    "{processor:?}: it runs past its end"
                );
            }
        }
    }

    /// On ARM64 a call that does not pass has an answer worked out for it. One that passes, which goes through
    /// both parts of the filter three times on its way there and back, has none of that in its way.
    #[test]
    fn nfr1_a_call_that_passes_has_no_answer_worked_out() {
        let arm = Processor::Arm64;
        let end: Vec<Instruction> = trap_worked_out(arm).collect();
        let Filters { maker, thread } = parts(arm);
        for program in [first(arm), maker, thread] {
            let (before, last) = program.split_at(program.len() - end.len());
            assert!(last == end);
            // Nothing before it works anything out, and it is only gone to for a call that does not pass.
            assert!(before.iter().all(|one| one.code & 0x07 != bpf::MISC));
            assert!(last.iter().all(|one| one.k != VERDICT_ALLOW));
            for (at, one) in before.iter().enumerate() {
                match one.code & 0x07 {
                    bpf::JMP if one.code == GO => {
                        assert_eq!(at + 1 + one.k as usize, before.len());
                    }
                    bpf::JMP => {
                        let furthest = at + 1 + usize::from(one.jt.max(one.jf));
                        assert!(furthest < before.len(), "instruction {at}");
                    }
                    _ => {}
                }
            }
        }
        assert_eq!(trap_worked_out(Processor::X86_64).count(), 0);
    }

    /// Every guest thread takes its filter as it starts, and each instruction costs it: the host's
    /// kernel translates them all, and goes through them for every number a call can have.
    #[test]
    fn nfr1_a_guest_threads_filter_is_short() {
        for processor in BOTH {
            let whole = first(processor).len();
            let Filters { maker, thread } = parts(processor);
            let lens = [whole, maker.len(), thread.len()];
            println!("{processor:?}: {lens:?} instructions, whole and in two parts");
            assert!(
                whole <= 260 && maker.len() <= 260,
                "{processor:?}: {lens:?}"
            );
            assert!(thread.len() <= 50, "{processor:?}: {lens:?}");
        }
    }

    fn parts(processor: Processor) -> Filters {
        filters(&List::first(), processor, NAMED_FROM).unwrap()
    }

    /// The host's kernel runs a thread's own filter first, then the one it began with, and goes by the
    /// answer that allows least: of two that are alike, the first.
    #[test]
    fn fr49_the_two_parts_of_a_guest_threads_filter_answer_as_the_whole() {
        for processor in BOTH {
            let (whole, Filters { maker, thread }) = (first(processor), parts(processor));
            let named_from = u64::from(NAMED_FROM);
            let own = [named_from - 1, named_from].map(|fd| [MARKED | fd, 0, 0, 0, 0, 0]);
            let every: Vec<_> = arguments().into_iter().chain(own).collect();
            for number in (0..600).chain([X32, X32 | 1, X32 | 9, u32::MAX]) {
                for arguments in &every {
                    let answers = |program| run_with(program, processor, number, arguments);
                    let both = match answers(&thread) {
                        VERDICT_ALLOW => answers(&maker),
                        refused => refused,
                    };
                    assert_eq!(
                        both,
                        answers(&whole),
                        "{processor:?}: {number} {arguments:x?}"
                    );
                }
            }
        }
    }

    /// The thread that makes the guest's threads makes its own few calls beside those of theirs, and is
    /// refused every other.
    #[test]
    fn fr49_who_makes_a_guest_thread_may_do_little_more_than_it() {
        for processor in BOTH {
            let maker = parts(processor).maker;
            let makers = MAKERS.map(|numbers| numbers[processor.column()]);
            let mut fixed = fixed(processor);
            fixed.extend(makers);
            for number in 0..600 {
                let runs = (arguments().iter())
                    .any(|arguments| !trapped(run_with(&maker, processor, number, arguments)));
                assert_eq!(runs, fixed.contains(&number), "{processor:?}: {number}");
            }
            let unmarked = [3, 0, 0, 0, 0, 0];
            for number in makers {
                assert!(!trapped(run_with(&maker, processor, number, &unmarked)));
            }
        }
    }

    /// What a mapping is, and who may write it, is what keeps the host's own pages the host's.
    #[test]
    fn fr49_no_guest_thread_changes_a_mapping() {
        for processor in BOTH {
            let program = first(processor);
            // mmap, mprotect, munmap, brk, mremap, shmat, remap_file_pages, pkey_mprotect,
            // process_vm_writev, and madvise, by what it is told to do.
            let (mapping, madvise): (&[u32], u32) = match processor {
                Processor::X86_64 => (&[9, 10, 11, 12, 25, 30, 216, 329, 311], 28),
                Processor::Arm64 => (&[222, 226, 215, 214, 216, 196, 234, 288, 271], 233),
            };
            for arguments in arguments() {
                for &number in mapping {
                    let answer = run_with(&program, processor, number, &arguments);
                    assert!(trapped(answer), "{processor:?}: {number} {arguments:?}");
                }
            }
            for advice in 0..128 {
                for last in [0, MARKED] {
                    let arguments = [HOST.start, 4096, advice, 0, 0, last];
                    let answer = run_with(&program, processor, madvise, &arguments);
                    // Where the pages will be read, and when they are backed by large ones. What is in
                    // them goes for the handler alone, and the mapping stays then too.
                    let harmless = [0, 1, 2, 3, 20, 21].contains(&advice)
                        || (advice, last) == (libc::MADV_DONTNEED as u64, MARKED);
                    assert_eq!(!trapped(answer), harmless, "madvise {advice}");
                }
            }
        }
    }

    #[test]
    fn fr49_a_guest_threads_filter_refuses_a_descriptor_of_the_processs_own() {
        for processor in BOTH {
            let list = List::first();
            let program = first(processor);
            for entry in list.entries() {
                let (Route::Descriptor { right, .. }, Some(number)) =
                    (entry.route, entry.numbers[processor.column()])
                else {
                    continue;
                };
                // A request that runs on a descriptor of the guest's.
                let second = if right == IOCTL { 0xc008_6202 } else { 0 };
                let answer = |descriptor| {
                    let arguments = [descriptor, second, 0, 0, 0, 0];
                    run_with(&program, processor, number, &arguments)
                };
                let named_from = u64::from(NAMED_FROM);
                for own in 0..named_from {
                    // The host's kernel looks at the lower half of a descriptor alone.
                    for upper in [0, 1 << 32, MARKED, u64::from(u32::MAX) << 32] {
                        assert!(
                            trapped(answer(own | upper)),
                            "{processor:?}: {} on descriptor {own:#x} and {upper:#x}",
                            entry.name
                        );
                    }
                }
                // The guest's go to the handler, and what that found passed runs, as what the kernel
                // has a thread make does.
                for theirs in [named_from, THEIRS, 2 * THEIRS] {
                    assert!(trapped(answer(theirs)), "{}", entry.name);
                    assert!(!trapped(answer(MARKED | theirs)), "{}", entry.name);
                }
            }
        }
    }

    #[test]
    fn fr49_a_guest_threads_filter_lets_only_requests_of_graphics_run() {
        for processor in BOTH {
            let program = first(processor);
            let (ioctl, prctl) = match processor {
                Processor::X86_64 => (16, 157),
                Processor::Arm64 => (29, 167),
            };
            let runs = |descriptor: u64, request: u64| {
                let arguments = [descriptor, request, 0, 0, 0, 0];
                !trapped(run_with(&program, processor, ioctl, &arguments))
            };
            let theirs = MARKED | THEIRS;
            // PRIME_FD_TO_HANDLE, a driver's own first and last, SYNCOBJ_CREATE and _WAIT.
            for drm in [
                0xc00c_642e_u64,
                0xc040_6440,
                0xc040_649f,
                0xc008_64bf,
                0xc028_64c3,
            ] {
                assert!(runs(theirs, drm), "{drm:#x}");
                assert!(!runs(MARKED | 5, drm), "{drm:#x} on the process's own");
                assert!(!runs(THEIRS, drm), "{drm:#x} that nobody looked at");
            }
            for graphics in GRAPHICS {
                assert!(runs(theirs, u64::from(graphics)), "{graphics:#x}");
            }
            for refused in [
                // GEM_FLINK, GEM_OPEN, AUTH_MAGIC, SET_MASTER, DROP_MASTER, MODE_GETRESOURCES,
                // MODE_ATOMIC and the last of the modes.
                0xc008_640a_u64,
                0xc010_640b,
                0x4004_6411,
                0x0000_641e,
                0x0000_641f,
                0xc040_64a0,
                0xc038_64bc,
                0xc008_64be,
                // The neighbours of a shared buffer's and a fence's.
                0x4008_6204,
                0xc008_6201,
                0x0000_6200,
                0xc030_3e02,
                0x4010_3e06,
                // TIOCSTI, FIONBIO, FIONREAD, TIOCLINUX, SIOCGIFCONF, FS_IOC_GETFLAGS, and binder's.
                0x5412,
                0x5421,
                0x541b,
                0x541c,
                0x8912,
                0x8008_6601,
                0xc030_6201,
            ] {
                assert!(!runs(theirs, refused), "{processor:?}: {refused:#x}");
            }
            // The tagged addresses of the calling thread, on or off, and nothing else of prctl().
            for (option, value) in [
                (55, 0),
                (55, 1),
                (55, 2),
                (55, 3),
                (22, 2),
                (38, 1),
                (56, 0),
            ] {
                let arguments = [option, value, 0, 0, 0, MARKED];
                let ran = !trapped(run_with(&program, processor, prctl, &arguments));
                let may = processor == Processor::Arm64 && option == 55 && value < 2;
                assert_eq!(ran, may, "{processor:?}: prctl({option}, {value})");
            }
        }
    }

    /// The handler's own calls, made by the guest's code in its own name, are the guest kernel's.
    #[test]
    fn fr49_a_call_the_handler_needs_runs_only_as_the_handler_makes_it() {
        for processor in BOTH {
            let program = first(processor);
            for (number, limits) in own_calls(processor) {
                let mut arguments = [0; 6];
                for (argument, values) in *limits {
                    arguments[*argument] = u64::from(values[0]);
                }
                assert!(trapped(run_with(&program, processor, *number, &arguments)));
                let ours = marked(false, arguments);
                assert!(!trapped(run_with(&program, processor, *number, &ours)));
                for (argument, _) in *limits {
                    let mut other = ours;
                    other[*argument] = 77;
                    assert!(trapped(run_with(&program, processor, *number, &other)));
                }
            }
            // Every thread's filters at once: the threads that make the process's mappings are
            // among them.
            let seccomp = [317, 277][processor.column()];
            let all_threads = marked(false, [1, 1, 0, 0, 0, 0]);
            assert!(trapped(run_with(
                &program,
                processor,
                seccomp,
                &all_threads
            )));
        }
    }

    /// A call that the guest's kernel has a thread make is made in the handler, where SIGSYS ends the
    /// process: none of them may raise it, whatever the program asked for.
    #[test]
    fn fr49_what_the_guests_kernel_has_a_thread_call_never_ends_the_process() {
        for processor in BOTH {
            let program = first(processor);
            let runs = |number: u32, arguments: [u64; 6]| {
                let ours = marked(false, arguments);
                assert!(
                    !trapped(run_with(&program, processor, number, &ours)),
                    "{processor:?}: {number} {arguments:x?}"
                );
            };
            let of = |x86_64, arm64| [x86_64, arm64][processor.column()];
            let (futex, membarrier) = (of(202, 98), of(324, 283));
            let (clock, getcpu, mincore) = (of(228, 113), of(309, 168), of(27, 232));
            // futex() on a word private to the process, but for the PI ones, with either clock.
            for operation in [0, 1, 3, 4, 5, 9, 10] {
                for clock in [0, 0x100] {
                    runs(futex, [0x1000, operation | 0x80 | clock, 1, 0, 0x2000, 7]);
                }
            }
            for number in [449, 454, 455, 456] {
                runs(number, [0x1000, 1, 1, 0x82, 0, 1]);
            }
            // Every command of a barrier, and what is none.
            for bit in 0..64 {
                runs(membarrier, [1 << bit, 0, 0, 0, 0, 0]);
            }
            for command in [0, 3, 24, u64::from(u32::MAX), u64::MAX] {
                runs(membarrier, [command, 1, 2, 0, 0, 0]);
            }
            for coarse in [5, 6] {
                runs(clock, [coarse, 0x1000, 0, 0, 0, 0]);
            }
            // The handler asks what its thread ran. The guest's code asks its own kernel that.
            const RAN: [u64; 6] = [3, 0x1000, 0, 0, 0, 0];
            runs(clock, RAN);
            assert!(trapped(run_with(&program, processor, clock, &RAN)));
            runs(getcpu, [0x1000, 0x1004, 0, 0, 0, 0]);
            runs(mincore, [0x1000, 0x1000, 0x2000, 0, 0, 0]);
            // Any request on a file that passed runs, or the handler knows that it would not.
            let ioctl = of(16, 29);
            for request in (0..=0xffff_u64)
                .map(|low| 0xc010_0000 | low)
                .chain(GRAPHICS.map(u64::from))
                .flat_map(|request| [request, request | 1 << 32])
            {
                let ours = marked(true, [THEIRS, request, 0x1000, 0, 0, 0]);
                assert_eq!(
                    trapped(run_with(&program, processor, ioctl, &ours)),
                    refused_request(request).is_some(),
                    "{processor:?}: {request:#x}"
                );
            }
        }
    }

    #[test]
    fn fr49_of_the_devices_of_graphics_only_a_render_node_is_given() {
        assert!(may_be_given(&File::open("/dev/null").unwrap()).unwrap());
        let Ok(nodes) = std::fs::read_dir("/dev/dri") else {
            return;
        };
        for node in nodes.flatten() {
            let name = node.file_name().to_string_lossy().into_owned();
            let kind = node.file_type().unwrap();
            // One this user may not open is not looked at.
            let Ok(file) = File::open(node.path()) else {
                continue;
            };
            if kind.is_char_device() {
                assert_eq!(may_be_given(&file).unwrap(), name.starts_with("renderD"));
            }
        }
    }

    /// The calls that have a descriptor's other holders wait: `fcntl` with `F_SETFL` and `ioctl`
    /// with `FIONBIO`, which take `O_NONBLOCK` off, and `setsockopt` with `SO_LINGER`, which has
    /// `close` wait for the other side. The kernel's process holds the sockets of a guest
    /// process's connections too, with one set of flags for both, and connects and closes them on
    /// the guest kernel's processors: a wait there would hold one of those until the host gives up.
    #[test]
    fn nfr5_no_code_of_a_guest_process_has_the_kernel_wait_on_a_shared_descriptor() {
        for processor in BOTH {
            let program = first(processor);
            let (fcntl, ioctl, setsockopt) = match processor {
                Processor::X86_64 => (72, 16, 54),
                Processor::Arm64 => (25, 29, 208),
            };
            let level = libc::SOL_SOCKET as u64;
            for (number, second, third) in [
                (fcntl, libc::F_SETFL as u64, 0),
                (fcntl, libc::F_SETFL as u64, libc::O_RDWR as u64),
                (ioctl, libc::FIONBIO, 0x1000),
                (setsockopt, level, libc::SO_LINGER as u64),
            ] {
                // A word's upper half is not looked at by the host's kernel either.
                for second in [second, second | 1 << 32] {
                    let plain = [3, second, third, 0, 0, 0];
                    for arguments in [plain, marked(false, plain), marked(true, plain)] {
                        for ip in [GUEST, HOST.start + 4] {
                            for number in [number, number | X32] {
                                let got = run_from(&program, processor, number, ip, &arguments);
                                assert!(
                                    trapped(got),
                                    "{processor:?}: call {number} {arguments:x?} from {ip:#x}"
                                );
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn fr49_an_arm64_filter_says_the_first_argument_the_hosts_kernel_writes_over() {
        let arm = Processor::Arm64;
        let list = List::first();
        let first = first(arm);
        let mut room = [Instruction::statement(0, 0); NARROWING_MOST];
        let all = Narrowed::from_words([0; NARROWED_WORDS], true);
        let narrowed = narrowing(&list, arm, &all, &mut room).to_vec();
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
                let answer = run_with(program, arm, kill, &[argument, 0, 0, 0, 0, 0]);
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
        }
    }

    #[test]
    fn fr49_in_a_time_namespace_only_the_calls_that_name_a_time_trap() {
        let list = List::first();
        let mut narrowed = Narrowed::NONE;
        narrowed.add_monotonic();
        // A pointer whose low word alone is 0 is one all the same.
        let (time, high) = (0x7fff_1234_5678, 0x5_0000_0000);
        for processor in BOTH {
            let (futex, gettime) = match processor {
                Processor::X86_64 => (202, 228),
                Processor::Arm64 => (98, 113),
            };
            let mut room = [Instruction::statement(0, 0); NARROWING_MOST];
            let program = narrowing(&list, processor, &narrowed, &mut room);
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
                let got = run_with(program, processor, number, &arguments);
                assert_eq!(got, answer, "{processor:?}: call {number} {arguments:?}");
                let ours = marked(false, arguments);
                let got = run_with(program, processor, number, &ours);
                assert_eq!(got, VERDICT_ALLOW, "the handler's own call {number}");
            }
        }
    }

    #[test]
    fn fr49_a_passed_call_that_uses_memory_is_left_to_the_host_code() {
        for processor in BOTH {
            let (futex, gettime, getrandom, yields) = match processor {
                Processor::X86_64 => (202, 228, 318, 24),
                Processor::Arm64 => (98, 113, 278, 124),
            };
            let program = first(processor);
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
                let got = run_with(&program, processor, number, &arguments);
                assert_eq!(got, answer, "{processor:?}: call {number} {arguments:?}");
                // The handler makes each of them once it looked.
                let ours = marked(false, arguments);
                let got = run_with(&program, processor, number, &ours);
                assert_eq!(got, VERDICT_ALLOW, "{processor:?}: the handler's {number}");
            }
        }
    }

    #[test]
    fn fr49_a_narrowing_traps_the_narrowed_calls_of_the_guest_and_no_other() {
        let x86 = Processor::X86_64;
        let (read, write, yields) = (0, 1, 24);
        let none = [0; 6];
        let mut words = [0u64; NARROWED_WORDS];
        words[0] = 1 << write;
        let mut room = [Instruction::statement(0, 0); NARROWING_MOST];
        let narrowed = Narrowed::from_words(words, false);
        let program = narrowing(&List::first(), x86, &narrowed, &mut room);
        assert_eq!(run_with(program, x86, write, &none), TRAP);
        assert_eq!(run_with(program, x86, read, &none), VERDICT_ALLOW);
        let ours = marked(true, none);
        assert_eq!(run_with(program, x86, write, &ours), VERDICT_ALLOW);
        let all = Narrowed::from_words([0; NARROWED_WORDS], true);
        let program = narrowing(&List::first(), x86, &all, &mut room);
        assert_eq!(run_with(program, x86, read, &none), TRAP);
        assert_eq!(run_with(program, x86, yields, &none), TRAP);
        assert_eq!(
            run_with(program, x86, yields, &marked(false, none)),
            VERDICT_ALLOW
        );
    }
}
