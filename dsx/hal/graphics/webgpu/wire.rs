//! The scalars of the guest's stream, read and written where they lie.
//!
//! The encoder copies its scalars as they are in the guest's memory (little endian) and writes
//! the counts and pointer marks of its own big endian.

use std::fmt;

/// Why bytes of a stream could not be read as what they should be.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WireError {
    /// The packet ends before what it should hold.
    Short,
    /// A pNext points at a struct of a type gfxstream's encoder does not send.
    Chain(u32),
    /// A call the guest's device never said it takes.
    Call(u32),
}

impl fmt::Display for WireError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            WireError::Short => write!(f, "the packet ends before what it should hold"),
            WireError::Chain(kind) => write!(f, "a pNext of the unknown type {kind}"),
            WireError::Call(opcode) => match crate::vk::call_name(*opcode) {
                Some(name) => write!(f, "{name}, which this device does not offer"),
                None => write!(f, "the unknown call {opcode}"),
            },
        }
    }
}

/// Reads a packet from its start to its end.
#[derive(Debug, Clone)]
pub struct Reader<'a> {
    left: &'a [u8],
}

macro_rules! little {
    ($($name:ident),*) => {$(
        pub fn $name(&mut self) -> Result<$name, WireError> {
            Ok(<$name>::from_le_bytes(self.array()?))
        }
    )*};
}

impl<'a> Reader<'a> {
    pub fn new(bytes: &'a [u8]) -> Reader<'a> {
        Reader { left: bytes }
    }

    /// How many bytes are not read yet.
    pub fn left(&self) -> usize {
        self.left.len()
    }

    pub fn bytes(&mut self, count: usize) -> Result<&'a [u8], WireError> {
        if count > self.left.len() {
            return Err(WireError::Short);
        }
        let (now, left) = self.left.split_at(count);
        self.left = left;
        Ok(now)
    }

    fn array<const N: usize>(&mut self) -> Result<[u8; N], WireError> {
        Ok(self.bytes(N)?.try_into().expect("as many bytes as asked"))
    }

    little!(u16, u32, u64, i32, i64, f32, f64);

    pub fn u8(&mut self) -> Result<u8, WireError> {
        Ok(self.bytes(1)?[0])
    }

    pub fn be32(&mut self) -> Result<u32, WireError> {
        Ok(u32::from_be_bytes(self.array()?))
    }

    pub fn be64(&mut self) -> Result<u64, WireError> {
        Ok(u64::from_be_bytes(self.array()?))
    }

    pub fn text(&mut self) -> Result<String, WireError> {
        let count = self.be32()? as usize;
        Ok(String::from_utf8_lossy(self.bytes(count)?).into_owned())
    }

    pub fn texts(&mut self) -> Result<Vec<String>, WireError> {
        let count = self.be32()? as usize;
        self.many(count, |r| r.text())
    }

    /// `count` of what `one` reads. The count is the guest's word: each one takes at least a
    /// byte, so a count the packet cannot hold is refused before memory is taken for it.
    pub fn many<T>(
        &mut self,
        count: usize,
        one: impl Fn(&mut Self) -> Result<T, WireError>,
    ) -> Result<Vec<T>, WireError> {
        if count > self.left.len() {
            return Err(WireError::Short);
        }
        (0..count).map(|_| one(self)).collect()
    }

    pub fn fixed<T: Default, const N: usize>(
        &mut self,
        one: impl Fn(&mut Self) -> Result<T, WireError>,
    ) -> Result<[T; N], WireError> {
        let mut all = std::array::from_fn(|_| T::default());
        for place in &mut all {
            *place = one(self)?;
        }
        Ok(all)
    }
}

/// Writes a packet or an answer.
#[derive(Debug, Default, Clone)]
pub struct Writer {
    bytes: Vec<u8>,
}

macro_rules! put {
    ($($name:ident),*) => {$(
        pub fn $name(&mut self, value: $name) {
            self.bytes.extend_from_slice(&value.to_le_bytes());
        }
    )*};
}

impl Writer {
    pub fn new() -> Writer {
        Writer::default()
    }

    put!(u8, u16, u32, u64, i32, i64, f32, f64);

    pub fn be32(&mut self, value: u32) {
        self.bytes.extend_from_slice(&value.to_be_bytes());
    }

    pub fn be64(&mut self, value: u64) {
        self.bytes.extend_from_slice(&value.to_be_bytes());
    }

    pub fn set_be32(&mut self, at: usize, value: u32) {
        self.bytes[at..at + 4].copy_from_slice(&value.to_be_bytes());
    }

    pub fn bytes(&mut self, bytes: &[u8]) {
        self.bytes.extend_from_slice(bytes);
    }

    /// `count` bytes: those of `bytes`, and zeroes past their end.
    pub fn bytes_of(&mut self, bytes: &[u8], count: usize) {
        let have = count.min(bytes.len());
        self.bytes.extend_from_slice(&bytes[..have]);
        self.bytes.resize(self.bytes.len() + count - have, 0);
    }

    pub fn text(&mut self, text: &str) {
        self.be32(text.len() as u32);
        self.bytes(text.as_bytes());
    }

    pub fn texts(&mut self, texts: &[String]) {
        self.be32(texts.len() as u32);
        for text in texts {
            self.text(text);
        }
    }

    pub fn len(&self) -> usize {
        self.bytes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.bytes.is_empty()
    }

    pub fn into_bytes(self) -> Vec<u8> {
        self.bytes
    }
}
