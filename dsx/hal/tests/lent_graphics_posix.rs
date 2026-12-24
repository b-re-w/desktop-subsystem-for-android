//! The renderer's side of the graphics memory a guest kernel lends it, on a host whose lent memory
//! is files (Linux, macOS), against a kernel's side played over sockets.
#![cfg(unix)]

use std::ffi::{c_int, c_void};
use std::io::{Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::FileExt;
use std::os::unix::net::UnixStream;
use std::sync::{mpsc, Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use dsx_hal::graphics_link::{Record, DROP_PIECE, GROW_PIECE, PIECE, READY, TABLE};
use dsx_hal::graphics_memory::{cap_layout_bytes, data_window, TABLE_UNIT_BYTES, UNIT_TABLE_BYTES};
use dsx_hal::lent_graphics::{
    host::Files, GrowPiece, GrowTable, LentGraphics, ShrinkPiece, ShrinkTable,
};
use dsx_kernel::links::lent::{Access, Head, TAKEN};
use dsx_kernel::links::SHARED_PIECE;

/// How long the test waits for what the other side does at once.
const SOON: Duration = Duration::from_secs(20);

/// The kernel's end of a connection and the renderer's. The kernel's reads end after [`SOON`] when
/// nothing comes.
fn pair() -> (UnixStream, UnixStream) {
    let (kernel, renderer) = UnixStream::pair().unwrap();
    kernel.set_read_timeout(Some(SOON)).unwrap();
    (kernel, renderer)
}

/// What the renderer asks the kernel next on `requests`.
fn next(requests: &mut UnixStream, awaited: &str) -> Record {
    Record::read(requests)
        .unwrap_or_else(|why| panic!("{awaited} did not come: {why}"))
        .unwrap_or_else(|| panic!("{awaited} did not come: the renderer ended the connection"))
}

/// What the thread `doing` came to, which is to end at once.
fn ended<T: Send + 'static>(doing: JoinHandle<T>, what: &str) -> T {
    let (tell, told) = mpsc::channel();
    std::thread::spawn(move || tell.send(doing.join()));
    match told.recv_timeout(SOON) {
        Ok(Ok(value)) => value,
        Ok(Err(why)) => std::panic::resume_unwind(why),
        Err(_) => panic!("{what} did not end in {SOON:?}"),
    }
}

/// What the renderer's allocator was given.
#[derive(Clone, Copy)]
struct Given {
    table: usize,
    slots: usize,
    window: usize,
    grow: GrowPiece,
    shrink: ShrinkPiece,
    context: usize,
}

static GIVEN: Mutex<Option<Given>> = Mutex::new(None);

#[allow(clippy::too_many_arguments)]
unsafe extern "C" fn set_shared_memory(
    table: *mut u8,
    _table_len: u64,
    slots: *mut u8,
    _slots_len: u64,
    units: u64,
    window: *mut u8,
    _window_len: u64,
    cap: u64,
    _offsets: *const u64,
    _lengths: *const u64,
    pieces: u32,
    grow: Option<GrowPiece>,
    shrink: Option<ShrinkPiece>,
    _grow_table: Option<GrowTable>,
    _shrink_table: Option<ShrinkTable>,
    context: *mut c_void,
) -> c_int {
    assert_eq!((units, cap, pieces), (1, 0, 0));
    *GIVEN.lock().unwrap() = Some(Given {
        table: table as usize,
        slots: slots as usize,
        window: window as usize,
        grow: grow.unwrap(),
        shrink: shrink.unwrap(),
        context: context as usize,
    });
    0
}

/// The window's length and the cap a capped renderer's allocator was given.
static CAPPED: Mutex<Option<(u64, u64)>> = Mutex::new(None);

#[allow(clippy::too_many_arguments)]
unsafe extern "C" fn set_capped_memory(
    _table: *mut u8,
    _table_len: u64,
    _slots: *mut u8,
    _slots_len: u64,
    _units: u64,
    _window: *mut u8,
    window_len: u64,
    cap: u64,
    _offsets: *const u64,
    _lengths: *const u64,
    _pieces: u32,
    _grow: Option<GrowPiece>,
    _shrink: Option<ShrinkPiece>,
    _grow_table: Option<GrowTable>,
    _shrink_table: Option<ShrinkTable>,
    _context: *mut c_void,
) -> c_int {
    *CAPPED.lock().unwrap() = Some((window_len, cap));
    -1
}

/// A file of `length` bytes of zeros that only this test has.
fn file(name: &str, length: u64) -> std::fs::File {
    let path = std::env::temp_dir().join(format!("dsx-lent-{name}-{}", std::process::id()));
    let file = std::fs::File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(true)
        .open(&path)
        .unwrap();
    std::fs::remove_file(&path).unwrap();
    file.set_len(length).unwrap();
    file
}

/// What the kernel says first on a connection that lends `file`, `length` bytes, and then `backs`,
/// once the renderer took it.
fn lend(kernel: &mut UnixStream, file: &std::fs::File, length: u64, backs: Record) {
    let pieces = length / SHARED_PIECE;
    let mut head = Head {
        length,
        access: Access::Write,
        handles: (0..pieces).map(|piece| piece * SHARED_PIECE).collect(),
    }
    .encode();
    let mut part = libc::iovec {
        iov_base: head.as_mut_ptr().cast(),
        iov_len: 1,
    };
    let mut control = [0u64; 8];
    // SAFETY: the structure is plain data, and zero is a valid value of it.
    let mut message: libc::msghdr = unsafe { std::mem::zeroed() };
    message.msg_iov = &mut part;
    message.msg_iovlen = 1;
    message.msg_control = control.as_mut_ptr().cast();
    // SAFETY: the control memory has room for one header with one descriptor.
    unsafe {
        message.msg_controllen = libc::CMSG_SPACE(4) as _;
        let header = libc::CMSG_FIRSTHDR(&message);
        (*header).cmsg_level = libc::SOL_SOCKET;
        (*header).cmsg_type = libc::SCM_RIGHTS;
        (*header).cmsg_len = libc::CMSG_LEN(4) as _;
        libc::CMSG_DATA(header)
            .cast::<libc::c_int>()
            .write_unaligned(file.as_raw_fd());
        assert_eq!(libc::sendmsg(kernel.as_raw_fd(), &message, 0), 1);
    }
    kernel.write_all(&head[1..]).unwrap();
    let mut taken = [0; TAKEN.len()];
    kernel.read_exact(&mut taken).unwrap();
    assert_eq!(taken, TAKEN);
    kernel.write_all(&backs.encode()).unwrap();
}

#[test]
fn pr7_the_renderer_and_the_guest_kernel_have_the_same_graphics_memory_on_posix_hosts() {
    let graphics =
        LentGraphics::<Files>::new(set_shared_memory, 0, 16 << 30, Arc::new(|_: &str| {}));
    let connect = || {
        let (kernel, renderer) = pair();
        let graphics = Arc::clone(&graphics);
        let served = std::thread::spawn(move || {
            graphics.connection(renderer, |stream| Ok(Box::new(stream.try_clone()?)))
        });
        (kernel, served)
    };

    // The table's first unit: the header is in the kernel's memory when the renderer is ready.
    let table = file("table", TABLE_UNIT_BYTES);
    table.write_all_at(&[0x51], UNIT_TABLE_BYTES + 3).unwrap();
    let (mut requests, following) = connect();
    lend(
        &mut requests,
        &table,
        TABLE_UNIT_BYTES,
        Record::new(TABLE, 0, 0, 0),
    );
    let ready = next(&mut requests, "the word that the table is ready");
    assert_eq!(ready.what, READY);
    let given = GIVEN.lock().unwrap().expect("the allocator has the table");
    let mut header = [0u8; 8];
    table.read_exact_at(&mut header, 0).unwrap();
    assert_ne!(header, [0; 8], "the header is in the kernel's memory");
    let byte = |at: usize| at as *mut u8;
    // SAFETY: inside what the renderer mapped, which stays for as long as `graphics`.
    unsafe {
        assert_eq!(byte(given.table).cast::<[u8; 8]>().read_volatile(), header);
        assert_eq!(byte(given.slots + 3).read_volatile(), 0x51);
    }

    // A piece the allocator asks for comes on a connection of its own, in two parts here.
    let (offset, part) = (4 * SHARED_PIECE, 2 * SHARED_PIECE);
    let growing = std::thread::spawn(move || {
        // SAFETY: the callback with the context it was given.
        unsafe { (given.grow)(given.context as *mut c_void, offset, 2 * part) }
    });
    let asked = next(&mut requests, "the request for a piece");
    assert_eq!(
        (asked.what, asked.a, asked.b),
        (GROW_PIECE, offset, 2 * part)
    );
    let parts = [file("first", part), file("second", part)];
    for (at, lent) in (0..).zip(&parts) {
        let (mut kernel, served) = connect();
        let backs = Record::new(PIECE, offset + at * part, part, asked.c);
        lend(&mut kernel, lent, part, backs);
        ended(served, "taking a part of a piece").unwrap();
    }
    assert_eq!(
        ended(growing, "asking for a piece"),
        0,
        "the piece is backed"
    );
    parts[1].write_all_at(&[0x22], 9).unwrap();
    let window = given.window + offset as usize;
    // SAFETY: as above.
    unsafe {
        assert_eq!(byte(window + part as usize + 9).read_volatile(), 0x22);
        byte(window + 7).write_volatile(0x11);
    }
    let mut written = [0];
    parts[0].read_exact_at(&mut written, 7).unwrap();
    assert_eq!(written, [0x11], "what the renderer writes is the kernel's");

    // A piece it drops is dropped in the kernel too.
    // SAFETY: the callback with the context it was given.
    unsafe { (given.shrink)(given.context as *mut c_void, offset, 1) };
    let dropped = next(&mut requests, "the word that a piece is dropped");
    assert_eq!((dropped.what, dropped.a), (DROP_PIECE, offset));
    drop(requests);
    ended(following, "serving the first connection").unwrap();
}

/// With a cap, the window is the one that holds the cap's layout, so a grant under the cap always
/// finds a place in it, and the renderer's allocator is told the cap it refuses past.
#[test]
fn pr7_a_capped_window_holds_the_layout_of_the_cap() {
    let (cap, host) = (512 << 20, 8 << 30);
    let graphics = LentGraphics::<Files>::new(set_capped_memory, cap, host, Arc::new(|_: &str| {}));
    let (mut kernel, renderer) = pair();
    let served = std::thread::spawn(move || {
        graphics.connection(renderer, |stream| Ok(Box::new(stream.try_clone()?)))
    });
    let table = file("capped-table", TABLE_UNIT_BYTES);
    let backs = Record::new(TABLE, 0, 0, 0);
    lend(&mut kernel, &table, TABLE_UNIT_BYTES, backs);
    ended(served, "serving the first connection").unwrap_err();
    let (window, told) = CAPPED.lock().unwrap().expect("the allocator is told");
    assert_eq!(told, cap);
    assert_eq!(window, data_window(Some(512), host).unwrap().window_bytes);
    assert!(window >= cap_layout_bytes(cap).unwrap());
    assert_ne!(window, data_window(None, host).unwrap().window_bytes);
}
