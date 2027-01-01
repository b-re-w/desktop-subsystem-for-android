//! Devices that are plugged into the host and taken out again, as the guest is told of them: a list, whose
//! every device has a number that no other one has, also not once it is gone.
//!
//! Whoever asks for a device says its number and nothing else, so nothing that is not in the list is
//! opened. The host says when something changed ([`Plugged::teller`]), and nothing looks for it on a timer.

use std::io;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};

use crate::serial::ENODEV;

#[cfg(windows)]
#[path = "plugged.mingw.rs"]
pub mod host;

/// The host's devices of one kind: those of the computer, or a test's.
pub trait Host: Send + Sync + 'static {
    type Item: Clone + PartialEq + Send;
    /// What an open device is here.
    type Given;
    /// The most devices the guest is told of.
    const MOST: usize;

    /// The devices there are now.
    fn now(&self) -> io::Result<Vec<Self::Item>>;
    /// Opens one.
    fn open(&self, item: &Self::Item) -> io::Result<Self::Given>;
    /// How the guest's kernel reads the list.
    fn frame(shown: &[(u32, Self::Item)]) -> Vec<u8>;
}

/// Is told of every list. `false` once it is gone.
type Follower = Box<dyn FnMut(&[u8]) -> bool + Send>;

struct List<T> {
    shown: Vec<(u32, T)>,
    /// How many there were.
    count: u32,
    followers: Vec<Follower>,
}

impl<T: PartialEq> List<T> {
    /// `now` is what there is. Whether that is another list than before.
    fn take(&mut self, now: Vec<T>, most: usize) -> bool {
        let before = (self.shown.len(), self.count);
        self.shown.retain(|(_, one)| now.contains(one));
        let left = self.shown.len();
        for item in now {
            if self.shown.len() == most || self.shown.iter().any(|(_, one)| *one == item) {
                continue;
            }
            self.shown.push((self.count, item));
            self.count += 1;
        }
        (left, self.count) != before
    }
}

/// The host's devices of one kind as the guest has them.
pub struct Plugged<H: Host> {
    host: H,
    list: Mutex<List<H::Item>>,
}

impl<H: Host> Plugged<H> {
    pub fn new(host: H) -> Arc<Plugged<H>> {
        Arc::new(Plugged {
            host,
            list: Mutex::new(List {
                shown: Vec::new(),
                count: 0,
                followers: Vec::new(),
            }),
        })
    }

    /// The host says that something came or went. Tells who follows, when the list is another.
    pub fn changed(&self) {
        // The list is read with the lock held, so an older one never takes the place of a newer.
        let mut list = self.list();
        match self.host.now() {
            Ok(now) => {
                if list.take(now, H::MOST) {
                    let List {
                        shown, followers, ..
                    } = &mut *list;
                    let frame = H::frame(shown);
                    followers.retain_mut(|one| one(&frame));
                }
            }
            Err(why) => eprintln!("the devices of the host's cannot be read: {why}"),
        }
    }

    /// What tells of a change for as long as somebody has the list.
    pub fn teller(self: &Arc<Self>) -> impl Fn() + Send + Sync + 'static {
        let plugged: Weak<Plugged<H>> = Arc::downgrade(self);
        move || {
            if let Some(plugged) = plugged.upgrade() {
                plugged.changed();
            }
        }
    }

    fn list(&self) -> MutexGuard<'_, List<H::Item>> {
        self.list.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The device that was told of with the number `id`, or the kernel's error number.
    pub fn of(&self, id: u32) -> Result<H::Item, u32> {
        (self.list().shown.iter())
            .find(|(one, _)| *one == id)
            .map(|(_, item)| item.clone())
            .ok_or(ENODEV)
    }

    /// Opens it.
    pub fn open(&self, id: u32) -> Result<H::Given, u32> {
        let item = self.of(id)?;
        // Without the lock: a driver may take its time.
        (self.host.open(&item)).map_err(|why| crate::serial::error_number(&why))
    }

    /// Has `tell` called with the list, now and at each change, until it says that nobody hears it.
    pub fn follow(&self, mut tell: impl FnMut(&[u8]) -> bool + Send + 'static) {
        let mut list = self.list();
        if tell(&H::frame(&list.shown)) {
            list.followers.push(Box::new(tell));
        }
    }
}

/// The number that what the host calls by `name` goes by with the guest's kernel: the same for a
/// serial port's adapter and for the device on USB that it is (FNV-1a).
pub fn key(name: &str) -> u64 {
    (name.bytes()).fold(0xcbf2_9ce4_8422_2325, |key, byte| {
        (key ^ u64::from(byte.to_ascii_lowercase())).wrapping_mul(0x100_0000_01b3)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn x_fr7_what_comes_back_is_another_for_the_guest() {
        let mut list = List {
            shown: Vec::new(),
            count: 0,
            followers: Vec::new(),
        };
        assert!(list.take(vec!["a", "b", "c"], 8));
        assert_eq!(list.shown, [(0, "a"), (1, "b"), (2, "c")]);
        // The order the host has them in says nothing.
        assert!(!list.take(vec!["c", "b", "a"], 8));
        assert!(list.take(vec!["b"], 8));
        assert!(list.take(vec!["b", "a"], 8));
        assert_eq!(list.shown, [(1, "b"), (3, "a")]);
        // No more than the guest is to have.
        assert!(!list.take(vec!["b", "a", "d"], 2));
    }

    #[test]
    fn x_fr7_an_adapter_is_the_same_by_either_list() {
        let name = r"USB\VID_0483&PID_374B\0668FF";
        assert_eq!(key(name), key(&name.to_lowercase()));
        assert_ne!(key(name), key(r"USB\VID_0483&PID_374B\0668FE"));
    }
}
