//! The guest's processes on Linux: each is a run of the program that moves itself into the host's
//! own pages of the process ([`crate::layout`]) and runs the guest's code in itself
//! ([`crate::kernel::Guest`]). It maps the pool's pages from the pool's file, so it is given no
//! pieces, and the host's kernel carries out the calls the guest's kernel lets pass.

use super::{Begins, Guests, Host};
use crate::clock::HostClock;
use crate::debug;
use crate::kernel::{start_line, Asked, Begin, Guest, KEPT_END};
use crate::layout::{self, Layout};
use crate::named::Program;
use dsx_kernel::spaces::NARROWED_WORDS;
use dsx_memory::{Pool, Room};
use dsx_syscall::pass::{self, Filters, Instruction, List, Processor};
use std::io::{Error, Read, Result};
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

/// The processor whose calls the guest's programs make.
const THIS: Processor = match Processor::this() {
    Some(processor) => processor,
    None => panic!("the calls that pass are not known for this processor"),
};

/// The Linux host: guest processes that are each a run of `program`.
pub struct ThisHost {
    /// The program that is the host process of a guest process.
    program: PathBuf,
    /// How many bytes its segments take, or why that could not be read.
    image: std::result::Result<u64, String>,
    /// The calls that pass, as the processes' trap has them.
    list: List,
    /// What the guest threads and the one that makes them run under, or why it could not be made.
    filters: std::result::Result<Filters, String>,
    asked: Asked,
    /// How far the host's own function for the time is before the end of the host's pages of a
    /// process, or 0.
    clock: u64,
    /// The kernel's page of zeros.
    zeros: OnceLock<u64>,
}

impl ThisHost {
    fn layout(&self, pool: &Pool) -> Layout {
        let image = *self.image.as_ref().unwrap_or(&0);
        Layout::new(image, Room::len_for(pool.len()))
    }
}

impl Host for ThisHost {
    type Process = Guest;

    fn breakpoints(&self) -> Option<(u8, u8)> {
        static COUNT: OnceLock<(u8, u8)> = OnceLock::new();
        Some(*COUNT.get_or_init(debug::count))
    }

    // A process holds its own pages only where its guest maps them, or on its shelf.
    const OWN_UNPLACED: bool = false;

    const OUTSIDE: bool = true;

    // A page is at the guest's address, or on the shelf when something else is there.
    const OWN_MOVES: bool = true;

    const OWN_COPIES: bool = true;

    /// A process takes this host 0.4 to 1.7 ms, which is no more than the kernel's own part of a start:
    /// one that waits would cost its memory and bring nothing.
    const MAKES_AHEAD: bool = false;

    fn start(
        &self,
        pool: &Arc<Pool>,
        queue_at: u64,
        queue_pages: u64,
        begins: Begins,
        // Every process of this host is a run of the one program.
        _program: Option<&Program>,
    ) -> Result<Guest> {
        let image = self
            .image
            .as_ref()
            .map_err(|why| Error::other(why.clone()))?;
        let host_at = begins.host_at.ok_or_else(|| {
            Error::other("the guest's kernel did not say where the host's pages of the process are")
        })?;
        let layout = Layout::new(*image, Room::len_for(pool.len()));
        let filters = (self.filters.as_ref()).map_err(|why| Error::other(why.clone()))?;
        let begin = Begin {
            pool,
            queue: (queue_at, queue_pages),
            start: start_line(pool.len(), host_at, begins.barriers),
            layout,
            filters,
        };
        let guest = Guest::start(&self.program, begin, self.asked.clone())?;
        if let Some(&at) = self.zeros.get() {
            guest.zeros_at(at);
        }
        Ok(guest)
    }

    fn zeros_at(&self, at: u64) {
        let _ = self.zeros.set(at);
    }

    fn file_at(pool: &Pool, at: u64) -> Option<(u32, u64)> {
        pool.file_at(at)
    }

    fn passes(&self) -> bool {
        true
    }

    fn pass_judge(&self, program: &[u64], narrowed: &mut [u64; NARROWED_WORDS]) -> bool {
        // One instruction a word, as seccomp lays out `struct sock_filter`.
        let program: Vec<Instruction> = (program.iter())
            .map(|word| {
                let bytes = word.to_le_bytes();
                Instruction {
                    code: u16::from_le_bytes([bytes[0], bytes[1]]),
                    jt: bytes[2],
                    jf: bytes[3],
                    k: u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]),
                }
            })
            .collect();
        let (words, all) = pass::narrowed_by(&program, &self.list, THIS).words();
        *narrowed = words;
        all
    }

    fn lowest(&self) -> u64 {
        crate::guest::lowest()
    }

    fn host_pages(&self, pool: &Pool) -> u64 {
        self.layout(pool).pages()
    }

    fn host_thread_pages(&self) -> u64 {
        layout::THREAD_PAGES
    }

    fn host_clock(&self) -> u64 {
        self.clock
    }

    fn runs_free(&self) -> bool {
        true
    }

    fn on_asked(&self, asked: Box<dyn Fn() + Send + Sync>) {
        let _ = self.asked.set(asked);
    }
}

impl Guests<ThisHost> {
    /// Guest processes that are each a run of `program`, a static position-independent program
    /// that moves itself where the guest's kernel set aside the host's pages.
    pub fn new(program: PathBuf) -> Self {
        let image = read_image(&program).map_err(|why| {
            format!(
                "the program of a guest process ({}) cannot be read: {why}",
                program.display()
            )
        });
        let list = List::first();
        let filters = pass::filters(&list, THIS, KEPT_END as u32)
            .map_err(|why| format!("a guest thread's filters cannot be made: {why}"));
        Self::with_host(ThisHost {
            program,
            image,
            list,
            filters,
            asked: Arc::new(OnceLock::new()),
            clock: HostClock::find().map_or(0, |clock| clock.before_end()),
            zeros: OnceLock::new(),
        })
    }
}

/// How many bytes the segments of `program` take ([`layout::image_len`]).
fn read_image(program: &std::path::Path) -> std::result::Result<u64, String> {
    let mut headers = vec![0u8; 64 << 10];
    let mut file = std::fs::File::open(program).map_err(|error| error.to_string())?;
    let mut len = 0;
    while len < headers.len() {
        match file.read(&mut headers[len..]) {
            Ok(0) => break,
            Ok(read) => len += read,
            Err(error) => return Err(error.to_string()),
        }
    }
    layout::image_len(&headers[..len]).ok_or_else(|| "it is no 64-bit ELF program".to_string())
}

#[cfg(test)]
mod tests {
    use crate::layout::PAGE;

    /// Whether the host lets this process map a page at `address`, where it has none.
    fn may_map(address: u64) -> bool {
        // SAFETY: a new mapping, only where this process has nothing, and gone again at once.
        unsafe {
            let at = libc::mmap(
                address as *mut libc::c_void,
                PAGE as usize,
                libc::PROT_NONE,
                libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | libc::MAP_FIXED_NOREPLACE,
                -1,
                0,
            );
            at != libc::MAP_FAILED && libc::munmap(at, PAGE as usize) == 0
        }
    }

    #[test]
    fn fr49_a_guest_process_has_no_address_below_what_the_host_lets_a_program_map() {
        let lowest = crate::guest::lowest();
        assert!(may_map(lowest));
        // SAFETY: a plain question. The rule is not for root.
        if unsafe { libc::geteuid() } != 0 && lowest > 0 {
            assert!(!may_map(lowest - PAGE));
        }
    }
}
