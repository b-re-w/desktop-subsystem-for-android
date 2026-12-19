//! Placing the kernel, handing it the host's table and entering it.
//!
//! The kernel's image goes at the start of the kernel's physical memory, so the kernel finds
//! itself in the memory it manages. It is entered by a call, as System V x86-64 code on every
//! host, with a pointer to [`HostTable`]: what the host gives it. It never returns. It ends
//! by calling the table's `halt`, and that puts the host's thread back where it entered.

use std::arch::global_asm;
use std::collections::VecDeque;
use std::ffi::CString;
use std::fmt;
use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV6};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use crate::datagrams::Wanted;
use crate::echoes::{Request, What, OPTIONS};
use crate::fault::{Fault, Watch};
use crate::image::{Image, ImageError};
use crate::links::served::Served;
use crate::links::{Group, KeepAlive, Links, Program, Setting, BYTES};
use crate::networks::{Network, Networks};
#[cfg(windows)]
use crate::shown::Shown;
use crate::spaces::{Left, NoSpaces, Registers, Spaces};
use crate::time::{processor, set_processor, Shared, Time};
use dsx_files::folder::{About, Errno, Folders};
use dsx_memory::{Access, CodeFile, Pool, Window};

/// What the host gives the kernel, as the kernel's `asm/host.h` lays it out. The kernel reads
/// it; nothing here does.
#[allow(dead_code)]
#[repr(C)]
pub struct HostTable {
    /// The kernel's physical memory: where it begins in the host process, and its size. The
    /// kernel's image is at its start.
    memory_base: u64,
    memory_size: u64,
    /// The range of addresses the kernel may map other memory in.
    map_start: u64,
    map_end: u64,
    command_line: *const u8,
    print: unsafe extern "sysv64" fn(text: *const u8, length: u64),
    halt: extern "sysv64" fn(code: i32) -> !,
    /// The interrupts that wait for each of the kernel's processors, a word each and a bit
    /// each in it, side by side from the first processor's.
    pending: *const AtomicU64,
    clock: unsafe extern "sysv64" fn() -> u64,
    timer: unsafe extern "sysv64" fn(nanoseconds: u64),
    idle: unsafe extern "sysv64" fn(),
    /// The address spaces of the guest's processes ([`Spaces`]). A space is a number that
    /// is never 0; 0 from `space_open` says the host has no room for one.
    space_open: unsafe extern "sysv64" fn(queue_at: u64, queue_pages: u64) -> u64,
    space_close: unsafe extern "sysv64" fn(space: u64, shared: u64),
    space_map: unsafe extern "sysv64" fn(space: u64, guest: u64, pages: u64, at: u64, access: u32),
    space_unmap: unsafe extern "sysv64" fn(space: u64, guest: u64, pages: u64),
    /// The threads that run the code of the guest's processes ([`Spaces`]). A thread is a
    /// number that is never 0, as a space is.
    guest_open: unsafe extern "sysv64" fn(space: u64) -> u64,
    guest_close: unsafe extern "sysv64" fn(thread: u64),
    guest_run: unsafe extern "sysv64" fn(
        thread: u64,
        registers: *mut Registers,
        set: u64,
        left: *mut LeftWords,
    ),
    guest_registers: unsafe extern "sysv64" fn(thread: u64, registers: *mut Registers) -> u64,
    /// The addresses a guest process has ([`Spaces::addresses`]).
    user_start: u64,
    user_end: u64,
    guest_extended:
        unsafe extern "sysv64" fn(thread: u64, at: u64, capacity: u64, features: *mut u64) -> u64,
    guest_set_extended: unsafe extern "sysv64" fn(thread: u64, at: u64, len: u64) -> u64,
    /// The kernel's own mappings in the range `map_start` to `map_end` ([`Mapped`]).
    kernel_map: unsafe extern "sysv64" fn(address: u64, pages: u64, at: u64, access: u32) -> u64,
    kernel_unmap: unsafe extern "sysv64" fn(address: u64, pages: u64),
    /// How many processors the kernel may have. Each is a thread of the host process; the
    /// thread that enters the kernel is the first.
    processors: u64,
    /// Starts processor `processor` on a new thread of the host process, which enters the
    /// kernel at `entry` with this table, as the first did. 0 when it cannot.
    processor_start: unsafe extern "sysv64" fn(processor: u64, entry: u64) -> u64,
    /// The calling processor stops, for good: its thread leaves the kernel.
    processor_stop: extern "sysv64" fn() -> !,
    /// Sets `interrupts` in the word of waiting interrupts of `processor`, and brings it to
    /// them: out of its idle wait, or out of the code of a guest thread it runs.
    interrupt_send: unsafe extern "sysv64" fn(processor: u64, interrupts: u64),
    /// Up to `capacity` of the bytes typed for the kernel's console into `buffer`, in order;
    /// how many. 0 when none waits ([`give_input`]).
    input: unsafe extern "sysv64" fn(buffer: *mut u8, capacity: u64) -> u64,
    /// A process leaves one address space for another ([`Spaces::pass`]).
    space_pass: unsafe extern "sysv64" fn(from: u64, to: u64, thread: u64),
    /// What the kernel took from a space is gone for all its threads ([`Spaces::settle`]).
    space_settle: unsafe extern "sysv64" fn(space: u64),
    /// The host's folders and the files in them ([`Folders`]). A call that fails returns the
    /// error's number, negative.
    folder_find: unsafe extern "sysv64" fn(name: *const u8, length: u64) -> i64,
    folder_space: unsafe extern "sysv64" fn(folder: u64, total: *mut u64, free: *mut u64) -> i64,
    file_look: unsafe extern "sysv64" fn(
        folder: u64,
        path: *const u8,
        length: u64,
        about: *mut About,
    ) -> i64,
    file_open: unsafe extern "sysv64" fn(
        folder: u64,
        path: *const u8,
        length: u64,
        how: u64,
        about: *mut About,
        open: *mut u64,
    ) -> i64,
    file_close: unsafe extern "sysv64" fn(open: u64),
    file_about: unsafe extern "sysv64" fn(open: u64, about: *mut About) -> i64,
    file_read: unsafe extern "sysv64" fn(open: u64, at: u64, bytes: *mut u8, length: u64) -> i64,
    file_list: unsafe extern "sysv64" fn(open: u64, from: u64, names: *mut u8, room: u64) -> i64,
    /// Where the kernel goes on when its code from `from` up to `to` touches memory that is
    /// not there.
    fault_continue: unsafe extern "sysv64" fn(from: u64, to: u64, at: u64),
    /// Changes to the files of the host's folders, which answer as the calls above do.
    file_write: unsafe extern "sysv64" fn(open: u64, at: u64, bytes: *const u8, length: u64) -> i64,
    file_resize: unsafe extern "sysv64" fn(open: u64, size: u64) -> i64,
    file_sync: unsafe extern "sysv64" fn(open: u64) -> i64,
    file_make: unsafe extern "sysv64" fn(
        folder: u64,
        path: *const u8,
        length: u64,
        kind: u64,
        about: *mut About,
    ) -> i64,
    file_remove:
        unsafe extern "sysv64" fn(folder: u64, path: *const u8, length: u64, kind: u64) -> i64,
    file_rename: unsafe extern "sysv64" fn(
        folder: u64,
        from: *const u8,
        from_length: u64,
        to: *const u8,
        to_length: u64,
        replace: u64,
    ) -> i64,
    file_set_times: unsafe extern "sysv64" fn(
        folder: u64,
        path: *const u8,
        length: u64,
        id: u64,
        read: i64,
        changed: i64,
    ) -> i64,
    file_set_read_only: unsafe extern "sysv64" fn(
        folder: u64,
        path: *const u8,
        length: u64,
        id: u64,
        on: u64,
    ) -> i64,
    file_is_spelled: unsafe extern "sysv64" fn(folder: u64, path: *const u8, length: u64) -> i64,
    file_reserve: unsafe extern "sysv64" fn(open: u64, at: u64, length: u64) -> i64,
    /// How many bytes of addresses follow the kernel's physical memory, for pages of files.
    file_room: u64,
    /// Pages of files there ([`crate::shown`]). `file_show` returns how many bytes it shows, or
    /// fails as the calls above do.
    file_show:
        unsafe extern "sysv64" fn(open: u64, name: u64, from: u64, at: u64, write: u64) -> i64,
    file_hide: unsafe extern "sysv64" fn(at: u64),
    /// The kernel has no use for part of its memory now. 0 when the host kept it.
    memory_free: unsafe extern "sysv64" fn(at: u64, len: u64) -> u64,
    /// `count` words nobody can foresee. 0 when the host has none.
    random: unsafe extern "sysv64" fn(words: *mut u64, count: u64) -> u64,
    /// Where the bytes of each page are ([`crate::owners::Owners::address`]), 0 when all are in
    /// the kernel's memory. The kernel has them there ([`Spaces::bring`]) before it touches
    /// them, and says when pages are free ([`Spaces::drop_pages`]).
    page_owners: u64,
    page_bring: unsafe extern "sysv64" fn(at: u64, thread: u64),
    page_drop: unsafe extern "sysv64" fn(at: u64, pages: u64),
    /// The guest's first files ([`Options::first_files`]): where they are in the kernel's
    /// memory, and how many bytes. 0 bytes when there are none.
    first_files: u64,
    first_files_size: u64,
    file_clear: unsafe extern "sysv64" fn(open: u64, at: u64, length: u64) -> i64,
    wall_clock: unsafe extern "sysv64" fn() -> u64,
    /// Where the host keeps which parts of the memory are ready ([`Pool::parts`]), 0 when all
    /// of it always is.
    memory_ready: u64,
    memory_commit: unsafe extern "sysv64" fn(at: u64, length: u64),
    /// Connections to programs of the host ([`Links`]).
    link_name: unsafe extern "sysv64" fn(index: u64, name: *mut u8, capacity: u64) -> u64,
    link_open: unsafe extern "sysv64" fn(name: *const u8, length: u64) -> i64,
    link_state: unsafe extern "sysv64" fn(link: u64) -> u64,
    link_space: unsafe extern "sysv64" fn(link: u64, length: *mut u64) -> *mut u8,
    link_sent: unsafe extern "sysv64" fn(link: u64, length: u64),
    link_waiting: unsafe extern "sysv64" fn(link: u64, length: *mut u64) -> *const u8,
    link_taken: unsafe extern "sysv64" fn(link: u64, length: u64),
    link_end: unsafe extern "sysv64" fn(link: u64),
    link_close: unsafe extern "sysv64" fn(link: u64),
    link_news: unsafe extern "sysv64" fn(links: *mut u64, capacity: u64) -> u64,
    socket_connect:
        unsafe extern "sysv64" fn(thread: u64, from: *const Address, to: *const Address) -> i64,
    socket_here: unsafe extern "sysv64" fn(link: u64, here: *mut Address) -> i64,
    link_error: unsafe extern "sysv64" fn(link: u64) -> i64,
    link_counts: unsafe extern "sysv64" fn(link: u64, came: *mut u64, waits: *mut u64),
    link_finish: unsafe extern "sysv64" fn(link: u64),
    link_set: unsafe extern "sysv64" fn(link: u64, which: u64, value: u64),
    datagram_open: unsafe extern "sysv64" fn(thread: u64, at: *const Address, wanted: u64) -> i64,
    datagram_peer: unsafe extern "sysv64" fn(link: u64, to: *const Address) -> i64,
    datagram_send: unsafe extern "sysv64" fn(
        link: u64,
        to: *const Address,
        bytes: *const u8,
        length: u64,
    ) -> i64,
    datagram_receive:
        unsafe extern "sysv64" fn(link: u64, to: *mut u8, room: u64, from: *mut Address) -> i64,
    socket_bind: unsafe extern "sysv64" fn(thread: u64, at: *const Address, ipv6_alone: u64) -> i64,
    socket_listen: unsafe extern "sysv64" fn(thread: u64, place: u64, backlog: u64) -> i64,
    socket_accept: unsafe extern "sysv64" fn(thread: u64, place: u64, from: *mut Address) -> i64,
    /// The host's addresses ([`Networks`]).
    networks: unsafe extern "sysv64" fn(to: *mut NetworkWords, room: u64) -> u64,
    datagram_group: unsafe extern "sysv64" fn(link: u64, group: *const Address, join: u64) -> i64,
    names_open: unsafe extern "sysv64" fn(thread: u64, datagrams: u64) -> i64,
    proxy_open: unsafe extern "sysv64" fn(thread: u64) -> i64,
    echo_open: unsafe extern "sysv64" fn(thread: u64, ipv6: u64) -> i64,
    echo_send: unsafe extern "sysv64" fn(
        link: u64,
        thread: u64,
        echo: *const Echo,
        bytes: *const u8,
        length: u64,
    ) -> i64,
    echo_receive:
        unsafe extern "sysv64" fn(link: u64, echo: *mut Echo, to: *mut u8, room: u64) -> i64,
    /// The bytes of a page that one process alone uses, where they are ([`Spaces::own_bytes`]),
    /// and a copy of a page put into such a process's memory ([`Spaces::own_copy`]). 1 when the
    /// host did it, 0 when the kernel is to.
    page_reach: unsafe extern "sysv64" fn(at: u64, bytes: *mut u8, length: u64, write: u64) -> u64,
    page_copy: unsafe extern "sysv64" fn(to: u64, from: u64, thread: u64) -> u64,
    /// A copy for a space whose process does not run ([`Spaces::own_copy_for`]), and a futex's
    /// operation on a word, done by the waiting thread ([`Spaces::user_word`]).
    page_copy_for: unsafe extern "sysv64" fn(to: u64, from: u64, space: u64) -> u64,
    user_word: unsafe extern "sysv64" fn(
        thread: u64,
        address: u64,
        op: u64,
        operand: u64,
        expected: u64,
    ) -> u64,
    /// A page the kernel is done with goes back to the one process that maps it
    /// ([`Spaces::own_home`]).
    page_home: unsafe extern "sysv64" fn(at: u64, space: u64, guest: u64) -> u64,
    /// A piece of the kernel's memory holds pages of one process alone, or does not any more
    /// ([`Spaces::own_piece`]).
    piece_own: unsafe extern "sysv64" fn(at: u64, space: u64),
    link_share:
        unsafe extern "sysv64" fn(link: u64, pieces: *const u64, count: u64, cookie: u64) -> i64,
    link_shares_gone: unsafe extern "sysv64" fn(cookies: *mut u64, capacity: u64) -> u64,
    /// Where the kernel's code takes an interrupt (`crate::interrupt`).
    interrupt_entry: unsafe extern "sysv64" fn(entry: u64, on: u64, out: u64, flags: u64, ret: u64),
}

/// Why a thread left its code, as the kernel's `struct hosted_left` lays it out.
#[repr(C)]
struct LeftWords {
    reason: u64,
    address: u64,
    detail: u64,
}

const LEFT_SYSCALL: u64 = 1;
const LEFT_MEMORY: u64 = 2;
const LEFT_FAULT: u64 = 3;
const LEFT_INTERRUPT: u64 = 4;
const LEFT_GONE: u64 = 5;

/// The bits of `access` in `space_map`, as the kernel's `asm/host.h` names them.
const ACCESS_READ: u32 = 1;
const ACCESS_WRITE: u32 = 2;
const ACCESS_EXECUTE: u32 = 4;

/// How the kernel is started.
#[derive(Debug, Clone)]
pub struct Options {
    /// The kernel's physical memory in bytes, whole pages.
    pub memory: usize,
    /// How many bytes of addresses the kernel may map other memory in, whole pages.
    pub map_range: usize,
    /// How many bytes of addresses follow the kernel's physical memory, for the pages of files
    /// that programs map: a multiple of [`dsx_memory::VIEW`]. They take no memory until the
    /// kernel uses them. With any, `memory` is such a multiple too.
    pub file_room: usize,
    /// The kernel's command line.
    pub command_line: String,
    /// How many processors the kernel may have, at least 1. Each is a thread of the host
    /// process, which the kernel starts when it brings the processor up.
    pub processors: usize,
    /// The host's folders the kernel can mount: what it calls each, and where it is.
    pub folders: Vec<(String, PathBuf)>,
    /// The host's programs the guest can connect to: what it calls each, and where it answers
    /// (a named pipe's whole name on Windows).
    pub links: Vec<Program>,
    /// The host's programs in this process that the guest can connect to, after `links`: its
    /// devices, which this process uses itself.
    pub served: Vec<Served>,
    /// The guest's first files, as the archive the kernel unpacks (cpio, or several one after
    /// another, each compressed or not). They are put at the end of its memory, which it has
    /// back once they are unpacked. Empty when the kernel carries what it needs inside itself.
    pub first_files: Vec<u8>,
    /// Called once when the kernel's code faults, on the thread of the processor that did. The
    /// kernel's other processors go on without that one, and may wait for ever for what it
    /// held, so [`run_with`] may never return: a process that is there only for the kernel
    /// says what happened and ends itself here.
    pub on_fault: Option<fn(Fault)>,
}

/// How a kernel that was entered came to an end.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ended {
    /// It halted, with this code.
    Halted(i32),
    /// Its code faulted. The kernel is gone; nothing of it runs again.
    Faulted(Fault),
}

/// Why the kernel was not entered.
#[derive(Debug)]
pub enum StartError {
    Image(ImageError),
    /// The host did not give the memory, or would not hand over the kernel's faults.
    Memory(io::Error),
    /// The kernel's image and the first files do not fit in the physical memory asked for.
    TooLittleMemory {
        image: usize,
        memory: usize,
    },
    /// One of the folders is not there, or may not be opened.
    Folders(io::Error),
    /// The command line has a zero byte in it.
    CommandLine,
    /// A kernel is already running in this process.
    AlreadyRunning,
}

impl fmt::Display for StartError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            StartError::Image(why) => why.fmt(f),
            StartError::Memory(why) => {
                write!(f, "the host did not give the kernel what it needs: {why}")
            }
            StartError::TooLittleMemory { image, memory } => write!(
                f,
                "the kernel's image and its first files take {image} bytes and its memory is only \
                 {memory}"
            ),
            StartError::Folders(why) => {
                write!(f, "a folder for the kernel could not be opened: {why}")
            }
            StartError::CommandLine => {
                write!(f, "the kernel's command line has a zero byte in it")
            }
            StartError::AlreadyRunning => {
                write!(f, "a kernel is already running in this process")
            }
        }
    }
}

impl std::error::Error for StartError {}

impl From<ImageError> for StartError {
    fn from(why: ImageError) -> Self {
        StartError::Image(why)
    }
}

/// What the kernel in this process writes its messages to. One kernel runs in a process, so
/// it is one word; the kernel's calls carry no other way to find it.
static OUTPUT: AtomicPtr<Output<'static>> = AtomicPtr::new(std::ptr::null_mut());

thread_local! {
    /// This host thread's stack pointer where it entered the kernel: where `halt` returns
    /// to, and below which the kernel's calls to the host run. A processor of the kernel is
    /// a host thread, so each has its own.
    static ENTERED_FROM: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// Called by `kernel_enter`, on the host thread's stack.
extern "sysv64" fn entered_at(stack: u64) {
    ENTERED_FROM.with(|from| from.set(stack));
}

/// Called on a task's stack of the kernel, which is small: this reads one word of the
/// thread's own and calls nothing. A fault's handler reads it too, to send the thread to
/// `kernel_leave` with it.
pub(crate) extern "sysv64" fn entered_from() -> u64 {
    ENTERED_FROM.with(std::cell::Cell::get)
}

struct Output<'a> {
    write: &'a mut dyn FnMut(&[u8]),
}

extern "sysv64" fn print(text: *const u8, length: u64) {
    let output = OUTPUT.load(Ordering::Acquire);
    if output.is_null() || text.is_null() {
        return;
    }
    // SAFETY: the kernel passes bytes of its own that it keeps until this returns, and
    // `OUTPUT` points at the `Output` of the `run` that this thread is inside.
    unsafe {
        let text = std::slice::from_raw_parts(text, length as usize);
        ((*output).write)(text);
    }
}

/// Says how the pages of the kernel's image are held: how much of it is the image file's and how
/// much was copied, and of the file's pages, how many are in memory as the host's cache and how
/// many were written and are this process's own. Only the copied pages and those own ones are
/// this process's memory; a host that copied the whole image held all of it.
fn tell_image_pages(memory: &Pool, span: u64, from_file: &[Option<u64>]) {
    let view = dsx_memory::VIEW;
    let file = from_file.iter().flatten().count() as u64 * view;
    let copied = span - file.min(span);
    let line = match memory.code_pages(0, span) {
        Ok(pages) => format!(
            "hosted: the kernel's image is {} KiB: {} KiB copied into this process's memory, \
             {} KiB pages of its file, of which {} KiB are in memory as the host's cache and \
             {} KiB were written and are this process's own; this process holds {} KiB of the \
             image, {} KiB less than a copy of all of it\n",
            span >> 10,
            copied >> 10,
            file >> 10,
            pages.cached >> 10,
            pages.own >> 10,
            (copied + pages.own) >> 10,
            span.saturating_sub(copied + pages.own) >> 10,
        ),
        Err(why) => format!("hosted: the pages of the kernel's image cannot be counted: {why}\n"),
    };
    print(line.as_ptr(), line.len() as u64);
}

/// The time of the kernel in this process, found the same way as its output.
static TIME: AtomicPtr<Shared> = AtomicPtr::new(std::ptr::null_mut());

/// The interrupt that tells the kernel bytes for its console wait. Its first processor
/// takes it.
const IRQ_INPUT: u64 = 16;

/// The bytes typed for the kernel's console that it has not taken yet.
static INPUT: Mutex<VecDeque<u8>> = Mutex::new(VecDeque::new());

/// The time of the running kernel, for a thread that is not one of its own: [`give_input`]
/// is called from anywhere, and holds this while it raises the interrupt, so the kernel's
/// time cannot end under it.
static INPUT_TIME: Mutex<Option<Arc<Shared>>> = Mutex::new(None);

/// Gives the kernel's console `bytes`, as if they were typed on it. They wait in this
/// process until the kernel takes them: the kernel that runs now is told at once, and one
/// that starts later is told when it starts. Any thread may call it, as bytes come.
pub fn give_input(bytes: &[u8]) {
    if bytes.is_empty() {
        return;
    }
    INPUT
        .lock()
        .unwrap_or_else(|held| held.into_inner())
        .extend(bytes);
    if let Some(time) = INPUT_TIME
        .lock()
        .unwrap_or_else(|held| held.into_inner())
        .as_ref()
    {
        time.raise(0, IRQ_INPUT);
    }
}

/// The interrupt that asks the kernel to power off. Its first processor takes it.
const IRQ_POWER: u64 = 128;

/// Whether the kernel of this process was asked to power off, for one that has not started yet.
static POWER: AtomicBool = AtomicBool::new(false);

/// Asks the kernel to power off, as pressing a machine's power button does: the guest ends its
/// programs and writes what is not on its disks yet, and [`run`] returns once it has. One that
/// has not started yet is asked when it starts. Any thread may call it.
pub fn ask_power_off() {
    let time = INPUT_TIME.lock().unwrap_or_else(|held| held.into_inner());
    POWER.store(true, Ordering::Release);
    if let Some(time) = time.as_ref() {
        time.raise(0, IRQ_POWER);
    }
}

extern "sysv64" fn input(buffer: *mut u8, capacity: u64) -> u64 {
    if buffer.is_null() {
        return 0;
    }
    let mut waiting = INPUT.lock().unwrap_or_else(|held| held.into_inner());
    let length = waiting.len().min(capacity as usize);
    // SAFETY: the kernel passes `capacity` bytes of its own that it keeps until this
    // returns.
    let buffer = unsafe { room(buffer, length as u64) };
    for (slot, byte) in buffer.iter_mut().zip(waiting.drain(..length)) {
        *slot = byte;
    }
    length as u64
}

/// The interrupt that tells the kernel to look at connections again ([`Links::news`]). Its first
/// processor takes it.
const IRQ_LINK: u64 = 64;

/// The connections of the kernel in this process, found the same way as its output.
static LINKS: AtomicPtr<Links> = AtomicPtr::new(std::ptr::null_mut());

fn links() -> Option<&'static Links> {
    // SAFETY: `LINKS` points at the `Links` of the `run` that the calling thread is inside, which
    // outlives the kernel's call.
    unsafe { LINKS.load(Ordering::Acquire).as_ref() }
}

extern "sysv64" fn link_name(index: u64, name: *mut u8, capacity: u64) -> u64 {
    let Some(known) = links().and_then(|links| links.name(index as usize)) else {
        return 0;
    };
    let length = known.len().min(capacity as usize);
    // SAFETY: the kernel has room for so many bytes there, which are nobody else's.
    unsafe { name.copy_from_nonoverlapping(known.as_ptr(), length) };
    length as u64
}

extern "sysv64" fn link_open(name: *const u8, length: u64) -> i64 {
    // SAFETY: the kernel passes bytes it keeps until this returns.
    let opened = links().map(|links| links.open(unsafe { given(name, length) }));
    match opened {
        Some(Ok(link)) => link as i64,
        // ENOENT: no program of the host has this name.
        _ => -2,
    }
}

extern "sysv64" fn link_state(link: u64) -> u64 {
    links().map_or(crate::links::ENDED | crate::links::BROKEN, |links| {
        links.state(link)
    })
}

extern "sysv64" fn link_space(link: u64, length: *mut u64) -> *mut u8 {
    let (at, room) = links().map_or((std::ptr::null_mut(), 0), |links| links.space(link));
    // SAFETY: the kernel passes a word of its own to be written.
    unsafe { *length = room as u64 };
    at
}

extern "sysv64" fn link_sent(link: u64, length: u64) {
    if let Some(links) = links() {
        links.sent(link, length as usize);
    }
}

extern "sysv64" fn link_waiting(link: u64, length: *mut u64) -> *const u8 {
    let (at, waits) = links().map_or((std::ptr::null(), 0), |links| links.waiting(link));
    // SAFETY: as above.
    unsafe { *length = waits as u64 };
    at
}

extern "sysv64" fn link_taken(link: u64, length: u64) {
    if let Some(links) = links() {
        links.taken(link, length as usize);
    }
}

extern "sysv64" fn link_end(link: u64) {
    if let Some(links) = links() {
        links.end(link);
    }
}

extern "sysv64" fn link_close(link: u64) {
    if let Some(links) = links() {
        links.close(link);
    }
}

extern "sysv64" fn link_news(numbers: *mut u64, capacity: u64) -> u64 {
    // SAFETY: the kernel passes room of its own that nothing else uses meanwhile.
    let numbers = unsafe { std::slice::from_raw_parts_mut(numbers, capacity as usize) };
    links().map_or(0, |links| links.news(numbers) as u64)
}

/// The kernel's pieces of memory are the pieces this process shows side by side.
const _: () = assert!(crate::links::SHARED_PIECE == dsx_memory::VIEW);

extern "sysv64" fn link_share(link: u64, pieces: *const u64, count: u64, cookie: u64) -> i64 {
    // SAFETY: the kernel passes so many words of its own, which it keeps until this returns.
    let pieces = unsafe { std::slice::from_raw_parts(pieces, count as usize) };
    match links().map(|links| links.share(link, pieces, cookie)) {
        Some(Ok(())) => 0,
        Some(Err(error)) => -i64::from(error),
        // EOPNOTSUPP: there is nobody to share with.
        None => -95,
    }
}

extern "sysv64" fn link_shares_gone(cookies: *mut u64, capacity: u64) -> u64 {
    // SAFETY: the kernel passes room of its own that nothing else uses meanwhile.
    let cookies = unsafe { std::slice::from_raw_parts_mut(cookies, capacity as usize) };
    links().map_or(0, |links| links.shares_gone(cookies) as u64)
}

/// Shows pieces of the kernel's memory side by side, for memory the guest shares with a program
/// of the host in this process.
#[cfg(windows)]
fn gather(memory: &Arc<Pool>) -> Option<crate::links::Gather> {
    struct Gathered(dsx_memory::Gathered);
    impl dsx_transport::SharedMemory for Gathered {
        fn as_ptr(&self) -> *mut u8 {
            self.0.as_ptr()
        }
        fn len(&self) -> usize {
            self.0.len()
        }
    }
    let memory = Arc::clone(memory);
    Some(Box::new(move |pieces| {
        let shown = dsx_memory::Gathered::new(&memory, pieces)?;
        Ok(Box::new(Gathered(shown)) as Box<dyn dsx_transport::SharedMemory>)
    }))
}

/// This host shows no memory twice yet, so the guest maps none with the host's programs.
#[cfg(not(windows))]
fn gather(_: &Arc<Pool>) -> Option<crate::links::Gather> {
    None
}

/// The interrupt that tells the kernel to ask for the host's addresses again. Its first processor
/// takes it.
const IRQ_NETWORK: u64 = 256;

/// The networks of the kernel in this process, found the same way as its output.
static NETWORKS: AtomicPtr<Networks> = AtomicPtr::new(std::ptr::null_mut());

/// One of the host's addresses, as `struct hosted_network` has it.
#[repr(C)]
#[derive(Clone, Copy)]
struct NetworkWords {
    bytes: [u8; 16],
    index: u32,
    mtu: u32,
    prefix: u8,
    ipv6: u8,
    flags: u16,
    name: [u8; 16],
}

const NETWORK_TEMPORARY: u16 = 1;
const NETWORK_DEPRECATED: u16 = 2;

impl NetworkWords {
    fn of(network: &Network, name: &str) -> Self {
        let mut bytes = [0; 16];
        match network.address {
            IpAddr::V4(it) => bytes[..4].copy_from_slice(&it.octets()),
            IpAddr::V6(it) => bytes = it.octets(),
        }
        // A zero ends the name.
        let mut place = [0; 16];
        let length = name.len().min(place.len() - 1);
        place[..length].copy_from_slice(&name.as_bytes()[..length]);
        let flag = |is: bool, flag| if is { flag } else { 0 };
        Self {
            bytes,
            index: network.index,
            mtu: network.mtu,
            prefix: network.prefix,
            ipv6: network.address.is_ipv6().into(),
            flags: flag(network.temporary, NETWORK_TEMPORARY)
                | flag(network.deprecated, NETWORK_DEPRECATED),
            name: place,
        }
    }
}

/// Writes as many of the host's addresses as there is room for. How many there are.
extern "sysv64" fn networks(to: *mut NetworkWords, room: u64) -> u64 {
    // SAFETY: `NETWORKS` points at the `Networks` of the `run` that the calling thread is inside,
    // which outlives the kernel's call.
    let found = unsafe { NETWORKS.load(Ordering::Acquire).as_ref() }
        .map(Networks::now)
        .unwrap_or_default();
    for (at, (network, name)) in found.iter().take(room as usize).enumerate() {
        // SAFETY: the kernel passes room of its own for so many.
        unsafe { to.add(at).write(NetworkWords::of(network, name)) };
    }
    found.len() as u64
}

/// An address of the network, as `struct hosted_address` has it.
#[repr(C)]
#[derive(Clone, Copy)]
struct Address {
    bytes: [u8; 16],
    scope: u32,
    port: u16,
    ipv6: u16,
}

impl Address {
    fn get(&self) -> SocketAddr {
        if self.ipv6 != 0 {
            SocketAddrV6::new(self.bytes.into(), self.port, 0, self.scope).into()
        } else {
            let [a, b, c, d, ..] = self.bytes;
            (Ipv4Addr::new(a, b, c, d), self.port).into()
        }
    }

    fn of(address: SocketAddr) -> Self {
        let mut bytes = [0; 16];
        let mut scope = 0;
        // A socket for both kinds says the one in terms of the other.
        let ip = address.ip().to_canonical();
        let address = match ip {
            IpAddr::V4(_) => (ip, address.port()).into(),
            IpAddr::V6(_) => address,
        };
        match address {
            SocketAddr::V4(it) => bytes[..4].copy_from_slice(&it.ip().octets()),
            SocketAddr::V6(it) => {
                bytes = it.ip().octets();
                scope = it.scope_id();
            }
        }
        Self {
            bytes,
            scope,
            port: address.port(),
            ipv6: address.is_ipv6().into(),
        }
    }
}

/// EACCES, for a process the host gives no socket.
const NO_SOCKET: i64 = -13;

extern "sysv64" fn socket_connect(thread: u64, from: *const Address, to: *const Address) -> i64 {
    // SAFETY: the kernel passes addresses it keeps until this returns, and null for none.
    let (from, to) = unsafe { (from.as_ref(), (*to).get()) };
    let (Some(links), Some(spaces), Some(thread)) = (links(), spaces(), thread.checked_sub(1))
    else {
        return NO_SOCKET;
    };
    let Ok(socket) = spaces.socket(thread, to.is_ipv6(), false) else {
        return NO_SOCKET;
    };
    match links.connect(socket, from.map(Address::get), to) {
        Ok(link) => link as i64,
        Err(error) => -i64::from(error),
    }
}

/// This side's address. -ENOTCONN while there is none.
extern "sysv64" fn socket_here(link: u64, here: *mut Address) -> i64 {
    let Some(known) = links().and_then(|links| links.here(link)) else {
        return -107;
    };
    // SAFETY: the kernel passes room of its own to be written.
    unsafe { *here = Address::of(known) };
    0
}

extern "sysv64" fn datagram_open(thread: u64, at: *const Address, wanted: u64) -> i64 {
    // SAFETY: the kernel passes an address it keeps until this returns.
    let at = unsafe { (*at).get() };
    let (Some(links), Some(spaces), Some(thread)) = (links(), spaces(), thread.checked_sub(1))
    else {
        return NO_SOCKET;
    };
    let Ok(socket) = spaces.socket(thread, at.is_ipv6(), true) else {
        return NO_SOCKET;
    };
    let wanted = Wanted {
        exact: wanted & 1 != 0,
        shared: wanted & 2 != 0,
        ipv6_alone: wanted & 4 != 0,
    };
    match links.datagrams(socket, at, wanted) {
        Ok(link) => link as i64,
        Err(error) => -i64::from(error),
    }
}

extern "sysv64" fn datagram_peer(link: u64, to: *const Address) -> i64 {
    // SAFETY: the kernel passes an address it keeps until this returns, or null for none.
    let to = unsafe { to.as_ref() }.map(Address::get);
    links()
        .map_or(Ok(()), |links| links.peer(link, to))
        .map_or_else(|error| -i64::from(error), |()| 0)
}

extern "sysv64" fn datagram_send(
    link: u64,
    to: *const Address,
    bytes: *const u8,
    length: u64,
) -> i64 {
    // SAFETY: the kernel passes an address and bytes it keeps until this returns, and null for
    // no address.
    let (to, bytes) = unsafe {
        (
            to.as_ref().map(Address::get),
            std::slice::from_raw_parts(bytes, length as usize),
        )
    };
    links()
        .map_or(Ok(()), |links| links.send(link, to, bytes))
        .map_or_else(|error| -i64::from(error), |()| 0)
}

extern "sysv64" fn datagram_receive(link: u64, to: *mut u8, room: u64, from: *mut Address) -> i64 {
    // SAFETY: the kernel passes room of its own that nothing else uses meanwhile.
    let to = unsafe { std::slice::from_raw_parts_mut(to, room as usize) };
    match links().map(|links| links.receive(link, to)) {
        Some(Ok((length, whose))) => {
            // SAFETY: as above.
            unsafe { *from = Address::of(whose) };
            length as i64
        }
        Some(Err(error)) => -i64::from(error),
        None => -i64::from(crate::datagrams::AGAIN),
    }
}

extern "sysv64" fn datagram_group(link: u64, group: *const Address, join: u64) -> i64 {
    // SAFETY: the kernel passes an address it keeps until this returns.
    let group = unsafe { *group };
    links()
        .map_or(Ok(()), |links| {
            links.group(link, group.get().ip(), group.scope, join != 0)
        })
        .map_or_else(|error| -i64::from(error), |()| 0)
}

extern "sysv64" fn socket_bind(thread: u64, at: *const Address, ipv6_alone: u64) -> i64 {
    // SAFETY: the kernel passes an address it keeps until this returns.
    let at = unsafe { (*at).get() };
    let (Some(links), Some(spaces), Some(thread)) = (links(), spaces(), thread.checked_sub(1))
    else {
        return NO_SOCKET;
    };
    let Ok(socket) = spaces.socket(thread, at.is_ipv6(), false) else {
        return NO_SOCKET;
    };
    match links.bind(socket, at, ipv6_alone != 0) {
        Ok(place) => place as i64,
        Err(error) => -i64::from(error),
    }
}

/// A socket of the guest thread's process for who comes to `place` next.
fn socket_for(links: &Links, thread: u64, place: u64) -> Option<usize> {
    let ipv6 = links.ipv6(place)?;
    spaces()?.socket(thread.checked_sub(1)?, ipv6, false).ok()
}

extern "sysv64" fn socket_listen(thread: u64, place: u64, backlog: u64) -> i64 {
    let Some(links) = links() else {
        return NO_SOCKET;
    };
    let Some(socket) = socket_for(links, thread, place) else {
        return NO_SOCKET;
    };
    links
        .listen(place, socket, backlog.try_into().unwrap_or(i32::MAX))
        .map_or_else(|error| -i64::from(error), |()| 0)
}

extern "sysv64" fn proxy_open(thread: u64) -> i64 {
    let (Some(links), Some(spaces), Some(thread)) = (links(), spaces(), thread.checked_sub(1))
    else {
        return NO_SOCKET;
    };
    (spaces.proxy(thread))
        .and_then(|(pipe, fetch)| links.through(pipe, fetch))
        .map_or(NO_SOCKET, |link| link as i64)
}

extern "sysv64" fn names_open(thread: u64, datagrams: u64) -> i64 {
    let (Some(links), Some(spaces), Some(thread)) = (links(), spaces(), thread.checked_sub(1))
    else {
        return NO_SOCKET;
    };
    (spaces.names(thread, datagrams != 0))
        .and_then(|pipe| links.over(pipe))
        .map_or(NO_SOCKET, |link| link as i64)
}

/// An echo request of ICMP, or what came back for one, as the kernel's `struct hosted_echo` lays
/// it out.
#[repr(C)]
struct Echo {
    peer: Address,
    target: Address,
    sequence: u16,
    ttl: u8,
    tos: u8,
    dont_fragment: u8,
    kind: u8,
    code: u8,
    options_length: u8,
    info: u32,
    room: u32,
    options: [u8; OPTIONS],
}

/// The host's side of echo requests of IPv4 or of IPv6 (`ipv6`) for the guest thread `thread`
/// (counted from 1): a handle that its process opens, so that to the host it is that program
/// that sends them.
fn asker(thread: u64, ipv6: bool) -> Result<Box<dyn crate::echoes::Asker>, i32> {
    let (Some(spaces), Some(thread)) = (spaces(), thread.checked_sub(1)) else {
        return Err(-NO_SOCKET as i32);
    };
    let handle = spaces.echoes(thread, ipv6).map_err(|_| -NO_SOCKET as i32)?;
    crate::echoes::asker(handle, ipv6)
}

extern "sysv64" fn echo_open(thread: u64, ipv6: u64) -> i64 {
    let Some(links) = links() else {
        return NO_SOCKET;
    };
    match asker(thread, ipv6 != 0) {
        Ok(asker) => links.echoes(asker) as i64,
        Err(error) => -i64::from(error),
    }
}

extern "sysv64" fn echo_send(
    link: u64,
    thread: u64,
    echo: *const Echo,
    bytes: *const u8,
    length: u64,
) -> i64 {
    // SAFETY: the kernel passes a request and bytes it keeps until this returns.
    let (echo, bytes) = unsafe { (&*echo, std::slice::from_raw_parts(bytes, length as usize)) };
    let request = Request {
        to: echo.peer.get(),
        sequence: echo.sequence,
        hops: echo.ttl,
        tos: echo.tos,
        whole: echo.dont_fragment != 0,
        options: echo.options,
        options_length: usize::from(echo.options_length).min(OPTIONS),
        room: echo.room as usize,
    };
    let ipv6 = request.to.is_ipv6();
    links()
        .map_or(Ok(()), |links| {
            links.echo(link, &request, bytes, &mut || asker(thread, ipv6))
        })
        .map_or_else(|error| -i64::from(error), |()| 0)
}

extern "sysv64" fn echo_receive(link: u64, echo: *mut Echo, to: *mut u8, room: u64) -> i64 {
    let came = match links().map(|links| links.echoed(link)) {
        Some(Ok(came)) => came,
        Some(Err(error)) => return -i64::from(error),
        None => return -i64::from(crate::echoes::AGAIN),
    };
    let (kind, code, info) = match came.what {
        What::Reply => (What::reply_kind(came.to.is_ipv6()), 0, 0),
        What::Error { kind, code, info } => (kind, code, info),
    };
    let length = came.bytes.len().min(room as usize);
    let mut options = [0; OPTIONS];
    let carried = came.options.len().min(OPTIONS);
    options[..carried].copy_from_slice(&came.options[..carried]);
    // SAFETY: the kernel passes room of its own that nothing else uses meanwhile, `room` bytes
    // of it for the answer's.
    unsafe {
        std::ptr::copy_nonoverlapping(came.bytes.as_ptr(), to, length);
        *echo = Echo {
            peer: Address::of(came.from),
            target: Address::of(came.to),
            sequence: came.sequence,
            ttl: came.hops,
            tos: 0,
            dont_fragment: 0,
            kind,
            code,
            options_length: carried as u8,
            info,
            room: 0,
            options,
        };
    }
    length as i64
}

extern "sysv64" fn socket_accept(thread: u64, place: u64, from: *mut Address) -> i64 {
    let nobody = -i64::from(crate::listens::AGAIN);
    let Some(links) = links().filter(|links| links.state(place) & BYTES != 0) else {
        return nobody;
    };
    let Some(socket) = socket_for(links, thread, place) else {
        return NO_SOCKET;
    };
    match links.accept(place, socket) {
        Ok((link, whose)) => {
            // SAFETY: the kernel passes room of its own to be written.
            unsafe { *from = Address::of(whose) };
            link as i64
        }
        Err(error) => -i64::from(error),
    }
}

extern "sysv64" fn link_error(link: u64) -> i64 {
    links().map_or(0, |links| links.error(link).into())
}

extern "sysv64" fn link_counts(link: u64, came: *mut u64, waits: *mut u64) {
    let counts = links().map_or((0, 0), |links| links.counts(link));
    // SAFETY: the kernel passes words of its own to be written.
    unsafe {
        *came = counts.0 as u64;
        *waits = counts.1 as u64;
    }
}

extern "sysv64" fn link_finish(link: u64) {
    if let Some(links) = links() {
        links.finish(link);
    }
}

extern "sysv64" fn link_set(link: u64, which: u64, value: u64) {
    let setting = match which {
        1 => Setting::NoDelay(value != 0),
        2 => Setting::KeepAlive((value != 0).then_some(KeepAlive {
            quiet: value as u32,
            again: u32::from((value >> 32) as u16),
            questions: u32::from((value >> 48) as u8),
        })),
        3 => Setting::Reset,
        4 => Setting::Whole(value != 0),
        5 => Setting::Broadcast(value != 0),
        6 | 7 => Setting::Group(Group {
            ipv6: which == 7,
            network: value as u32,
            hops: (value >> 32) as u8,
            here: value >> 40 != 0,
        }),
        _ => return,
    };
    if let Some(links) = links() {
        links.set(link, setting);
    }
}

fn time() -> Option<&'static Shared> {
    // SAFETY: `TIME` points at the `Shared` of the `run` that the calling thread is inside,
    // which outlives the kernel's call.
    unsafe { TIME.load(Ordering::Acquire).as_ref() }
}

extern "sysv64" fn clock() -> u64 {
    time().map_or(0, Shared::clock)
}

/// Nanoseconds since 1970 began by the host's own clock, 0 when it is set before then.
extern "sysv64" fn wall_clock() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .and_then(|since| u64::try_from(since.as_nanos()).ok())
        .unwrap_or(0)
}

extern "sysv64" fn timer(nanoseconds: u64) {
    if let Some(time) = time() {
        time.timer(nanoseconds);
    }
}

extern "sysv64" fn idle() {
    if let Some(time) = time() {
        time.idle();
    }
}

/// The address spaces of the kernel in this process, found the same way as its output.
static SPACES: AtomicPtr<&'static dyn Spaces> = AtomicPtr::new(std::ptr::null_mut());

fn spaces() -> Option<&'static dyn Spaces> {
    // SAFETY: `SPACES` points at the reference that the `run_with` the calling thread is
    // inside keeps until the kernel has halted.
    unsafe { SPACES.load(Ordering::Acquire).as_ref().copied() }
}

/// The host's folders the kernel in this process has, found the same way as its output.
static FOLDERS: AtomicPtr<Folders> = AtomicPtr::new(std::ptr::null_mut());

/// What `call` answers, as the kernel takes it: the value, or the error's number, negative.
fn with_folders(call: impl FnOnce(&Folders) -> Result<u64, Errno>) -> i64 {
    const ENODEV: i64 = 19;
    // SAFETY: `FOLDERS` points at the value that the `run_with` the calling thread is inside
    // keeps until the kernel has halted.
    let Some(folders) = (unsafe { FOLDERS.load(Ordering::Acquire).as_ref() }) else {
        return -ENODEV;
    };
    match call(folders) {
        Ok(value) => value as i64,
        Err(why) => -i64::from(why),
    }
}

/// Has `length` bytes from `at` be there, if they are the kernel's memory. This process's code
/// need not ask: its touch is answered by [`touched`]. A call of the host fails instead.
fn ready(at: *const u8, length: u64) {
    if let Some(mapped) = mapped() {
        if let Some(at) = (at as u64).checked_sub(mapped.memory.address(0) as u64) {
            // Outside of the memory there is nothing to do, and a host that has no more to give
            // refuses the call these bytes are for.
            let _ = mapped.memory.commit(at, length);
        }
    }
}

/// Whether a read or a write at `address` that the host refused can be done now, as the kernel's
/// memory is committed when it is first touched.
///
/// The host reports the touch on the stack of the thread, at `stack`, and needs more of it than
/// the kernel's stacks have to spare. So the kernel has its memory committed as it allocates it,
/// and in a debug build a touch from one of its stacks that comes first is the fault it would
/// be if the stack had no room.
#[cfg(windows)]
pub(crate) fn touched(address: u64, stack: u64) -> bool {
    mapped().is_some_and(|mapped| {
        let own = mapped.memory.holds(stack);
        !(own && cfg!(debug_assertions)) && mapped.memory.touched(address)
    })
}

/// Whether what the host wrote on the thread's stack when its code was at `stack`, down to `here`,
/// went past the end of one of the kernel's stacks, into memory that is something else's.
#[cfg(windows)]
pub(crate) fn passed_the_stack(stack: u64, here: u64) -> bool {
    /// A kernel stack is this long, at a multiple of it in the kernel's memory.
    const STACK: u64 = 16 << 10;
    /// What the host's handler takes itself below `here`.
    const HANDLER: u64 = 2 << 10;
    mapped().is_some_and(|mapped| {
        let at = stack.wrapping_sub(mapped.memory.address(0) as u64);
        mapped.memory.holds(stack) && here.saturating_sub(HANDLER) < stack - at % STACK
    })
}

/// The `length` bytes of the kernel's own at `at`, for as long as its call lasts.
///
/// # Safety
///
/// The kernel keeps them and does not write them until its call returns.
unsafe fn given<'a>(at: *const u8, length: u64) -> &'a [u8] {
    ready(at, length);
    // SAFETY: the caller's contract.
    unsafe { std::slice::from_raw_parts(at, length as usize) }
}

/// As [`given`], for bytes the host writes.
///
/// # Safety
///
/// The kernel keeps them and does not use them until its call returns.
unsafe fn room<'a>(at: *mut u8, length: u64) -> &'a mut [u8] {
    ready(at, length);
    // SAFETY: the caller's contract.
    unsafe { std::slice::from_raw_parts_mut(at, length as usize) }
}

extern "sysv64" fn folder_find(name: *const u8, length: u64) -> i64 {
    with_folders(|folders| {
        // SAFETY: the kernel passes bytes it keeps until this returns.
        let name = unsafe { given(name, length) };
        folders
            .find(&String::from_utf8_lossy(name))
            .map(|number| number as u64)
    })
}

extern "sysv64" fn folder_space(folder: u64, total: *mut u64, free: *mut u64) -> i64 {
    with_folders(|folders| {
        let space = folders.space(folder as usize)?;
        // SAFETY: the kernel passes two words of its own to be written.
        unsafe {
            *total = space.0;
            *free = space.1;
        }
        Ok(0)
    })
}

extern "sysv64" fn file_look(folder: u64, path: *const u8, length: u64, about: *mut About) -> i64 {
    with_folders(|folders| {
        // SAFETY: the kernel passes bytes it keeps until this returns.
        let found = folders.look(folder as usize, unsafe { given(path, length) })?;
        // SAFETY: the kernel passes a structure of its own to be written.
        unsafe { *about = found };
        Ok(0)
    })
}

extern "sysv64" fn file_open(
    folder: u64,
    path: *const u8,
    length: u64,
    how: u64,
    about: *mut About,
    open: *mut u64,
) -> i64 {
    with_folders(|folders| {
        // SAFETY: the kernel passes bytes it keeps until this returns.
        let path = unsafe { given(path, length) };
        let (number, found) = folders.open(folder as usize, path, how as u32)?;
        // SAFETY: the kernel passes a structure and a word of its own to be written.
        unsafe {
            *about = found;
            *open = number;
        }
        Ok(0)
    })
}

extern "sysv64" fn file_close(open: u64) {
    with_folders(|folders| {
        folders.close(open);
        Ok(0)
    });
}

extern "sysv64" fn file_about(open: u64, about: *mut About) -> i64 {
    with_folders(|folders| {
        let found = folders.about(open)?;
        // SAFETY: the kernel passes a structure of its own to be written.
        unsafe { *about = found };
        Ok(0)
    })
}

extern "sysv64" fn file_read(open: u64, at: u64, bytes: *mut u8, length: u64) -> i64 {
    with_folders(|folders| {
        // SAFETY: the kernel passes room of its own that nothing else uses meanwhile.
        let read = folders.read(open, at, unsafe { room(bytes, length) })?;
        Ok(read as u64)
    })
}

extern "sysv64" fn file_list(open: u64, from: u64, names: *mut u8, length: u64) -> i64 {
    with_folders(|folders| {
        // SAFETY: the kernel passes room of its own that nothing else uses meanwhile.
        let written = folders.list(open, from, unsafe { room(names, length) })?;
        Ok(written as u64)
    })
}

extern "sysv64" fn file_write(open: u64, at: u64, bytes: *const u8, length: u64) -> i64 {
    with_folders(|folders| {
        // SAFETY: the kernel passes bytes it keeps until this returns.
        let written = folders.write(open, at, unsafe { given(bytes, length) })?;
        Ok(written as u64)
    })
}

extern "sysv64" fn file_resize(open: u64, size: u64) -> i64 {
    with_folders(|folders| folders.resize(open, size).map(|()| 0))
}

extern "sysv64" fn file_sync(open: u64) -> i64 {
    with_folders(|folders| folders.sync(open).map(|()| 0))
}

extern "sysv64" fn file_make(
    folder: u64,
    path: *const u8,
    length: u64,
    kind: u64,
    about: *mut About,
) -> i64 {
    with_folders(|folders| {
        // SAFETY: the kernel passes bytes it keeps until this returns.
        let path = unsafe { given(path, length) };
        let made = folders.make(folder as usize, path, kind as u32)?;
        // SAFETY: the kernel passes a structure of its own to be written.
        unsafe { *about = made };
        Ok(0)
    })
}

extern "sysv64" fn file_remove(folder: u64, path: *const u8, length: u64, kind: u64) -> i64 {
    with_folders(|folders| {
        // SAFETY: the kernel passes bytes it keeps until this returns.
        let path = unsafe { given(path, length) };
        folders
            .remove(folder as usize, path, kind as u32)
            .map(|()| 0)
    })
}

extern "sysv64" fn file_rename(
    folder: u64,
    from: *const u8,
    from_length: u64,
    to: *const u8,
    to_length: u64,
    replace: u64,
) -> i64 {
    with_folders(|folders| {
        // SAFETY: the kernel passes bytes it keeps until this returns.
        let (from, to) = unsafe { (given(from, from_length), given(to, to_length)) };
        folders
            .rename(folder as usize, from, to, replace != 0)
            .map(|()| 0)
    })
}

extern "sysv64" fn file_set_times(
    folder: u64,
    path: *const u8,
    length: u64,
    id: u64,
    read: i64,
    changed: i64,
) -> i64 {
    with_folders(|folders| {
        // SAFETY: the kernel passes bytes it keeps until this returns.
        let path = unsafe { given(path, length) };
        // The least number says that the time is to stay.
        let [read, changed] = [read, changed].map(|time| (time != i64::MIN).then_some(time));
        folders
            .set_times(folder as usize, path, id, read, changed)
            .map(|()| 0)
    })
}

extern "sysv64" fn file_set_read_only(
    folder: u64,
    path: *const u8,
    length: u64,
    id: u64,
    on: u64,
) -> i64 {
    with_folders(|folders| {
        // SAFETY: the kernel passes bytes it keeps until this returns.
        let path = unsafe { given(path, length) };
        folders
            .set_read_only(folder as usize, path, id, on != 0)
            .map(|()| 0)
    })
}

extern "sysv64" fn file_is_spelled(folder: u64, path: *const u8, length: u64) -> i64 {
    with_folders(|folders| {
        // SAFETY: the kernel passes bytes it keeps until this returns.
        let path = unsafe { given(path, length) };
        folders.is_spelled(folder as usize, path).map(u64::from)
    })
}

extern "sysv64" fn file_reserve(open: u64, at: u64, length: u64) -> i64 {
    with_folders(|folders| folders.reserve(open, at, length).map(|()| 0))
}

extern "sysv64" fn file_clear(open: u64, at: u64, length: u64) -> i64 {
    with_folders(|folders| folders.clear(open, at, length).map(|()| 0))
}

/// The pages of files the kernel in this process has, found the same way as its output.
#[cfg(windows)]
static SHOWN: AtomicPtr<Shown> = AtomicPtr::new(std::ptr::null_mut());

#[cfg(windows)]
fn shown() -> Option<&'static Shown> {
    // SAFETY: `SHOWN` points at the value that the `run_with` the calling thread is inside
    // keeps until the kernel has halted.
    unsafe { SHOWN.load(Ordering::Acquire).as_ref() }
}

#[cfg(windows)]
extern "sysv64" fn file_show(open: u64, name: u64, from: u64, at: u64, write: u64) -> i64 {
    with_folders(|folders| {
        folders.with_file(open, |file| match shown() {
            Some(shown) => shown.show(name, file, from, at, write != 0),
            None => Err(io::ErrorKind::Unsupported.into()),
        })
    })
}

#[cfg(windows)]
extern "sysv64" fn file_hide(at: u64) {
    if let (Some(shown), Some(spaces)) = (shown(), spaces()) {
        // The host takes a view of its own away whenever it is asked. Should it not, showing
        // the next file in this place fails for the same reason, and the kernel hears that.
        let _ = shown.hide(at, spaces);
    }
}

// A host without room for files is not asked: `file_room` is 0.
#[cfg(not(windows))]
extern "sysv64" fn file_show(_open: u64, _name: u64, _from: u64, _at: u64, _write: u64) -> i64 {
    const ENODEV: i64 = 19;
    -ENODEV
}

#[cfg(not(windows))]
extern "sysv64" fn file_hide(_at: u64) {}

extern "sysv64" fn fault_continue(from: u64, to: u64, at: u64) {
    crate::fault::go_on(from, to, at);
}

extern "sysv64" fn interrupt_entry(entry: u64, on: u64, out: u64, flags: u64, ret: u64) {
    crate::interrupt::told(entry, on, out, flags, ret);
}

/// The range of addresses the kernel maps its own memory in a second time, and the memory.
///
/// The kernel's code is code of this process, so an address the kernel maps a page at has to
/// show that page in this process: the kernel says so when it has changed its tables.
struct Mapped {
    window: Window,
    memory: Arc<Pool>,
}

static MAPPED: AtomicPtr<Mapped> = AtomicPtr::new(std::ptr::null_mut());

fn mapped() -> Option<&'static Mapped> {
    // SAFETY: `MAPPED` points at the value that the `run_with` the calling thread is inside
    // keeps until the kernel has halted.
    unsafe { MAPPED.load(Ordering::Acquire).as_ref() }
}

/// 1 when the `pages` pages of the kernel's memory from byte `at` are at `address` now, 0
/// when the host could not put them there or the kernel asked for what it does not have.
extern "sysv64" fn kernel_map(address: u64, pages: u64, at: u64, access: u32) -> u64 {
    let Some(mapped) = mapped() else {
        return 0;
    };
    let shown = address
        .checked_sub(mapped.window.address() as u64)
        .zip(pages.checked_mul(dsx_memory::PAGE))
        .is_some_and(|(place, len)| {
            let access = Access {
                read: true,
                write: access & ACCESS_WRITE != 0,
                execute: access & ACCESS_EXECUTE != 0,
            };
            // A touch through the window is not one the pool hears of.
            mapped.memory.commit(at, len).is_ok()
                && (mapped.window)
                    .show(place, &mapped.memory, at, len, access)
                    .is_ok()
        });
    u64::from(shown)
}

/// 1 when the host has back the memory of the kernel's `len` bytes from byte `at`.
extern "sysv64" fn memory_free(at: u64, len: u64) -> u64 {
    let Some(mapped) = mapped() else {
        return 0;
    };
    #[cfg(windows)]
    {
        let Ok(gone) = mapped.memory.give_back(at, len) else {
            return 0;
        };
        // The processes that have one of those pieces let go of it too.
        if let (Some(spaces), false) = (spaces(), gone.is_empty()) {
            spaces.pieces_gone(&gone);
        }
        1
    }
    #[cfg(not(windows))]
    u64::from(mapped.memory.discard(at, len).is_ok())
}

/// Has `length` bytes of the kernel's memory from byte `at` be there before it touches them.
extern "sysv64" fn memory_commit(at: u64, length: u64) {
    if let Some(mapped) = mapped() {
        // A host that has no more to give refuses the kernel's touch, which ends it.
        let _ = mapped.memory.commit(at, length);
    }
}

/// 1 when the host's own source of random bytes filled `words`.
extern "sysv64" fn random(words: *mut u64, count: u64) -> u64 {
    let Some(len) = usize::try_from(count)
        .ok()
        .and_then(|count| count.checked_mul(size_of::<u64>()))
    else {
        return 0;
    };
    // SAFETY: the kernel gives `count` words of its own memory that nothing else uses during
    // the call, and any bytes are a word.
    let bytes = unsafe { room(words.cast::<u8>(), len as u64) };
    u64::from(getrandom::getrandom(bytes).is_ok())
}

extern "sysv64" fn kernel_unmap(address: u64, pages: u64) {
    let Some(mapped) = mapped() else {
        return;
    };
    if let Some((place, len)) = address
        .checked_sub(mapped.window.address() as u64)
        .zip(pages.checked_mul(dsx_memory::PAGE))
    {
        // A range that is not in the window has nothing shown in it.
        let _ = mapped.window.hide(place, len);
    }
}

extern "sysv64" fn space_open(queue_at: u64, queue_pages: u64) -> u64 {
    // A space is never 0 to the kernel, so a host's own numbering goes up by one.
    spaces()
        .and_then(|spaces| spaces.open(queue_at, queue_pages))
        .and_then(|space| space.checked_add(1))
        .unwrap_or(0)
}

extern "sysv64" fn space_close(space: u64, shared: u64) {
    if let (Some(spaces), Some(space)) = (spaces(), space.checked_sub(1)) {
        spaces.close(space, shared != 0);
    }
}

extern "sysv64" fn page_bring(at: u64, thread: u64) {
    if let Some(spaces) = spaces() {
        spaces.bring(at, thread.checked_sub(1));
    }
}

extern "sysv64" fn page_reach(at: u64, bytes: *mut u8, length: u64, write: u64) -> u64 {
    let Some(spaces) = spaces() else {
        return 0;
    };
    // The bytes are the kernel's, which it keeps and does not otherwise use during the call.
    ready(bytes, length);
    // SAFETY: the kernel passes `length` bytes of its own at `bytes`, for reading or writing as
    // `write` says.
    u64::from(unsafe { spaces.own_bytes(at, bytes, length, write != 0) })
}

extern "sysv64" fn page_copy(to: u64, from: u64, thread: u64) -> u64 {
    let Some(spaces) = spaces() else {
        return 0;
    };
    u64::from(match thread.checked_sub(1) {
        Some(thread) => spaces.own_copy(to, from, thread),
        None => spaces.own_copy_beside(to, from),
    })
}

extern "sysv64" fn page_copy_for(to: u64, from: u64, space: u64) -> u64 {
    let (Some(spaces), Some(space)) = (spaces(), space.checked_sub(1)) else {
        return 0;
    };
    u64::from(spaces.own_copy_for(to, from, space))
}

extern "sysv64" fn page_home(at: u64, space: u64, guest: u64) -> u64 {
    let (Some(spaces), Some(space)) = (spaces(), space.checked_sub(1)) else {
        return 0;
    };
    u64::from(spaces.own_home(at, space, guest))
}

extern "sysv64" fn piece_own(at: u64, space: u64) {
    if let Some(spaces) = spaces() {
        spaces.own_piece(at, space.checked_sub(1));
    }
}

extern "sysv64" fn user_word(
    thread: u64,
    address: u64,
    op: u64,
    operand: u64,
    expected: u64,
) -> u64 {
    let (Some(spaces), Some(thread)) = (spaces(), thread.checked_sub(1)) else {
        return 0;
    };
    let Ok(op) = u32::try_from(op) else {
        return 0;
    };
    spaces
        .user_word(thread, address, op, operand as u32, expected as u32)
        .map_or(0, |old| 1 << 32 | u64::from(old))
}

extern "sysv64" fn page_drop(at: u64, pages: u64) {
    if let Some(spaces) = spaces() {
        spaces.drop_pages(at, pages);
    }
}

extern "sysv64" fn space_map(space: u64, guest: u64, pages: u64, at: u64, access: u32) {
    if let (Some(spaces), Some(space)) = (spaces(), space.checked_sub(1)) {
        let access = Access {
            read: access & ACCESS_READ != 0,
            write: access & ACCESS_WRITE != 0,
            execute: access & ACCESS_EXECUTE != 0,
        };
        spaces.map(space, guest, pages, at, access);
    }
}

extern "sysv64" fn space_unmap(space: u64, guest: u64, pages: u64) {
    if let (Some(spaces), Some(space)) = (spaces(), space.checked_sub(1)) {
        spaces.unmap(space, guest, pages);
    }
}

extern "sysv64" fn space_settle(space: u64) {
    if let (Some(spaces), Some(space)) = (spaces(), space.checked_sub(1)) {
        spaces.settle(space);
    }
}

extern "sysv64" fn space_pass(from: u64, to: u64, thread: u64) {
    if let (Some(spaces), Some(from), Some(to), Some(thread)) = (
        spaces(),
        from.checked_sub(1),
        to.checked_sub(1),
        thread.checked_sub(1),
    ) {
        spaces.pass(from, to, thread);
    }
}

extern "sysv64" fn guest_open(space: u64) -> u64 {
    spaces()
        .zip(space.checked_sub(1))
        .and_then(|(spaces, space)| spaces.thread_open(space))
        .and_then(|thread| thread.checked_add(1))
        .unwrap_or(0)
}

extern "sysv64" fn guest_close(thread: u64) {
    if let (Some(spaces), Some(thread)) = (spaces(), thread.checked_sub(1)) {
        spaces.thread_close(thread);
    }
}

/// # Safety
///
/// `registers` and `left` are the kernel's own, valid until this returns.
unsafe extern "sysv64" fn guest_run(
    thread: u64,
    registers: *mut Registers,
    set: u64,
    left: *mut LeftWords,
) {
    let why = match (spaces(), thread.checked_sub(1), time()) {
        (Some(spaces), Some(thread), Some(time)) => {
            // SAFETY: the kernel keeps the registers until this returns.
            let registers = unsafe { &mut *registers };
            spaces.run(processor(), thread, registers, set != 0, time.waiting())
        }
        _ => Left::Gone,
    };
    let words = match why {
        Left::Syscall => LeftWords {
            reason: LEFT_SYSCALL,
            address: 0,
            detail: 0,
        },
        Left::Memory { address, access } => LeftWords {
            reason: LEFT_MEMORY,
            address,
            detail: u64::from(
                (if access.read { ACCESS_READ } else { 0 })
                    | (if access.write { ACCESS_WRITE } else { 0 })
                    | (if access.execute { ACCESS_EXECUTE } else { 0 }),
            ),
        },
        Left::Fault { vector } => LeftWords {
            reason: LEFT_FAULT,
            address: 0,
            detail: vector,
        },
        Left::Interrupt => LeftWords {
            reason: LEFT_INTERRUPT,
            address: 0,
            detail: 0,
        },
        Left::Gone => LeftWords {
            reason: LEFT_GONE,
            address: 0,
            detail: 0,
        },
    };
    // SAFETY: the kernel gave a place of its own for the answer.
    unsafe { left.write(words) };
}

/// # Safety
///
/// `registers` are the kernel's own, valid until this returns.
unsafe extern "sysv64" fn guest_registers(thread: u64, registers: *mut Registers) -> u64 {
    match (spaces(), thread.checked_sub(1)) {
        // SAFETY: the kernel keeps the registers until this returns.
        (Some(spaces), Some(thread)) => {
            u64::from(spaces.registers(thread, unsafe { &mut *registers }))
        }
        _ => 0,
    }
}

/// The area's length, or 0 when there is none; `features` is written with the parts it has.
///
/// # Safety
///
/// `features` is the kernel's own word, valid until this returns.
unsafe extern "sysv64" fn guest_extended(
    thread: u64,
    at: u64,
    capacity: u64,
    features: *mut u64,
) -> u64 {
    let Some((len, parts)) = spaces()
        .zip(thread.checked_sub(1))
        .and_then(|(spaces, thread)| spaces.extended(thread, at, capacity))
    else {
        return 0;
    };
    // SAFETY: the kernel gave a place of its own for the answer.
    unsafe { features.write(parts) };
    len
}

extern "sysv64" fn guest_set_extended(thread: u64, at: u64, len: u64) -> u64 {
    match (spaces(), thread.checked_sub(1)) {
        (Some(spaces), Some(thread)) => u64::from(spaces.set_extended(thread, at, len)),
        _ => 0,
    }
}

/// An interrupt waits for the kernel's `processor`: a thread whose code runs on it is brought
/// back for it, and the processor is brought to it if it runs the kernel's own code. The
/// kernel's timer calls this from its own thread.
pub(crate) fn interrupted(processor: usize) {
    if let Some(spaces) = spaces() {
        spaces.interrupt(processor);
    }
    crate::interrupt::reach(processor);
}

/// The code the kernel halted with, from whichever processor halted it, with
/// [`HALT_SAID`] set. 0 until a processor halts.
static HALTED: AtomicU64 = AtomicU64::new(0);
const HALT_SAID: u64 = 1 << 32;

/// What the thread of a processor that stopped leaves the kernel with. The kernel's halt
/// code is what [`HALTED`] holds.
const STOPPED: i32 = i32::MIN;

/// The table the kernel was entered with, for the threads of the processors it starts.
static TABLE: AtomicPtr<HostTable> = AtomicPtr::new(std::ptr::null_mut());

/// The threads of the processors after the first, for `run` to wait for when the kernel
/// ends.
static STARTED: Mutex<Vec<JoinHandle<()>>> = Mutex::new(Vec::new());

fn processor_threads() -> std::sync::MutexGuard<'static, Vec<JoinHandle<()>>> {
    STARTED.lock().unwrap_or_else(|held| held.into_inner())
}

/// Called on a task's stack of the kernel: it takes no lock and calls nothing that could
/// need more of it.
extern "sysv64" fn halt(code: i32) -> ! {
    let _ = HALTED.compare_exchange(
        0,
        HALT_SAID | u64::from(code as u32),
        Ordering::AcqRel,
        Ordering::Acquire,
    );
    // SAFETY: only the kernel calls this, on a thread that `kernel_enter` took into it, and
    // the stack pointer is the one that call left for this thread.
    unsafe { kernel_leave(code, entered_from()) }
}

extern "sysv64" fn processor_stop() -> ! {
    // SAFETY: as for `halt`.
    unsafe { kernel_leave(STOPPED, entered_from()) }
}

/// Who hears of a fault in the kernel's code ([`Options::on_fault`]), until it is told.
static ON_FAULT: Mutex<Option<fn(Fault)>> = Mutex::new(None);

/// Tells of the kernel's fault, if that is why the calling thread left the kernel.
fn tell_fault() {
    if let Some(fault) = crate::fault::taken() {
        let told = (ON_FAULT.lock().unwrap_or_else(|held| held.into_inner())).take();
        if let Some(told) = told {
            told(fault);
        }
    }
}

extern "sysv64" fn processor_start(processor: u64, entry: u64) -> u64 {
    let table = TABLE.load(Ordering::Acquire) as usize;
    let count = time().map_or(0, Shared::processors);
    if table == 0 || processor == 0 || processor >= count as u64 {
        return 0;
    }
    let spawned = std::thread::Builder::new()
        .name(format!("kernel processor {processor}"))
        .spawn(move || {
            set_processor(processor as usize);
            let begun = crate::interrupt::begin(processor as usize);
            // SAFETY: `entry` is the kernel's, and the table and all it points at live until
            // `run` has waited for this thread.
            unsafe { kernel_enter(entry, table as *const HostTable) };
            drop(begun);
            tell_fault();
        });
    match spawned {
        Ok(thread) => {
            processor_threads().push(thread);
            1
        }
        Err(_) => 0,
    }
}

extern "sysv64" fn interrupt_send(processor: u64, interrupts: u64) {
    if let Some(time) = time() {
        time.raise(processor as usize, interrupts);
    }
}

extern "sysv64" {
    /// Calls `entry` with `table` and comes back when the kernel halts, with its code.
    fn kernel_enter(entry: u64, table: *const HostTable) -> i32;
    /// Returns from the `kernel_enter` that this thread is inside, with `code`. `stack` is
    /// what that call told `entered_at`.
    fn kernel_leave(code: i32, stack: u64) -> !;
}

// The kernel calls the host from whichever of its tasks runs, on that task's stack: a few
// pages of the kernel's own memory, which the host knows nothing of and which hold far less
// than a call into the host may need. So each call the table offers moves to the host
// thread's own stack first, below where it stood when it entered the kernel, and back when
// the call returns. The arguments are in registers and stay there. Calls do not nest: the
// host never calls the kernel back. The processor counts as in the host from the start of the
// call, and it goes back into the kernel's code through `dsx_kernel_back`, which takes the
// interrupts that came meanwhile (`crate::interrupt`).
//
// A caller that is on the host thread's stack already stays where it is: the kernel's first
// instructions run there, before it has a stack of its own, and moving up would overwrite
// what the caller has on it. The kernel's own stacks are in its memory, which is not within
// this distance below the host thread's stack.
const ON_THE_HOSTS_STACK: u64 = 1 << 20;

macro_rules! on_the_hosts_stack {
    ($($from_kernel:ident => $answer:ident;)*) => {$(
        global_asm!(
            ".globl {from_kernel}",
            "{from_kernel}:",
            "push rbp",
            "mov rbp, rsp",
            // The arguments wait on the task's stack while the thread's own word is read.
            "push rdi",
            "push rsi",
            "push rdx",
            "push rcx",
            "push r8",
            "push r9",
            "call {entered}",
            "pop r9",
            "pop r8",
            "pop rcx",
            "pop rdx",
            "pop rsi",
            "pop rdi",
            "mov r11, rax",
            "sub r11, rsp",
            "cmp r11, {near}",
            "jb 2f",
            "mov rsp, rax",
            "2:",
            "and rsp, -16",
            "call {answer}",
            "mov rsp, rbp",
            "pop rbp",
            "jmp {back}",
            from_kernel = sym $from_kernel,
            answer = sym $answer,
            entered = sym crate::interrupt::call_entered,
            back = sym crate::interrupt::dsx_kernel_back,
            near = const ON_THE_HOSTS_STACK,
        );
    )*};
}

on_the_hosts_stack! {
    table_print => print;
    table_clock => clock;
    table_wall_clock => wall_clock;
    table_timer => timer;
    table_idle => idle;
    table_space_open => space_open;
    table_space_close => space_close;
    table_space_map => space_map;
    table_space_unmap => space_unmap;
    table_guest_open => guest_open;
    table_guest_close => guest_close;
    table_guest_run => guest_run;
    table_guest_registers => guest_registers;
    table_guest_extended => guest_extended;
    table_guest_set_extended => guest_set_extended;
    table_kernel_map => kernel_map;
    table_kernel_unmap => kernel_unmap;
    table_processor_start => processor_start;
    table_interrupt_send => interrupt_send;
    table_input => input;
    table_space_pass => space_pass;
    table_space_settle => space_settle;
    table_folder_find => folder_find;
    table_folder_space => folder_space;
    table_file_look => file_look;
    table_file_open => file_open;
    table_file_close => file_close;
    table_file_about => file_about;
    table_file_read => file_read;
    table_file_list => file_list;
    table_fault_continue => fault_continue;
    table_file_write => file_write;
    table_file_resize => file_resize;
    table_file_sync => file_sync;
    table_file_make => file_make;
    table_file_remove => file_remove;
    table_file_rename => file_rename;
    table_file_set_times => file_set_times;
    table_file_set_read_only => file_set_read_only;
    table_file_is_spelled => file_is_spelled;
    table_file_reserve => file_reserve;
    table_file_clear => file_clear;
    table_file_show => file_show;
    table_file_hide => file_hide;
    table_memory_free => memory_free;
    table_memory_commit => memory_commit;
    table_random => random;
    table_page_bring => page_bring;
    table_page_drop => page_drop;
    table_link_name => link_name;
    table_link_open => link_open;
    table_link_state => link_state;
    table_link_space => link_space;
    table_link_sent => link_sent;
    table_link_waiting => link_waiting;
    table_link_taken => link_taken;
    table_link_end => link_end;
    table_link_close => link_close;
    table_link_news => link_news;
    table_socket_connect => socket_connect;
    table_socket_here => socket_here;
    table_link_error => link_error;
    table_link_counts => link_counts;
    table_link_finish => link_finish;
    table_link_set => link_set;
    table_datagram_open => datagram_open;
    table_datagram_peer => datagram_peer;
    table_datagram_send => datagram_send;
    table_datagram_receive => datagram_receive;
    table_socket_bind => socket_bind;
    table_socket_listen => socket_listen;
    table_socket_accept => socket_accept;
    table_networks => networks;
    table_datagram_group => datagram_group;
    table_names_open => names_open;
    table_proxy_open => proxy_open;
    table_echo_open => echo_open;
    table_echo_send => echo_send;
    table_echo_receive => echo_receive;
    table_page_reach => page_reach;
    table_page_copy => page_copy;
    table_page_copy_for => page_copy_for;
    table_user_word => user_word;
    table_page_home => page_home;
    table_piece_own => piece_own;
    table_link_share => link_share;
    table_link_shares_gone => link_shares_gone;
    table_interrupt_entry => interrupt_entry;
}

extern "sysv64" {
    fn table_print(text: *const u8, length: u64);
    fn table_clock() -> u64;
    fn table_wall_clock() -> u64;
    fn table_timer(nanoseconds: u64);
    fn table_idle();
    fn table_space_open(queue_at: u64, queue_pages: u64) -> u64;
    fn table_space_close(space: u64, shared: u64);
    fn table_space_map(space: u64, guest: u64, pages: u64, at: u64, access: u32);
    fn table_space_unmap(space: u64, guest: u64, pages: u64);
    fn table_guest_open(space: u64) -> u64;
    fn table_guest_close(thread: u64);
    fn table_guest_run(thread: u64, registers: *mut Registers, set: u64, left: *mut LeftWords);
    fn table_guest_registers(thread: u64, registers: *mut Registers) -> u64;
    fn table_guest_extended(thread: u64, at: u64, capacity: u64, features: *mut u64) -> u64;
    fn table_guest_set_extended(thread: u64, at: u64, len: u64) -> u64;
    fn table_kernel_map(address: u64, pages: u64, at: u64, access: u32) -> u64;
    fn table_kernel_unmap(address: u64, pages: u64);
    fn table_processor_start(processor: u64, entry: u64) -> u64;
    fn table_interrupt_send(processor: u64, interrupts: u64);
    fn table_input(buffer: *mut u8, capacity: u64) -> u64;
    fn table_space_pass(from: u64, to: u64, thread: u64);
    fn table_space_settle(space: u64);
    fn table_folder_find(name: *const u8, length: u64) -> i64;
    fn table_folder_space(folder: u64, total: *mut u64, free: *mut u64) -> i64;
    fn table_file_look(folder: u64, path: *const u8, length: u64, about: *mut About) -> i64;
    fn table_file_open(
        folder: u64,
        path: *const u8,
        length: u64,
        how: u64,
        about: *mut About,
        open: *mut u64,
    ) -> i64;
    fn table_file_close(open: u64);
    fn table_file_about(open: u64, about: *mut About) -> i64;
    fn table_file_read(open: u64, at: u64, bytes: *mut u8, length: u64) -> i64;
    fn table_file_list(open: u64, from: u64, names: *mut u8, room: u64) -> i64;
    fn table_fault_continue(from: u64, to: u64, at: u64);
    fn table_file_write(open: u64, at: u64, bytes: *const u8, length: u64) -> i64;
    fn table_file_resize(open: u64, size: u64) -> i64;
    fn table_file_sync(open: u64) -> i64;
    fn table_file_make(
        folder: u64,
        path: *const u8,
        length: u64,
        kind: u64,
        about: *mut About,
    ) -> i64;
    fn table_file_remove(folder: u64, path: *const u8, length: u64, kind: u64) -> i64;
    fn table_file_rename(
        folder: u64,
        from: *const u8,
        from_length: u64,
        to: *const u8,
        to_length: u64,
        replace: u64,
    ) -> i64;
    fn table_file_set_times(
        folder: u64,
        path: *const u8,
        length: u64,
        id: u64,
        read: i64,
        changed: i64,
    ) -> i64;
    fn table_file_set_read_only(folder: u64, path: *const u8, length: u64, id: u64, on: u64)
        -> i64;
    fn table_file_is_spelled(folder: u64, path: *const u8, length: u64) -> i64;
    fn table_file_reserve(open: u64, at: u64, length: u64) -> i64;
    fn table_file_clear(open: u64, at: u64, length: u64) -> i64;
    fn table_file_show(open: u64, name: u64, from: u64, at: u64, write: u64) -> i64;
    fn table_file_hide(at: u64);
    fn table_memory_free(at: u64, len: u64) -> u64;
    fn table_memory_commit(at: u64, length: u64);
    fn table_random(words: *mut u64, count: u64) -> u64;
    fn table_page_bring(at: u64, thread: u64);
    fn table_page_drop(at: u64, pages: u64);
    fn table_link_name(index: u64, name: *mut u8, capacity: u64) -> u64;
    fn table_link_open(name: *const u8, length: u64) -> i64;
    fn table_link_state(link: u64) -> u64;
    fn table_link_space(link: u64, length: *mut u64) -> *mut u8;
    fn table_link_sent(link: u64, length: u64);
    fn table_link_waiting(link: u64, length: *mut u64) -> *const u8;
    fn table_link_taken(link: u64, length: u64);
    fn table_link_end(link: u64);
    fn table_link_close(link: u64);
    fn table_link_news(links: *mut u64, capacity: u64) -> u64;
    fn table_socket_connect(thread: u64, from: *const Address, to: *const Address) -> i64;
    fn table_socket_here(link: u64, here: *mut Address) -> i64;
    fn table_link_error(link: u64) -> i64;
    fn table_link_counts(link: u64, came: *mut u64, waits: *mut u64);
    fn table_link_finish(link: u64);
    fn table_link_set(link: u64, which: u64, value: u64);
    fn table_datagram_open(thread: u64, at: *const Address, wanted: u64) -> i64;
    fn table_datagram_peer(link: u64, to: *const Address) -> i64;
    fn table_datagram_send(link: u64, to: *const Address, bytes: *const u8, length: u64) -> i64;
    fn table_datagram_receive(link: u64, to: *mut u8, room: u64, from: *mut Address) -> i64;
    fn table_socket_bind(thread: u64, at: *const Address, ipv6_alone: u64) -> i64;
    fn table_socket_listen(thread: u64, place: u64, backlog: u64) -> i64;
    fn table_socket_accept(thread: u64, place: u64, from: *mut Address) -> i64;
    fn table_networks(to: *mut NetworkWords, room: u64) -> u64;
    fn table_datagram_group(link: u64, group: *const Address, join: u64) -> i64;
    fn table_names_open(thread: u64, datagrams: u64) -> i64;
    fn table_proxy_open(thread: u64) -> i64;
    fn table_echo_open(thread: u64, ipv6: u64) -> i64;
    fn table_echo_send(
        link: u64,
        thread: u64,
        echo: *const Echo,
        bytes: *const u8,
        length: u64,
    ) -> i64;
    fn table_echo_receive(link: u64, echo: *mut Echo, to: *mut u8, room: u64) -> i64;
    fn table_page_reach(at: u64, bytes: *mut u8, length: u64, write: u64) -> u64;
    fn table_page_copy(to: u64, from: u64, thread: u64) -> u64;
    fn table_page_copy_for(to: u64, from: u64, space: u64) -> u64;
    fn table_user_word(thread: u64, address: u64, op: u64, operand: u64, expected: u64) -> u64;
    fn table_page_home(at: u64, space: u64, guest: u64) -> u64;
    fn table_piece_own(at: u64, space: u64);
    fn table_link_share(link: u64, pieces: *const u64, count: u64, cookie: u64) -> i64;
    fn table_link_shares_gone(cookies: *mut u64, capacity: u64) -> u64;
    fn table_interrupt_entry(entry: u64, on: u64, out: u64, flags: u64, ret: u64);
}

// The kernel does not return, so leaving it is putting the stack pointer back to where
// `kernel_enter` had it and returning from there. The registers a System V function must keep
// are pushed before the call and popped after it. The stack is 16 bytes aligned at the call,
// as the kernel's code expects.
global_asm!(
    ".globl {enter}",
    "{enter}:",
    "push rbp",
    "push rbx",
    "push r12",
    "push r13",
    "push r14",
    "push r15",
    // The thread remembers where its stack is now: the entry and the table wait meanwhile.
    "push rdi",
    "push rsi",
    "sub rsp, 8",
    "lea rdi, [rsp + 24]",
    "call {at}",
    "add rsp, 8",
    "pop rsi",
    "pop rdi",
    "mov rax, rdi",
    "mov rdi, rsi",
    "sub rsp, 8",
    "call rax",
    "ud2",
    ".globl {leave}",
    "{leave}:",
    "mov eax, edi",
    "mov rsp, rsi",
    "pop r15",
    "pop r14",
    "pop r13",
    "pop r12",
    "pop rbx",
    "pop rbp",
    "ret",
    enter = sym kernel_enter,
    leave = sym kernel_leave,
    at = sym entered_at,
);

/// Places the kernel in `file`, enters it, and returns how it ended. What the kernel prints
/// goes to `output` as it is printed.
///
/// The call does not return until the kernel halts or faults.
pub fn run(
    file: &[u8],
    options: &Options,
    output: &mut dyn FnMut(&[u8]),
) -> Result<Ended, StartError> {
    run_with(file.to_vec(), options.clone(), output, &NoSpaces)
}

/// As [`run`], on a host that keeps the address spaces of the guest's processes in `spaces`.
///
/// The bytes of `file` and of the first files are given up once the kernel's memory holds them,
/// before it is entered: nothing reads them again, however long the kernel runs.
pub fn run_with(
    file: Vec<u8>,
    options: Options,
    output: &mut dyn FnMut(&[u8]),
    spaces: &dyn Spaces,
) -> Result<Ended, StartError> {
    run_from(Source::Bytes(file), options, output, spaces)
}

/// As [`run_with`], with the kernel's image in `image`, an open file. The kernel's code and
/// read-only data are not copied: they are the host's cache of the file, shown where the image
/// puts them, which the host drops when nothing uses them and reads again when something does.
/// A page of them becomes this process's own only where it is written, as its relocations are.
/// Its writable parts are copied. When the kernel halts, it says how its image's pages are held.
pub fn run_image(
    image: &CodeFile,
    options: Options,
    output: &mut dyn FnMut(&[u8]),
    spaces: &dyn Spaces,
) -> Result<Ended, StartError> {
    run_from(Source::File(image), options, output, spaces)
}

/// Where the kernel's image is: bytes the caller read, or its file.
enum Source<'a> {
    Bytes(Vec<u8>),
    File(&'a CodeFile),
}

fn run_from(
    source: Source<'_>,
    mut options: Options,
    output: &mut dyn FnMut(&[u8]),
    spaces: &dyn Spaces,
) -> Result<Ended, StartError> {
    let (bytes, image_file) = match &source {
        Source::Bytes(bytes) => (bytes.as_slice(), None),
        Source::File(code) => (code.bytes(), Some(*code)),
    };
    let image = Image::parse(bytes)?;
    let span = image.span();
    let view = dsx_memory::VIEW;
    // Where each piece of the image comes from: a piece of its file, or a copy.
    let from_file: Vec<Option<u64>> = (0..span as u64)
        .step_by(view as usize)
        .map(|at| image_file.and(image.file_piece(at, view)))
        .collect();
    let first_files = options.first_files.len();
    let first_files_room = first_files.next_multiple_of(dsx_memory::PAGE as usize);
    let needed = span.saturating_add(first_files_room);
    if needed >= options.memory {
        return Err(StartError::TooLittleMemory {
            image: needed,
            memory: options.memory,
        });
    }
    let command_line =
        CString::new(options.command_line.as_str()).map_err(|_| StartError::CommandLine)?;
    let folders = Folders::new(&options.folders).map_err(StartError::Folders)?;

    // The kernel's physical memory is a pool: what the kernel hands a process as a page is a
    // page of it, which that process's own view of the pool holds as well.
    let memory = Arc::new(
        Pool::with_room(options.memory as u64, options.file_room as u64)
            .map_err(StartError::Memory)?,
    );
    // The image's code and read-only data are pieces of its file; the rest is committed now,
    // and the rest of the memory when it is first touched.
    for (index, from) in from_file.iter().enumerate() {
        let at = index as u64 * view;
        let len = view.min(span as u64 - at);
        match (image_file, from) {
            (Some(file), Some(from)) => memory.show_code(at, file, *from, view),
            _ => memory.commit(at, len),
        }
        .map_err(StartError::Memory)?;
    }
    let first_files_at = (options.memory - first_files_room) as u64;
    if first_files > 0 {
        memory
            .commit(first_files_at, first_files as u64)
            .and_then(|()| memory.write(first_files_at, &options.first_files))
            .map_err(StartError::Memory)?;
        options.first_files = Vec::new();
    }
    let mapped = Mapped {
        window: Window::reserve(options.map_range as u64).map_err(StartError::Memory)?,
        memory: Arc::clone(&memory),
    };
    let address = memory.address(0) as u64;
    let shown = |at: u64| {
        from_file
            .get((at / view) as usize)
            .is_some_and(Option::is_some)
    };
    // SAFETY: the pool's view begins with `span` bytes that are committed or the image file's
    // copy-on-write pages, fewer than the pool has, that nothing else uses until the kernel is
    // entered.
    let placed = image.place_around(
        unsafe { std::slice::from_raw_parts_mut(memory.address(0), span) },
        address,
        view,
        shown,
    )?;
    drop(image);
    drop(source);
    // The pieces of the file may be run already.
    for (index, from) in from_file.iter().enumerate() {
        let at = index as u64 * view;
        if from.is_none() {
            (memory.allow_code(at, view.min(span as u64 - at))).map_err(StartError::Memory)?;
        }
    }

    let mut output = Output { write: output };
    let output: *mut Output<'_> = &mut output;
    if OUTPUT
        .compare_exchange(
            std::ptr::null_mut(),
            output.cast(),
            Ordering::AcqRel,
            Ordering::Acquire,
        )
        .is_err()
    {
        return Err(StartError::AlreadyRunning);
    }
    let map_start = mapped.window.address() as u64;
    // The kernel's first processor is this thread; it starts the others itself.
    let started = Time::new(options.processors.max(1)).and_then(|time| {
        Watch::new(
            address..address + span as u64,
            map_start..map_start + mapped.window.len(),
            kernel_leave as *const () as u64,
        )
        .map(|watch| (time, watch))
    });
    let (time, watch) = match started {
        Ok(started) => started,
        Err(why) => {
            OUTPUT.store(std::ptr::null_mut(), Ordering::Release);
            return Err(StartError::Memory(why));
        }
    };
    // A processor that runs the kernel's own code is brought to its interrupts as they come.
    let interrupts = match crate::interrupt::Interrupts::new(
        address..address + memory.len(),
        address..address + span as u64,
        map_start..map_start + mapped.window.len(),
        time.shared().pending(),
        time.shared().processors(),
    ) {
        Ok(interrupts) => interrupts,
        Err(why) => {
            OUTPUT.store(std::ptr::null_mut(), Ordering::Release);
            return Err(StartError::Memory(why));
        }
    };
    TIME.store(
        std::ptr::from_ref(time.shared()).cast_mut(),
        Ordering::Release,
    );
    // SAFETY: the reference is only used through `SPACES`, which is cleared below before
    // this returns and `spaces` can end.
    let spaces: &'static dyn Spaces = unsafe { std::mem::transmute(spaces) };
    SPACES.store(std::ptr::from_ref(&spaces).cast_mut(), Ordering::Release);
    spaces.begin(&memory);
    let (user_start, user_end) = spaces.addresses();
    let table = HostTable {
        memory_base: address,
        memory_size: memory.len(),
        map_start: mapped.window.address() as u64,
        map_end: mapped.window.address() as u64 + mapped.window.len(),
        command_line: command_line.as_ptr().cast(),
        print: table_print,
        halt,
        pending: time.shared().pending(),
        clock: table_clock,
        timer: table_timer,
        idle: table_idle,
        space_open: table_space_open,
        space_close: table_space_close,
        space_map: table_space_map,
        space_unmap: table_space_unmap,
        guest_open: table_guest_open,
        guest_close: table_guest_close,
        guest_run: table_guest_run,
        guest_registers: table_guest_registers,
        user_start,
        user_end,
        guest_extended: table_guest_extended,
        guest_set_extended: table_guest_set_extended,
        kernel_map: table_kernel_map,
        kernel_unmap: table_kernel_unmap,
        processors: options.processors.max(1) as u64,
        processor_start: table_processor_start,
        processor_stop,
        interrupt_send: table_interrupt_send,
        input: table_input,
        space_pass: table_space_pass,
        space_settle: table_space_settle,
        folder_find: table_folder_find,
        folder_space: table_folder_space,
        file_look: table_file_look,
        file_open: table_file_open,
        file_close: table_file_close,
        file_about: table_file_about,
        file_read: table_file_read,
        file_list: table_file_list,
        fault_continue: table_fault_continue,
        file_write: table_file_write,
        file_resize: table_file_resize,
        file_sync: table_file_sync,
        file_make: table_file_make,
        file_remove: table_file_remove,
        file_rename: table_file_rename,
        file_set_times: table_file_set_times,
        file_set_read_only: table_file_set_read_only,
        file_is_spelled: table_file_is_spelled,
        file_reserve: table_file_reserve,
        file_room: memory.room(),
        file_show: table_file_show,
        file_hide: table_file_hide,
        memory_free: table_memory_free,
        random: table_random,
        page_owners: spaces.owners().map_or(0, |owners| owners.address()),
        page_bring: table_page_bring,
        page_drop: table_page_drop,
        first_files: first_files_at,
        first_files_size: first_files as u64,
        file_clear: table_file_clear,
        wall_clock: table_wall_clock,
        memory_ready: memory.parts() as u64,
        memory_commit: table_memory_commit,
        link_name: table_link_name,
        link_open: table_link_open,
        link_state: table_link_state,
        link_space: table_link_space,
        link_sent: table_link_sent,
        link_waiting: table_link_waiting,
        link_taken: table_link_taken,
        link_end: table_link_end,
        link_close: table_link_close,
        link_news: table_link_news,
        socket_connect: table_socket_connect,
        socket_here: table_socket_here,
        link_error: table_link_error,
        link_counts: table_link_counts,
        link_finish: table_link_finish,
        link_set: table_link_set,
        datagram_open: table_datagram_open,
        datagram_peer: table_datagram_peer,
        datagram_send: table_datagram_send,
        datagram_receive: table_datagram_receive,
        socket_bind: table_socket_bind,
        socket_listen: table_socket_listen,
        socket_accept: table_socket_accept,
        networks: table_networks,
        datagram_group: table_datagram_group,
        names_open: table_names_open,
        proxy_open: table_proxy_open,
        echo_open: table_echo_open,
        echo_send: table_echo_send,
        echo_receive: table_echo_receive,
        page_reach: table_page_reach,
        page_copy: table_page_copy,
        page_copy_for: table_page_copy_for,
        user_word: table_user_word,
        page_home: table_page_home,
        piece_own: table_piece_own,
        link_share: table_link_share,
        link_shares_gone: table_link_shares_gone,
        interrupt_entry: table_interrupt_entry,
    };
    #[cfg(windows)]
    let pages_of_files = Shown::new(memory.clone());
    #[cfg(windows)]
    SHOWN.store(
        std::ptr::from_ref(&pages_of_files).cast_mut(),
        Ordering::Release,
    );
    MAPPED.store(std::ptr::from_ref(&mapped).cast_mut(), Ordering::Release);
    FOLDERS.store(std::ptr::from_ref(&folders).cast_mut(), Ordering::Release);
    let links = Links::new(&options.links, {
        let time = time.share();
        move || time.raise(0, IRQ_LINK)
    })
    .with_served(&options.served, gather(&memory));
    LINKS.store(std::ptr::from_ref(&links).cast_mut(), Ordering::Release);
    let networks = Networks::new({
        let time = time.share();
        move || time.raise(0, IRQ_NETWORK)
    });
    NETWORKS.store(std::ptr::from_ref(&networks).cast_mut(), Ordering::Release);
    // SAFETY: `placed.entry` is the entry point of an image that was checked and relocated
    // for the executable memory it sits in, and `table`, the memory, `time` and `output` live
    // until
    // the kernel has halted and this returns.
    HALTED.store(0, Ordering::Release);
    *ON_FAULT.lock().unwrap_or_else(|held| held.into_inner()) = options.on_fault;
    TABLE.store(std::ptr::from_ref(&table).cast_mut(), Ordering::Release);
    // Bytes given before the kernel started are waiting already: it hears of them at once.
    {
        let mut input_time = INPUT_TIME.lock().unwrap_or_else(|held| held.into_inner());
        *input_time = Some(time.share());
        if !INPUT
            .lock()
            .unwrap_or_else(|held| held.into_inner())
            .is_empty()
        {
            time.shared().raise(0, IRQ_INPUT);
        }
        if POWER.load(Ordering::Acquire) {
            time.shared().raise(0, IRQ_POWER);
        }
    }
    let begun = crate::interrupt::begin(0);
    let first = unsafe { kernel_enter(placed.entry, &table) };
    drop(begun);
    tell_fault();
    // The kernel ends on every processor before anything it uses goes: a processor that
    // halts the kernel has stopped the others, and their threads leave it.
    loop {
        let threads = std::mem::take(&mut *processor_threads());
        if threads.is_empty() {
            break;
        }
        for thread in threads {
            let _ = thread.join();
        }
    }
    TABLE.store(std::ptr::null_mut(), Ordering::Release);
    *INPUT_TIME.lock().unwrap_or_else(|held| held.into_inner()) = None;
    // What was typed for this kernel, or asked of it, is not for one that starts later.
    POWER.store(false, Ordering::Release);
    INPUT
        .lock()
        .unwrap_or_else(|held| held.into_inner())
        .clear();
    let halted = HALTED.swap(0, Ordering::AcqRel);
    let code = if halted & HALT_SAID != 0 {
        halted as u32 as i32
    } else {
        first
    };
    let fault = crate::fault::taken();
    if image_file.is_some() {
        tell_image_pages(&memory, span as u64, &from_file);
    }
    drop(watch);
    SPACES.store(std::ptr::null_mut(), Ordering::Release);
    MAPPED.store(std::ptr::null_mut(), Ordering::Release);
    FOLDERS.store(std::ptr::null_mut(), Ordering::Release);
    LINKS.store(std::ptr::null_mut(), Ordering::Release);
    NETWORKS.store(std::ptr::null_mut(), Ordering::Release);
    #[cfg(windows)]
    SHOWN.store(std::ptr::null_mut(), Ordering::Release);
    TIME.store(std::ptr::null_mut(), Ordering::Release);
    drop(time);
    // After the timer's thread, the last to bring a processor to an interrupt.
    drop(interrupts);
    OUTPUT.store(std::ptr::null_mut(), Ordering::Release);
    Ok(match fault {
        Some(fault) => Ended::Faulted(fault),
        None => Ended::Halted(code),
    })
}
