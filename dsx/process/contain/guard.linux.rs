//! What keeps a container on the host's network from the host's own services: two programs of
//! the host's kernel (BPF, of the kind that sees every packet of a control group's sockets)
//! attached to the container's control group before anything runs in it.
//!
//! A packet the host keeps to itself goes over its loopback device: one to 127.0.0.1 or `::1`,
//! and one to any other address of the host's own, which the host routes through that device
//! too, in IPv4 and in IPv6. So the program on the way out drops a packet of the container's
//! that leaves through the loopback device, and the program on the way in drops one that came
//! in through it, or that the host looped back to its own sockets (a copy of a multicast or
//! broadcast datagram one of its programs sent). A connection to or from a service of the
//! host's therefore never forms, and no datagram reaches one, whichever address it is sent to,
//! the guest's kernel or the host's programs. Windows keeps a program of an app container from
//! the host's loopback in both directions in the same way.
//!
//! One service of the host's stays reachable: its resolver (port 53, such as systemd-resolved's
//! stub at 127.0.0.53, or dnsmasq's at 127.0.1.1), which `getaddrinfo` asks for the guest's
//! names, as an app container on Windows still has the host's DNS client.
//!
//! The programs run in the host's kernel on each packet that is sent or received anyway: no
//! packet is copied, held or sent again, and nothing outside the kernel takes part. Attaching
//! them needs the host's administrator (`CAP_NET_ADMIN`); a program inside cannot take them
//! away, as it has no privilege of the host's and no control group of its own to move to.

use std::fs::File;
use std::io::{Error, Result};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::path::Path;

/// `bpf()`'s commands (`BPF_PROG_LOAD`, `BPF_PROG_ATTACH`).
const PROG_LOAD: libc::c_long = 5;
const PROG_ATTACH: libc::c_long = 8;
/// The kind of program that sees each packet of a control group's sockets
/// (`BPF_PROG_TYPE_CGROUP_SKB`).
const CGROUP_SKB: u32 = 8;
/// Where it is attached: on the way in, and on the way out (`BPF_CGROUP_INET_*GRESS`).
const INGRESS: u32 = 0;
const EGRESS: u32 = 1;
/// Another program of the same place keeps running beside this one (`BPF_F_ALLOW_MULTI`).
const ALLOW_MULTI: u32 = 1 << 1;
/// The helper that copies bytes of the packet (`BPF_FUNC_skb_load_bytes`).
const LOAD_BYTES: i32 = 26;

/// What the program says of a packet.
const PASS: i32 = 1;
const DROP: i32 = 0;

/// The places in the packet's description (`struct __sk_buff`) the programs read.
const PKT_TYPE: i16 = 4;
const INGRESS_IFINDEX: i16 = 36;
const IFINDEX: i16 = 40;
/// The loopback device's index, the same in every network namespace (`LOOPBACK_IFINDEX`).
const LOOPBACK: i32 = 1;
/// A packet the host looped back to its own sockets (`PACKET_LOOPBACK`).
const PACKET_LOOPBACK: i32 = 5;
const TCP: i32 = 6;
const UDP: i32 = 17;
/// The port of the host's resolver.
const DNS: i32 = 53;

/// The instructions of a program (`struct bpf_insn`): its operation, its two registers (the
/// destination in the low four bits), an offset and a value.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Instruction {
    pub(super) code: u8,
    pub(super) registers: u8,
    pub(super) offset: i16,
    pub(super) value: i32,
}

/// The operations the programs use (`BPF_*`, each class, operation and source together).
pub(super) mod op {
    pub const LOAD_WORD: u8 = 0x61;
    pub const LOAD_BYTE: u8 = 0x71;
    pub const MOVE: u8 = 0xb7;
    pub const MOVE_REGISTER: u8 = 0xbf;
    pub const ADD: u8 = 0x07;
    pub const AND: u8 = 0x57;
    pub const OR_REGISTER: u8 = 0x4f;
    pub const SHIFT_LEFT: u8 = 0x67;
    pub const SHIFT_RIGHT: u8 = 0x77;
    pub const JUMP: u8 = 0x05;
    pub const JUMP_EQUAL: u8 = 0x15;
    pub const JUMP_NOT_EQUAL: u8 = 0x55;
    pub const CALL: u8 = 0x85;
    pub const EXIT: u8 = 0x95;
}

/// Where a jump goes.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Label {
    Loopback,
    Version4,
    Ports4,
    Version6,
    Ports6,
    Ports,
    Drop,
}

/// A program as it is written: its instructions, and the jumps whose places are known once it
/// is whole.
#[derive(Default)]
struct Writing {
    code: Vec<Instruction>,
    labels: Vec<(Label, usize)>,
    jumps: Vec<(usize, Label)>,
}

impl Writing {
    fn op(&mut self, code: u8, destination: u8, source: u8, offset: i16, value: i32) {
        self.code.push(Instruction {
            code,
            registers: destination | (source << 4),
            offset,
            value,
        });
    }

    fn jump(&mut self, code: u8, register: u8, value: i32, to: Label) {
        self.jumps.push((self.code.len(), to));
        self.op(code, register, 0, 0, value);
    }

    fn here(&mut self, label: Label) {
        self.labels.push((label, self.code.len()));
    }

    fn end(&mut self, verdict: i32) {
        self.op(op::MOVE, 0, 0, 0, verdict);
        self.op(op::EXIT, 0, 0, 0, 0);
    }

    /// Copies `length` bytes of the packet from the place in register 2 onto the stack's last
    /// eight bytes, or drops the packet where it has no such bytes.
    fn bytes(&mut self, length: i32) {
        self.op(op::MOVE_REGISTER, 1, 6, 0, 0);
        self.op(op::MOVE_REGISTER, 3, 10, 0, 0);
        self.op(op::ADD, 3, 0, 0, -8);
        self.op(op::MOVE, 4, 0, 0, length);
        self.op(op::CALL, 0, 0, 0, LOAD_BYTES);
        self.jump(op::JUMP_NOT_EQUAL, 0, 0, Label::Drop);
    }

    fn bytes_at(&mut self, at: i32, length: i32) {
        self.op(op::MOVE, 2, 0, 0, at);
        self.bytes(length);
    }

    fn finish(mut self) -> Vec<Instruction> {
        for (at, to) in self.jumps {
            let target = self
                .labels
                .iter()
                .find(|(label, _)| *label == to)
                .map(|(_, place)| *place)
                .expect("every label a program jumps to is in it");
            self.code[at].offset = (target as isize - at as isize - 1) as i16;
        }
        self.code
    }
}

/// The program for the way out (`outgoing`) or in.
///
/// It passes a packet that does not go over the loopback device; of one that does, it passes
/// only a TCP segment or a UDP datagram whose port at the host's end is 53 (the destination on
/// the way out, the source on the way in), and drops every other.
pub(super) fn program(outgoing: bool) -> Vec<Instruction> {
    let mut it = Writing::default();
    // Register 6 keeps the packet's description, which each call of a helper needs again.
    it.op(op::MOVE_REGISTER, 6, 1, 0, 0);
    if outgoing {
        // The device the packet leaves through.
        it.op(op::LOAD_WORD, 2, 6, IFINDEX, 0);
        it.jump(op::JUMP_EQUAL, 2, LOOPBACK, Label::Loopback);
    } else {
        it.op(op::LOAD_WORD, 2, 6, PKT_TYPE, 0);
        it.jump(op::JUMP_EQUAL, 2, PACKET_LOOPBACK, Label::Drop);
        // The device it came in through, and the one it is at now.
        it.op(op::LOAD_WORD, 2, 6, INGRESS_IFINDEX, 0);
        it.jump(op::JUMP_EQUAL, 2, LOOPBACK, Label::Loopback);
        it.op(op::LOAD_WORD, 2, 6, IFINDEX, 0);
        it.jump(op::JUMP_EQUAL, 2, LOOPBACK, Label::Loopback);
    }
    it.end(PASS);

    it.here(Label::Loopback);
    // The packet starts at its IP header; register 7 keeps its first byte, the version and,
    // in IPv4, the header's length.
    it.bytes_at(0, 1);
    it.op(op::LOAD_BYTE, 7, 10, -8, 0);
    it.op(op::MOVE_REGISTER, 8, 7, 0, 0);
    it.op(op::SHIFT_RIGHT, 8, 0, 0, 4);
    it.jump(op::JUMP_EQUAL, 8, 4, Label::Version4);
    it.jump(op::JUMP_EQUAL, 8, 6, Label::Version6);
    it.jump(op::JUMP, 0, 0, Label::Drop);

    it.here(Label::Version4);
    // Bytes 6 to 9: the fragment's place, and the protocol.
    it.bytes_at(6, 4);
    it.op(op::LOAD_BYTE, 2, 10, -5, 0);
    it.jump(op::JUMP_EQUAL, 2, TCP, Label::Ports4);
    it.jump(op::JUMP_EQUAL, 2, UDP, Label::Ports4);
    it.jump(op::JUMP, 0, 0, Label::Drop);
    it.here(Label::Ports4);
    // A later fragment has no ports.
    it.op(op::LOAD_BYTE, 2, 10, -8, 0);
    it.op(op::AND, 2, 0, 0, 0x1f);
    it.op(op::SHIFT_LEFT, 2, 0, 0, 8);
    it.op(op::LOAD_BYTE, 3, 10, -7, 0);
    it.op(op::OR_REGISTER, 2, 3, 0, 0);
    it.jump(op::JUMP_NOT_EQUAL, 2, 0, Label::Drop);
    // The ports follow the header, whose length is in words.
    it.op(op::MOVE_REGISTER, 2, 7, 0, 0);
    it.op(op::AND, 2, 0, 0, 0x0f);
    it.op(op::SHIFT_LEFT, 2, 0, 0, 2);
    it.jump(op::JUMP, 0, 0, Label::Ports);

    it.here(Label::Version6);
    // Byte 6: the next header. One with options before the ports is dropped.
    it.bytes_at(6, 1);
    it.op(op::LOAD_BYTE, 2, 10, -8, 0);
    it.jump(op::JUMP_EQUAL, 2, TCP, Label::Ports6);
    it.jump(op::JUMP_EQUAL, 2, UDP, Label::Ports6);
    it.jump(op::JUMP, 0, 0, Label::Drop);
    it.here(Label::Ports6);
    it.op(op::MOVE, 2, 0, 0, 40);

    it.here(Label::Ports);
    it.bytes(4);
    // The source port first, then the destination, each in the network's byte order.
    let high = if outgoing { -6 } else { -8 };
    it.op(op::LOAD_BYTE, 2, 10, high, 0);
    it.jump(op::JUMP_NOT_EQUAL, 2, DNS >> 8, Label::Drop);
    it.op(op::LOAD_BYTE, 2, 10, high + 1, 0);
    it.jump(op::JUMP_NOT_EQUAL, 2, DNS & 0xff, Label::Drop);
    it.end(PASS);

    it.here(Label::Drop);
    it.end(DROP);
    it.finish()
}

/// Whether this process may attach the programs: it has the host's privilege over networks
/// (`CAP_NET_ADMIN`) and over BPF (`CAP_BPF`, or `CAP_SYS_ADMIN` before Linux 5.8).
pub(super) fn may_attach() -> bool {
    #[repr(C)]
    struct Header {
        version: u32,
        pid: i32,
    }
    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct Set {
        effective: u32,
        permitted: u32,
        inheritable: u32,
    }
    // The third version of the capabilities' layout, of two words of 32 bits.
    let mut header = Header {
        version: 0x2008_0522,
        pid: 0,
    };
    let mut sets = [Set::default(); 2];
    // SAFETY: the header and two sets, as the third version's layout has them.
    let asked = unsafe {
        libc::syscall(
            libc::SYS_capget,
            std::ptr::from_mut(&mut header),
            sets.as_mut_ptr(),
        )
    };
    if asked != 0 {
        return false;
    }
    let has = |bit: usize| sets[bit / 32].effective & (1 << (bit % 32)) != 0;
    const NET_ADMIN: usize = 12;
    const SYS_ADMIN: usize = 21;
    const BPF: usize = 39;
    has(NET_ADMIN) && (has(BPF) || has(SYS_ADMIN))
}

/// Attaches both programs to the control group whose folder is `group`.
pub(super) fn attach(group: &Path) -> Result<()> {
    let folder = File::open(group)?;
    for (outgoing, place) in [(false, INGRESS), (true, EGRESS)] {
        let loaded = load(&program(outgoing), place)?;
        #[repr(C)]
        struct Attach {
            target_fd: u32,
            attach_bpf_fd: u32,
            attach_type: u32,
            attach_flags: u32,
            replace_bpf_fd: u32,
        }
        let attach = Attach {
            target_fd: folder.as_raw_fd() as u32,
            attach_bpf_fd: loaded.as_raw_fd() as u32,
            attach_type: place,
            attach_flags: ALLOW_MULTI,
            replace_bpf_fd: 0,
        };
        // SAFETY: the attributes of the command, as long as is said.
        let done = unsafe {
            libc::syscall(
                libc::SYS_bpf,
                PROG_ATTACH,
                std::ptr::from_ref(&attach),
                std::mem::size_of::<Attach>(),
            )
        };
        if done != 0 {
            let why = Error::last_os_error();
            return Err(Error::new(
                why.kind(),
                format!("the host did not attach the guard to the container's group: {why}"),
            ));
        }
        // The group holds the program from now on; this descriptor of it goes.
    }
    Ok(())
}

/// The attributes of `BPF_PROG_LOAD`, up to the place the program is for.
#[repr(C)]
struct Load {
    prog_type: u32,
    insn_cnt: u32,
    insns: u64,
    license: u64,
    log_level: u32,
    log_size: u32,
    log_buf: u64,
    kern_version: u32,
    prog_flags: u32,
    prog_name: [u8; 16],
    prog_ifindex: u32,
    expected_attach_type: u32,
}

/// Has the host's kernel check and take `code`, for `place`. Where it refuses, it is asked
/// again with room to say why, and that is the error.
fn load(code: &[Instruction], place: u32) -> Result<OwnedFd> {
    let mut name = [0u8; 16];
    let called: &[u8] = if place == EGRESS {
        b"dsx_guard_out"
    } else {
        b"dsx_guard_in"
    };
    name[..called.len()].copy_from_slice(called);
    let mut attributes = Load {
        prog_type: CGROUP_SKB,
        insn_cnt: code.len() as u32,
        insns: code.as_ptr() as u64,
        license: c"Apache-2.0".as_ptr() as u64,
        log_level: 0,
        log_size: 0,
        log_buf: 0,
        kern_version: 0,
        prog_flags: 0,
        prog_name: name,
        prog_ifindex: 0,
        expected_attach_type: place,
    };
    let try_load = |attributes: &Load| {
        // SAFETY: the attributes and everything they point at live through the call.
        unsafe {
            libc::syscall(
                libc::SYS_bpf,
                PROG_LOAD,
                std::ptr::from_ref(attributes),
                std::mem::size_of::<Load>(),
            )
        }
    };
    let loaded = try_load(&attributes);
    if loaded >= 0 {
        // SAFETY: the kernel made the descriptor just now, for this process.
        return Ok(unsafe { OwnedFd::from_raw_fd(loaded as i32) });
    }
    let why = Error::last_os_error();
    let mut log = vec![0u8; 64 << 10];
    attributes.log_level = 1;
    attributes.log_size = log.len() as u32;
    attributes.log_buf = log.as_mut_ptr() as u64;
    let again = try_load(&attributes);
    if again >= 0 {
        // SAFETY: as above.
        return Ok(unsafe { OwnedFd::from_raw_fd(again as i32) });
    }
    let end = log.iter().position(|&b| b == 0).unwrap_or(log.len());
    let said = String::from_utf8_lossy(&log[..end]);
    let last: Vec<&str> = said.lines().rev().take(4).collect();
    let said = last.into_iter().rev().collect::<Vec<_>>().join(" / ");
    Err(Error::new(
        why.kind(),
        format!("the host's kernel refused the guard: {why} {said}"),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A packet as the programs see it: its description and its bytes from the IP header on.
    struct Packet {
        pkt_type: u32,
        ingress_ifindex: u32,
        ifindex: u32,
        bytes: Vec<u8>,
    }

    /// Where the description is, to the registers of [`run`]; the stack is apart from it.
    const DESCRIPTION: u64 = 1 << 40;
    const STACK_TOP: u64 = 1 << 41;

    /// Runs `code` on `packet` as the host's kernel would, for the operations the programs use.
    fn run(code: &[Instruction], packet: &Packet) -> i32 {
        let mut registers = [0u64; 11];
        registers[1] = DESCRIPTION;
        registers[10] = STACK_TOP;
        let mut stack = [0u8; 512];
        let mut at = 0usize;
        for _ in 0..10_000 {
            let instruction = code[at];
            let destination = usize::from(instruction.registers & 0x0f);
            let source = usize::from(instruction.registers >> 4);
            let value = i64::from(instruction.value) as u64;
            let offset = i64::from(instruction.offset);
            at += 1;
            let stack_place =
                |base: u64| (512 + (base as i64 - STACK_TOP as i64) + offset) as usize;
            match instruction.code {
                op::LOAD_WORD => {
                    assert_eq!(registers[source], DESCRIPTION, "a word of the description");
                    registers[destination] = u64::from(match instruction.offset {
                        PKT_TYPE => packet.pkt_type,
                        INGRESS_IFINDEX => packet.ingress_ifindex,
                        IFINDEX => packet.ifindex,
                        other => panic!("the program reads {other} of the description"),
                    });
                }
                op::LOAD_BYTE => {
                    assert_eq!(source, 10, "a byte of the stack");
                    registers[destination] = u64::from(stack[stack_place(registers[10])]);
                }
                op::MOVE => registers[destination] = value,
                op::MOVE_REGISTER => registers[destination] = registers[source],
                op::ADD => registers[destination] = registers[destination].wrapping_add(value),
                op::AND => registers[destination] &= value,
                op::OR_REGISTER => registers[destination] |= registers[source],
                op::SHIFT_LEFT => registers[destination] <<= value,
                op::SHIFT_RIGHT => registers[destination] >>= value,
                op::JUMP => at = (at as i64 + offset) as usize,
                op::JUMP_EQUAL | op::JUMP_NOT_EQUAL => {
                    let equal = registers[destination] == value;
                    if equal == (instruction.code == op::JUMP_EQUAL) {
                        at = (at as i64 + offset) as usize;
                    }
                }
                op::CALL => {
                    assert_eq!(instruction.value, LOAD_BYTES);
                    assert_eq!(registers[1], DESCRIPTION);
                    let from = registers[2] as usize;
                    let length = registers[4] as usize;
                    let to = (512 + (registers[3] as i64 - STACK_TOP as i64)) as usize;
                    registers[0] = match packet.bytes.get(from..from + length) {
                        Some(bytes) => {
                            stack[to..to + length].copy_from_slice(bytes);
                            0
                        }
                        None => (-14i64) as u64,
                    };
                }
                op::EXIT => return registers[0] as i32,
                other => panic!("the program has an operation {other:#x} it was not meant to"),
            }
        }
        panic!("the program did not end");
    }

    fn ipv4(protocol: u8, source: u16, destination: u16, fragment: u16) -> Vec<u8> {
        let mut bytes = vec![0x45, 0, 0, 24, 0, 0];
        bytes.extend_from_slice(&fragment.to_be_bytes());
        bytes.extend_from_slice(&[64, protocol, 0, 0]);
        bytes.extend_from_slice(&[127, 0, 0, 1, 127, 0, 0, 53]);
        bytes.extend_from_slice(&source.to_be_bytes());
        bytes.extend_from_slice(&destination.to_be_bytes());
        bytes
    }

    fn ipv6(next: u8, source: u16, destination: u16) -> Vec<u8> {
        let mut bytes = vec![0x60, 0, 0, 0, 0, 4, next, 64];
        bytes.extend_from_slice(&[0; 32]);
        bytes.extend_from_slice(&source.to_be_bytes());
        bytes.extend_from_slice(&destination.to_be_bytes());
        bytes
    }

    fn on(ifindex: u32, bytes: Vec<u8>) -> Packet {
        Packet {
            pkt_type: 0,
            ingress_ifindex: ifindex,
            ifindex,
            bytes,
        }
    }

    #[test]
    fn fr28_the_guard_keeps_the_guest_from_the_hosts_own_services() {
        let out = program(true);
        let came = program(false);
        // A packet over another network goes and comes, whatever it is.
        for bytes in [ipv4(6, 40000, 443, 0), ipv6(17, 40000, 80), vec![0xff]] {
            assert_eq!(run(&out, &on(2, bytes.clone())), PASS);
            assert_eq!(run(&came, &on(2, bytes)), PASS);
        }
        // Over the loopback device, nothing goes to a service of the host's, in TCP or UDP,
        // IPv4 or IPv6, and nothing comes from one.
        for bytes in [
            ipv4(6, 40000, 8080, 0),
            ipv4(17, 40000, 631, 0),
            ipv6(6, 40000, 22),
            ipv6(17, 40000, 5353),
        ] {
            assert_eq!(run(&out, &on(LOOPBACK as u32, bytes)), DROP);
        }
        for bytes in [ipv4(6, 8080, 40000, 0), ipv6(17, 631, 40000)] {
            assert_eq!(run(&came, &on(LOOPBACK as u32, bytes)), DROP);
        }
        // Only the resolver answers, over TCP or UDP.
        for bytes in [
            ipv4(17, 40000, 53, 0),
            ipv4(6, 40000, 53, 0),
            ipv6(17, 40000, 53),
        ] {
            assert_eq!(run(&out, &on(LOOPBACK as u32, bytes)), PASS);
        }
        for bytes in [ipv4(17, 53, 40000, 0), ipv6(6, 53, 40000)] {
            assert_eq!(run(&came, &on(LOOPBACK as u32, bytes)), PASS);
        }
        // A port 53 of the guest's own is not the resolver's.
        assert_eq!(
            run(&out, &on(LOOPBACK as u32, ipv4(17, 53, 40000, 0))),
            DROP
        );
        assert_eq!(
            run(&came, &on(LOOPBACK as u32, ipv4(17, 40000, 53, 0))),
            DROP
        );
        // A later fragment, another protocol, options before the ports, a packet too short to
        // say: none of them is the resolver's.
        for bytes in [
            ipv4(17, 40000, 53, 0x0001),
            ipv4(1, 40000, 53, 0),
            ipv6(0, 40000, 53),
            vec![0x45, 0],
            vec![0x20],
        ] {
            assert_eq!(run(&out, &on(LOOPBACK as u32, bytes)), DROP);
        }
        // What came in elsewhere but is at the loopback device now, and a copy of a multicast or
        // broadcast datagram the host looped back to its own sockets, are the host's too.
        let mut moved = on(2, ipv4(17, 631, 40000, 0));
        moved.ifindex = LOOPBACK as u32;
        assert_eq!(run(&came, &moved), DROP);
        let mut looped = on(2, ipv4(17, 5353, 5353, 0));
        looped.pkt_type = PACKET_LOOPBACK as u32;
        assert_eq!(run(&came, &looped), DROP);
    }

    #[test]
    fn fr28_every_jump_of_the_guard_lands_in_it_and_it_ends() {
        for outgoing in [false, true] {
            let code = program(outgoing);
            assert!(code.len() < 4096);
            for (at, instruction) in code.iter().enumerate() {
                let jumps = [op::JUMP, op::JUMP_EQUAL, op::JUMP_NOT_EQUAL];
                if jumps.contains(&instruction.code) {
                    let to = at as isize + 1 + isize::from(instruction.offset);
                    assert!(
                        (0..code.len() as isize).contains(&to) && to > at as isize,
                        "a jump at {at} leaves the program or goes back"
                    );
                }
            }
            assert_eq!(code.last().unwrap().code, op::EXIT);
        }
        assert_eq!(std::mem::size_of::<Instruction>(), 8);
        assert_eq!(std::mem::size_of::<Load>(), 72);
    }
}
