//! One guest connection's bytes as the packets in them.
//!
//! The bytes are the guest encoder's own, the ones a native renderer is served with too. So
//! whatever carries them from the guest hands the same stream to this executor in a browser
//! and to gfxstream's renderer in an app.

use std::fmt;

use crate::render_control::{Control, FIRST, LAST};
use crate::vk::Call;
use crate::wire::{Reader, WireError};

/// What the process pipe's guest sends first.
const PROCESS_PIPE_CONFIRM: u32 = 100;
/// The opcode and the length before every packet.
const HEADER: usize = 8;
/// The longest packet taken. The guest's own staging buffer and its largest shader modules stay
/// far below; a length past it is a stream that lost its place.
const LONGEST: usize = 1 << 30;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StreamError {
    /// The packet of this opcode is not what it should be.
    Packet(u32, WireError),
    /// The packet says it is shorter than its header or longer than any.
    Length(u32, u32),
    /// The process pipe began with something else.
    Pipe(u32),
}

impl fmt::Display for StreamError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            StreamError::Packet(opcode, why) => write!(f, "packet {opcode}: {why}"),
            StreamError::Length(opcode, length) => {
                write!(f, "packet {opcode} says it is {length} bytes long")
            }
            StreamError::Pipe(code) => write!(f, "the process pipe began with {code}"),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Packet {
    /// A Vulkan call. `number` is its place among all its process' calls, on whichever
    /// connection they come.
    Vulkan {
        number: u32,
        call: Box<Call>,
        /// What a vkFlushMappedMemoryRanges carries for each of its ranges.
        carried: Vec<Vec<u8>>,
    },
    Control(Control),
}

/// The bytes of a connection that are not read yet.
#[derive(Debug, Default)]
pub struct Stream {
    bytes: Vec<u8>,
    read: usize,
    /// Whether the client's flags, which come before everything, are past.
    greeted: bool,
}

impl Stream {
    pub fn new() -> Stream {
        Stream::default()
    }

    pub fn push(&mut self, bytes: &[u8]) {
        if self.read > 0 {
            self.bytes.drain(..self.read);
            self.read = 0;
        }
        self.bytes.extend_from_slice(bytes);
    }

    /// The next packet, once all of it is here.
    pub fn packet(&mut self) -> Result<Option<Packet>, StreamError> {
        let mut left = &self.bytes[self.read..];
        if !self.greeted {
            if left.len() < 4 {
                return Ok(None);
            }
            self.greeted = true;
            self.read += 4;
            left = &left[4..];
        }
        let Some(header) = left.get(..HEADER) else {
            return Ok(None);
        };
        let mut r = Reader::new(header);
        let at = |why| StreamError::Packet(0, why);
        let (opcode, length) = (r.u32().map_err(at)?, r.u32().map_err(at)?);
        if (length as usize) < HEADER || length as usize > LONGEST {
            return Err(StreamError::Length(opcode, length));
        }
        let Some(body) = left.get(HEADER..length as usize) else {
            return Ok(None);
        };
        let at = |why| StreamError::Packet(opcode, why);
        let mut r = Reader::new(body);
        let mut taken = length as usize;
        let packet = if (FIRST..=LAST).contains(&opcode) {
            Packet::Control(Control::read(opcode, &mut r).map_err(at)?)
        } else {
            let number = r.u32().map_err(at)?;
            let call = Call::read(opcode, &mut r, None).map_err(at)?;
            let mut carried = Vec::new();
            if let Call::vkFlushMappedMemoryRanges(flush) = &call {
                // The memory itself comes after the packet, which does not count it.
                let mut after = Reader::new(&left[taken..]);
                for _ in &flush.pMemoryRanges {
                    let Ok(size) = after.u64() else {
                        return Ok(None);
                    };
                    if size > LONGEST as u64 {
                        return Err(StreamError::Length(opcode, u32::MAX));
                    }
                    let Ok(bytes) = after.bytes(size as usize) else {
                        return Ok(None);
                    };
                    carried.push(bytes.to_vec());
                    taken += 8 + size as usize;
                }
            }
            Packet::Vulkan {
                number,
                call: Box::new(call),
                carried,
            }
        };
        self.read += taken;
        if self.read == self.bytes.len() {
            // Nothing waits, so a large upload's room goes back at once.
            self.bytes = Vec::new();
            self.read = 0;
        }
        Ok(Some(packet))
    }
}

/// The process pipe: the connection whose life is its process'.
#[derive(Debug, Default)]
pub struct ProcessPipe {
    bytes: Vec<u8>,
}

impl ProcessPipe {
    pub fn new() -> ProcessPipe {
        ProcessPipe::default()
    }

    /// Whether the guest now asks for its process' number, which is answered with 8 bytes.
    pub fn push(&mut self, bytes: &[u8]) -> Result<bool, StreamError> {
        self.bytes.extend_from_slice(bytes);
        let Some(code) = self.bytes.get(..4) else {
            return Ok(false);
        };
        let code = u32::from_le_bytes(code.try_into().expect("4 bytes"));
        self.bytes.drain(..4);
        if code == PROCESS_PIPE_CONFIRM {
            Ok(true)
        } else {
            Err(StreamError::Pipe(code))
        }
    }
}

/// The order of a process' calls. Its threads each have a connection, and the numbers the
/// guest gave its calls say which goes first.
#[derive(Debug, Default)]
pub struct Order {
    last: u32,
}

impl Order {
    /// Whether the call of `number` is the next.
    pub fn is_next(&self, number: u32) -> bool {
        number.wrapping_sub(self.last) == 1
    }

    /// The call of `number` lets the one after it go.
    pub fn done(&mut self, number: u32) {
        self.last = number;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vk::{vkFlushMappedMemoryRanges, vkGetFenceStatus, VkMappedMemoryRange};
    use crate::wire::Writer;

    fn sent(number: u32, call: &Call) -> Vec<u8> {
        let mut body = Writer::new();
        body.u32(number);
        call.write(&mut body, false);
        let body = body.into_bytes();
        let mut w = Writer::new();
        w.u32(call.opcode());
        w.u32((HEADER + body.len()) as u32);
        w.bytes(&body);
        w.into_bytes()
    }

    fn all(stream: &mut Stream) -> Vec<Packet> {
        std::iter::from_fn(|| stream.packet().expect("a whole stream")).collect()
    }

    #[test]
    fn fr50_packets_come_whole_however_the_bytes_are_cut() {
        let flush = Call::vkFlushMappedMemoryRanges(vkFlushMappedMemoryRanges {
            device: 1,
            memoryRangeCount: 2,
            pMemoryRanges: vec![
                VkMappedMemoryRange {
                    memory: 5,
                    size: 3,
                    ..Default::default()
                };
                2
            ],
        });
        let status = Call::vkGetFenceStatus(vkGetFenceStatus {
            device: 1,
            fence: 9,
        });
        let mut bytes = vec![0; 4];
        bytes.extend(sent(1, &flush));
        // The ranges' bytes follow the packet, whose length does not count them.
        for range in [[1u8, 2, 3], [4, 5, 6]] {
            bytes.extend(3u64.to_le_bytes());
            bytes.extend(range);
        }
        bytes.extend(sent(2, &status));
        let packet = |number, call: &Call, carried| Packet::Vulkan {
            number,
            call: Box::new(call.clone()),
            carried,
        };
        let expected = [
            packet(1, &flush, vec![vec![1, 2, 3], vec![4, 5, 6]]),
            packet(2, &status, Vec::new()),
        ];
        for size in [1, 7, bytes.len()] {
            let mut stream = Stream::new();
            let mut came = Vec::new();
            for piece in bytes.chunks(size) {
                stream.push(piece);
                came.extend(all(&mut stream));
            }
            assert_eq!(came, expected, "in pieces of {size}");
        }
    }

    #[test]
    fn fr50_a_stream_that_lost_its_place_is_an_error() {
        let mut stream = Stream::new();
        stream.push(&[0; 4]);
        stream.push(&20025u32.to_le_bytes());
        stream.push(&3u32.to_le_bytes());
        assert_eq!(stream.packet(), Err(StreamError::Length(20025, 3)));
    }

    #[test]
    fn fr50_a_process_calls_go_in_the_order_of_their_numbers() {
        let mut order = Order::default();
        assert!(order.is_next(1) && !order.is_next(2));
        order.done(1);
        assert!(order.is_next(2));
        order.done(u32::MAX);
        assert!(order.is_next(0));
    }

    #[test]
    fn fr50_a_process_pipe_asks_for_its_number_once_whole() {
        let mut pipe = ProcessPipe::new();
        assert_eq!(pipe.push(&[100, 0]), Ok(false));
        assert_eq!(pipe.push(&[0, 0]), Ok(true));
        assert_eq!(pipe.push(&[1, 0, 0, 0]), Err(StreamError::Pipe(1)));
    }
}
