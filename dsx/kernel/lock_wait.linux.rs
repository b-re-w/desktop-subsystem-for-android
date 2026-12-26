//! A Linux host has no compartment that the kernel's code could run in: no thread of another process
//! holds one of its locks.

pub(super) enum Driven {}

impl Driven {
    pub(super) fn new(_process: u32, _thread: u32) -> Option<Driven> {
        None
    }

    pub(super) fn run(&mut self) {
        match *self {}
    }

    pub(super) fn is_held_back(&self) -> bool {
        match *self {}
    }
}

#[cfg(test)]
pub(super) fn this_thread() -> u32 {
    0
}
