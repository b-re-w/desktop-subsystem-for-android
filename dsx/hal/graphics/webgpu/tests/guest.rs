//! The guest's side of a connection, as its driver writes it, for tests that serve a stream.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;

use dsx_gfx_webgpu::done::Signal;
use dsx_gfx_webgpu::link::Link;
use dsx_gfx_webgpu::vk::Call;
use dsx_gfx_webgpu::wire::{Reader, Writer};

/// One way of a connection.
#[derive(Default)]
struct Way {
    bytes: RefCell<VecDeque<Option<Vec<u8>>>>,
    came: Signal,
}

impl Way {
    fn put(&self, bytes: Option<Vec<u8>>) {
        self.bytes.borrow_mut().push_back(bytes);
        self.came.fire();
    }

    async fn take(&self) -> Option<Vec<u8>> {
        loop {
            let seen = self.came.count();
            let next = self.bytes.borrow_mut().pop_front();
            if let Some(next) = next {
                return next;
            }
            self.came.past(seen).await;
        }
    }
}

/// The end the executor holds.
pub struct HostEnd {
    to: Rc<Way>,
    from: Rc<Way>,
}

impl Link for HostEnd {
    async fn read(&mut self) -> Option<Vec<u8>> {
        self.to.take().await
    }

    fn write(&mut self, bytes: Vec<u8>) {
        self.from.put(Some(bytes));
    }
}

pub struct Guest {
    to: Rc<Way>,
    from: Rc<Way>,
    /// The next call's place among its process', whichever connection it goes by.
    number: Rc<Cell<u32>>,
}

/// A connection's two ends.
pub fn connection(number: Rc<Cell<u32>>) -> (Guest, HostEnd) {
    let (to, from) = (Rc::new(Way::default()), Rc::new(Way::default()));
    let host = HostEnd {
        to: to.clone(),
        from: from.clone(),
    };
    (Guest { to, from, number }, host)
}

pub fn packet(opcode: u32, body: &[u8]) -> Vec<u8> {
    let mut w = Writer::new();
    w.u32(opcode);
    w.u32(8 + body.len() as u32);
    w.bytes(body);
    w.into_bytes()
}

impl Guest {
    /// Sends bytes in pieces of a size no packet has, as a pipe may.
    pub fn send(&self, bytes: &[u8]) {
        for piece in bytes.chunks(4093) {
            self.to.put(Some(piece.to_vec()));
        }
    }

    pub fn close(&self) {
        self.to.put(None);
    }

    pub async fn answer(&self) -> Vec<u8> {
        self.from
            .take()
            .await
            .expect("the host does not close a connection")
    }

    fn write(&self, call: &Call) {
        let mut w = Writer::new();
        let number = self.number.get();
        self.number.set(number + 1);
        w.u32(number);
        call.write(&mut w, false);
        self.send(&packet(call.opcode(), &w.into_bytes()));
    }

    /// Makes a call, and gives it back as answered with what it came to.
    pub async fn call(&self, mut call: Call) -> (Call, i64) {
        self.write(&call);
        if call.reply(0).is_none() {
            return (call, 0);
        }
        let answer = self.answer().await;
        let mut r = Reader::new(&answer);
        let result = call
            .read_reply(&mut r)
            .expect("the answer is the call's own");
        assert_eq!(r.left(), 0, "nothing comes after an answer");
        (call, result)
    }

    /// Sends what is mapped, as a flush of one range does.
    pub async fn flush(&self, call: Call, bytes: &[u8]) {
        self.write(&call);
        let mut w = Writer::new();
        w.u64(bytes.len() as u64);
        w.bytes(bytes);
        self.send(&w.into_bytes());
        assert_eq!(self.answer().await, [0; 4]);
    }

    /// What is in the memory, as an invalidation of one range has it.
    pub async fn invalidate(&self, call: Call) -> Vec<u8> {
        self.write(&call);
        let answer = self.answer().await;
        let mut r = Reader::new(&answer);
        assert_eq!(r.i32().unwrap(), 0);
        let size = r.u64().unwrap() as usize;
        r.bytes(size).unwrap().to_vec()
    }

    /// A call beside Vulkan. `answers`: whether one comes.
    pub async fn control(&self, opcode: u32, body: &[u8], answers: bool) -> Vec<u8> {
        self.send(&packet(opcode, body));
        if answers {
            self.answer().await
        } else {
            Vec::new()
        }
    }
}
