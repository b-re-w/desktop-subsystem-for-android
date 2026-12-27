//! Programs for the tests that run a kernel image: made of system calls one after the other, each with what
//! its result is to be, so that no compiler for the guest is needed.
#![allow(dead_code, reason = "no test uses all of it")]

/// The status the program ends with, which the kernel reports when its first program ends.
pub const STATUS: u8 = 7;

/// Where the program is loaded in the guest.
pub const BASE: u64 = 0x40_0000;

/// The ELF number of this computer's processor.
#[cfg(target_arch = "x86_64")]
pub const MACHINE: u16 = 62;
#[cfg(target_arch = "aarch64")]
pub const MACHINE: u16 = 183;

/// The length of a program's headers, which its code and its words follow.
pub const HEADERS: u64 = 64 + 56;

/// A static program of `code`, which begins at its byte `entry`.
pub fn elf(code: &[u8], entry: u64) -> Vec<u8> {
    let total = HEADERS + code.len() as u64;

    let mut elf = Vec::new();
    elf.extend(b"\x7fELF\x02\x01\x01\0");
    elf.extend([0u8; 8]);
    elf.extend(2u16.to_le_bytes()); // ET_EXEC
    elf.extend(MACHINE.to_le_bytes());
    elf.extend(1u32.to_le_bytes());
    elf.extend((BASE + HEADERS + entry).to_le_bytes()); // entry
    elf.extend(64u64.to_le_bytes()); // program headers
    elf.extend(0u64.to_le_bytes()); // section headers
    elf.extend(0u32.to_le_bytes());
    elf.extend(64u16.to_le_bytes());
    elf.extend(56u16.to_le_bytes());
    elf.extend(1u16.to_le_bytes());
    elf.extend(64u16.to_le_bytes());
    elf.extend(0u16.to_le_bytes());
    elf.extend(0u16.to_le_bytes());
    // PT_LOAD, readable and executable, the whole file
    elf.extend(1u32.to_le_bytes());
    elf.extend(5u32.to_le_bytes());
    elf.extend(0u64.to_le_bytes());
    elf.extend(BASE.to_le_bytes());
    elf.extend(BASE.to_le_bytes());
    elf.extend(total.to_le_bytes());
    elf.extend(total.to_le_bytes());
    elf.extend(0x1000u64.to_le_bytes());
    assert_eq!(elf.len() as u64, HEADERS);
    elf.extend(code);
    elf
}

/// The system calls of the programs below, by this processor's numbers.
#[cfg(target_arch = "x86_64")]
pub mod number {
    pub const WRITE: u64 = 1;
    pub const MMAP: u64 = 9;
    pub const MPROTECT: u64 = 10;
    pub const MUNMAP: u64 = 11;
    pub const MREMAP: u64 = 25;
    pub const CLONE: u64 = 56;
    pub const EXECVE: u64 = 59;
    pub const WAIT4: u64 = 61;
    pub const EXIT_GROUP: u64 = 231;
    pub const OPENAT: u64 = 257;
    pub const MKNODAT: u64 = 259;
    pub const READ: u64 = 0;
    pub const PREAD64: u64 = 17;
    pub const PWRITE64: u64 = 18;
    pub const MOUNT: u64 = 165;
    pub const MKDIRAT: u64 = 258;
    pub const PIPE2: u64 = 293;
    pub const EXIT: u64 = 60;
    pub const NANOSLEEP: u64 = 35;
}
#[cfg(target_arch = "aarch64")]
pub mod number {
    pub const WRITE: u64 = 64;
    pub const MMAP: u64 = 222;
    pub const MPROTECT: u64 = 226;
    pub const MUNMAP: u64 = 215;
    pub const MREMAP: u64 = 216;
    pub const CLONE: u64 = 220;
    pub const EXECVE: u64 = 221;
    pub const WAIT4: u64 = 260;
    pub const EXIT_GROUP: u64 = 94;
    pub const OPENAT: u64 = 56;
    pub const MKNODAT: u64 = 33;
    pub const READ: u64 = 63;
    pub const PREAD64: u64 = 67;
    pub const PWRITE64: u64 = 68;
    pub const MOUNT: u64 = 40;
    pub const MKDIRAT: u64 = 34;
    pub const PIPE2: u64 = 59;
    pub const EXIT: u64 = 93;
    pub const NANOSLEEP: u64 = 101;
}

/// What a program says before the number of the step that did not find what it should.
pub const WRONG: &str = "the program went wrong at step";

/// A program written as its steps. Each step has one result, which the next looks at.
#[derive(Default)]
pub struct Steps(pub Vec<u8>);

#[cfg(target_arch = "x86_64")]
impl Steps {
    /// Puts `value` in the register of number `register`.
    pub fn put(&mut self, register: u8, value: u64) {
        self.0.extend([0x48 | register >> 3, 0xb8 | (register & 7)]);
        self.0.extend(value.to_le_bytes());
    }

    pub fn call(&mut self, number: u64, arguments: &[u64]) {
        // rdi, rsi, rdx, r10, r8, r9
        for (register, &value) in [7, 6, 2, 10, 8, 9].into_iter().zip(arguments) {
            self.put(register, value);
        }
        self.put(0, number);
        self.0.extend([0x0f, 0x05]);
    }

    /// Writes `text`, and ends the process with the last result taken from 0 as its status: the
    /// number of the error, if it was one.
    pub fn fail(&mut self, text: &[u8]) {
        // mov r12, rax
        self.0.extend([0x49, 0x89, 0xc4]);
        self.put(7, 1);
        // lea rsi, [rip + what is between here and the text]
        self.0.extend([0x48, 0x8d, 0x35]);
        let between = self.0.len();
        self.0.extend([0; 4]);
        self.put(2, text.len() as u64);
        self.put(0, number::WRITE);
        self.0.extend([0x0f, 0x05]);
        // mov rdi, r12; neg rdi
        self.0.extend([0x4c, 0x89, 0xe7, 0x48, 0xf7, 0xdf]);
        self.put(0, number::EXIT_GROUP);
        self.0.extend([0x0f, 0x05]);
        let past = (self.0.len() - between - 4) as u32;
        self.0[between..between + 4].copy_from_slice(&past.to_le_bytes());
        self.0.extend(text);
    }

    /// Counts down from `rounds`, which takes the processor and nothing else.
    pub fn computes(&mut self, rounds: u64) {
        self.put(1, rounds);
        // dec rcx; jnz back to it
        self.0.extend([0x48, 0xff, 0xc9, 0x75, 0xfb]);
    }

    /// The byte at `address`.
    pub fn read(&mut self, address: u64) {
        self.put(0, address);
        // movzx eax, byte [rax]
        self.0.extend([0x0f, 0xb6, 0x00]);
    }

    pub fn write(&mut self, address: u64, byte: u8) {
        self.put(0, address);
        // mov byte [rax], byte
        self.0.extend([0xc6, 0x00, byte]);
    }

    /// Does `steps` only where the result is `value`, or only where it is not.
    pub fn branch(&mut self, value: u64, is: bool, steps: &Steps) {
        // rcx
        self.put(1, value);
        // cmp rax, rcx; then jne or je past the steps
        self.0.extend([0x48, 0x39, 0xc8]);
        self.0.extend([0x0f, if is { 0x85 } else { 0x84 }]);
        self.0.extend((steps.0.len() as u32).to_le_bytes());
        self.0.extend(&steps.0);
    }

    /// Does `steps` again and again until their result is `value`.
    pub fn until(&mut self, value: u64, steps: &Steps) {
        let from = self.0.len();
        self.0.extend(&steps.0);
        self.put(1, value);
        // cmp rax, rcx; then jne back to the first of the steps
        self.0.extend([0x48, 0x39, 0xc8, 0x0f, 0x85]);
        let back = self.0.len() + 4 - from;
        self.0.extend((-(back as i32)).to_le_bytes());
    }

    /// Does `steps`, which have none of these in them, `times` times.
    pub fn times(&mut self, times: u32, steps: &Steps) {
        // mov ebx, times
        self.0.push(0xbb);
        self.0.extend(times.to_le_bytes());
        let from = self.0.len();
        self.0.extend(&steps.0);
        // dec ebx; then jnz back to the first of the steps
        self.0.extend([0xff, 0xcb, 0x0f, 0x85]);
        let back = self.0.len() + 4 - from;
        self.0.extend((-(back as i32)).to_le_bytes());
    }
}

#[cfg(target_arch = "aarch64")]
impl Steps {
    pub fn word(&mut self, word: u32) {
        self.0.extend(word.to_le_bytes());
    }

    /// Puts `value` in the register of number `register`.
    pub fn put(&mut self, register: u32, value: u64) {
        for part in 0..4 {
            let bits = (value >> (16 * part)) as u16;
            // movz for the first part, movk for the others
            let how = if part == 0 { 0xd280_0000 } else { 0xf280_0000 };
            self.word(how | part << 21 | u32::from(bits) << 5 | register);
        }
    }

    pub fn call(&mut self, number: u64, arguments: &[u64]) {
        for (register, &value) in (0..).zip(arguments) {
            self.put(register, value);
        }
        self.put(8, number);
        // svc #0
        self.word(0xd400_0001);
    }

    /// Writes `text`, and ends the process with the last result taken from 0 as its status: the
    /// number of the error, if it was one.
    pub fn fail(&mut self, text: &[u8]) {
        // mov x19, x0
        self.word(0xaa00_03f3);
        self.put(0, 1);
        let from = self.0.len();
        self.word(0);
        self.put(2, text.len() as u64);
        self.put(8, number::WRITE);
        // svc #0
        self.word(0xd400_0001);
        // neg x0, x19
        self.word(0xcb13_03e0);
        self.put(8, number::EXIT_GROUP);
        self.word(0xd400_0001);
        // adr x1, the text, which is a multiple of four away
        let past = (self.0.len() - from) as u32 / 4;
        let adr = 0x1000_0001 | past << 5;
        self.0[from..from + 4].copy_from_slice(&adr.to_le_bytes());
        self.0.extend(text);
        self.0.resize(self.0.len().next_multiple_of(4), 0);
    }

    /// Counts down from `rounds`, which takes the processor and nothing else.
    pub fn computes(&mut self, rounds: u64) {
        self.put(9, rounds);
        // subs x9, x9, #1; b.ne back to it
        self.word(0xf100_0529);
        self.word(0x54ff_ffe1);
    }

    /// The byte at `address`.
    pub fn read(&mut self, address: u64) {
        self.put(9, address);
        // ldrb w0, [x9]
        self.word(0x3940_0120);
    }

    pub fn write(&mut self, address: u64, byte: u8) {
        self.put(9, address);
        self.put(10, byte.into());
        // strb w10, [x9]
        self.word(0x3900_012a);
    }

    /// Does `steps` only where the result is `value`, or only where it is not.
    pub fn branch(&mut self, value: u64, is: bool, steps: &Steps) {
        self.put(9, value);
        // cmp x0, x9; then b.ne or b.eq past the steps
        self.word(0xeb09_001f);
        let past = steps.0.len() as u32 / 4 + 1;
        self.word(0x5400_0000 | past << 5 | u32::from(is));
        self.0.extend(&steps.0);
    }

    /// Does `steps` again and again until their result is `value`.
    pub fn until(&mut self, value: u64, steps: &Steps) {
        let from = self.0.len();
        self.0.extend(&steps.0);
        self.put(9, value);
        // cmp x0, x9; then b.ne back to the first of the steps
        self.word(0xeb09_001f);
        let back = -((self.0.len() - from) as i32 / 4);
        self.word(0x5400_0001 | (back as u32 & 0x7_ffff) << 5);
    }

    /// Does `steps`, which have none of these in them, `times` times.
    pub fn times(&mut self, times: u32, steps: &Steps) {
        self.put(19, times.into());
        let from = self.0.len();
        self.0.extend(&steps.0);
        // subs x19, x19, #1; then b.ne back to the first of the steps
        self.word(0xf100_0673);
        let back = -((self.0.len() - from) as i32 / 4);
        self.word(0x5400_0001 | (back as u32 & 0x7_ffff) << 5);
    }
}

impl Steps {
    /// Says that the step `step` went wrong where the result is not `value`, and ends the process
    /// with the number of the error as its status ([`Steps::fail`]).
    pub fn expect(&mut self, value: u64, step: u64) {
        let mut end = Steps::default();
        end.fail(format!("{WRONG} {step}\n").as_bytes());
        self.branch(value, false, &end);
    }
}
