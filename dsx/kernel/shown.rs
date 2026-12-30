//! Pages of host files among the kernel's own.
//!
//! A program that maps a file gets the pages the host itself has of it. To the kernel they are
//! pages of a device behind its memory ([`Pool::with_room`]), shown piece by piece as programs
//! touch them. A host may shorten no file while a piece of it is shown or a guest process holds
//! it (Windows), so the kernel hides what it has of a file first, and with the last piece the
//! file is let go of everywhere.

use dsx_memory::{FileMemory, Pool, VIEW};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::Result;
use std::sync::{Arc, Mutex};

use crate::spaces::Spaces;

/// A file as memory, and how many pieces are shown of it.
struct Held {
    memory: Arc<FileMemory>,
    pieces: usize,
}

#[derive(Default)]
struct State {
    /// By the kernel's name for each file. A file that grew, or that is written only now, is
    /// made memory of again, and what was shown before stays as it is: the pages are the same.
    files: BTreeMap<u64, Vec<Held>>,
    /// By where each piece is shown, the file's name and its memory's handle.
    pieces: BTreeMap<u64, (u64, u32)>,
}

/// What is shown to one kernel.
pub struct Shown {
    pool: Arc<Pool>,
    state: Mutex<State>,
}

impl Shown {
    pub fn new(pool: Arc<Pool>) -> Self {
        Self {
            pool,
            state: Mutex::default(),
        }
    }

    /// Shows the [`VIEW`] bytes of `file` from byte `from`, at `at` in the room, where nothing
    /// is shown. Returns how many bytes are: whole pages, fewer where the file ends. `name` is
    /// any number the kernel has for this file and for no other as long as a piece is shown.
    /// With `write`, the file is open to be read and written.
    pub fn show(&self, name: u64, file: &File, from: u64, at: u64, write: bool) -> Result<u64> {
        let mut state = self.state.lock().unwrap_or_else(|held| held.into_inner());
        let State { files, pieces } = &mut *state;
        let held = files.entry(name).or_default();
        let whole = |memory: &FileMemory| {
            from + VIEW <= memory.len()
                || (from < memory.len()
                    && file.metadata().is_ok_and(|now| now.len() == memory.len()))
        };
        let known = held
            .iter()
            .position(|it| (it.memory.is_writable() || !write) && whole(&it.memory));
        let place = match known {
            Some(place) => Ok(place),
            None => FileMemory::of(file, write).map(|memory| {
                held.push(Held {
                    memory: Arc::new(memory.named(name)),
                    pieces: 0,
                });
                held.len() - 1
            }),
        };
        let shown = place.and_then(|place| {
            let bytes = self.pool.show_file(at, &held[place].memory, from, write)?;
            held[place].pieces += 1;
            pieces.insert(at, (name, held[place].memory.handle()));
            Ok(bytes)
        });
        // What could not be shown was given to nobody.
        held.retain(|it| it.pieces > 0);
        if held.is_empty() {
            files.remove(&name);
        }
        shown
    }

    /// Shows nothing at `at` any more. The kernel took the pages from every process before.
    pub fn hide(&self, at: u64, spaces: &dyn Spaces) -> Result<()> {
        let gone = {
            let mut state = self.state.lock().unwrap_or_else(|held| held.into_inner());
            let State { files, pieces } = &mut *state;
            let Some((name, handle)) = pieces.remove(&at) else {
                return Ok(());
            };
            self.pool.hide_file(at)?;
            let Some(held) = files.get_mut(&name) else {
                return Ok(());
            };
            let Some(place) = held.iter().position(|it| it.memory.handle() == handle) else {
                return Ok(());
            };
            held[place].pieces -= 1;
            let gone = (held[place].pieces == 0).then(|| held.swap_remove(place));
            if held.is_empty() {
                files.remove(&name);
            }
            gone
        };
        // Without the lock: it waits for guest processes. The handle names the file until this
        // is done, since it is closed only then.
        if let Some(gone) = gone {
            spaces.forget_file(gone.memory.handle());
        }
        Ok(())
    }
}
