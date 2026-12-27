//! A guest process on Linux: the kernel's changes become this process's own memory map, at
//! addresses it set aside itself, from the pool's file, from its own private memory and from its
//! shelf.
#![cfg(target_os = "linux")]

mod local;

use dsx_memory::{Access, AddressSpace, Change, Changes, Pool, PoolFile, Room, PAGE};
use std::fs::File;
use std::os::unix::fs::FileExt;
use std::sync::{Arc, Mutex};

const POOL: u64 = 64 * PAGE;
const GUEST: u64 = 64 * PAGE;

/// Addresses of this process that take no memory, for the test alone.
fn reserve(len: u64) -> u64 {
    // SAFETY: a new mapping anywhere the host chooses; nothing of this process is touched.
    let at = unsafe {
        libc::mmap(
            std::ptr::null_mut(),
            len as usize,
            libc::PROT_NONE,
            libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | libc::MAP_NORESERVE,
            -1,
            0,
        )
    };
    assert_ne!(at, libc::MAP_FAILED);
    at as u64
}

/// The kernel's pool, the guest process's address space over a descriptor of the pool's file,
/// and the guest's addresses.
struct Guest {
    pool: Arc<Pool>,
    file: Arc<PoolFile>,
    space: AddressSpace,
    room: u64,
    at: u64,
}

fn guest() -> Guest {
    guest_telling(|_| Box::new(|_, _| ()))
}

/// [`guest`], whose moves of pages are told to what `moved` makes for the guest's addresses.
fn guest_telling(moved: impl FnOnce(u64) -> Box<dyn FnMut(u64, u64) + Send>) -> Guest {
    let pool = Arc::new(Pool::create(POOL).unwrap());
    // SAFETY: a plain call; the copy is the guest's own descriptor of the pool's file.
    let copy = unsafe { libc::dup(pool.handle() as libc::c_int) };
    assert!(copy >= 0);
    // SAFETY: the descriptor was made above and nothing else uses it.
    let file = Arc::new(unsafe { PoolFile::open(copy as usize, POOL) });
    let room = Room::new(reserve(Room::len_for(POOL)), POOL);
    let room_at = room.at();
    let at = reserve(GUEST);
    // SAFETY: the room and the guest's addresses were set aside above for this alone.
    let calls = unsafe { local::Local::new(file.clone()) }.unwrap();
    let calls = calls.on_move(moved(at));
    let space = AddressSpace::new(Box::new(calls), room).unwrap();
    Guest {
        pool,
        file,
        space,
        room: room_at,
        at,
    }
}

fn map(guest: u64, pages: u64, at: u64, access: Access) -> Change {
    Change::Map {
        guest,
        pages,
        at,
        access,
    }
}

fn own(guest: u64, pages: u64, at: u64) -> Change {
    Change::MapOwn {
        guest,
        pages,
        at,
        own: at,
        access: Access::READ_WRITE,
    }
}

/// The page at `address`, read whatever the guest's code may do with it, as a debugger reads.
fn peek(address: u64) -> std::io::Result<Vec<u8>> {
    let mut page = vec![0; PAGE as usize];
    File::open("/proc/self/mem")?.read_exact_at(&mut page, address)?;
    Ok(page)
}

/// What this process's memory map says of the page at `address`: its access, as `rw-p`, or
/// `None` when nothing is mapped there.
fn access_at(address: u64) -> Option<String> {
    let maps = std::fs::read_to_string("/proc/self/maps").unwrap();
    maps.lines().find_map(|line| {
        let (range, rest) = line.split_once(' ')?;
        let (from, to) = range.split_once('-')?;
        let (from, to) = (
            u64::from_str_radix(from, 16).ok()?,
            u64::from_str_radix(to, 16).ok()?,
        );
        (from <= address && address < to).then(|| rest[..4].to_string())
    })
}

/// Whether nothing of the guest's is at `address`: an empty mapping with no access, which takes
/// no memory and keeps the address from anything else of the host process's, and holds no bytes.
fn nothing_at(address: u64) -> bool {
    access_at(address).as_deref() == Some("---p") && peek(address).ok() == Some(page(0))
}

fn fill(address: u64, byte: u8) {
    // SAFETY: the test mapped a writable page there.
    unsafe { (address as *mut u8).write_bytes(byte, PAGE as usize) };
}

/// A page of the host process's own at `address`, full of `byte`.
fn fill_new(address: u64, byte: u8) {
    let flags = libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | libc::MAP_FIXED;
    let access = libc::PROT_READ | libc::PROT_WRITE;
    // SAFETY: the test set the addresses aside.
    let made = unsafe { libc::mmap(address as *mut _, PAGE as usize, access, flags, -1, 0) };
    assert_ne!(made, libc::MAP_FAILED);
    fill(address, byte);
}

fn page(byte: u8) -> Vec<u8> {
    vec![byte; PAGE as usize]
}

fn read(address: u64) -> Vec<u8> {
    // SAFETY: the test mapped a readable page there.
    unsafe { std::slice::from_raw_parts(address as *const u8, PAGE as usize) }.to_vec()
}

#[test]
fn fr49_a_page_of_the_pool_is_the_pools_file_at_the_guest_address() {
    let mut g = guest();
    g.pool.write(3 * PAGE, &page(7)).unwrap();
    g.space
        .apply([map(g.at, 1, 3 * PAGE, Access::READ_WRITE)])
        .unwrap();
    assert_eq!(read(g.at), page(7));
    // One page in host memory: a write at the guest address is the pool's.
    fill(g.at, 9);
    let mut seen = page(0);
    g.pool.read(3 * PAGE, &mut seen).unwrap();
    assert_eq!(seen, page(9));
    assert_eq!(access_at(g.at).as_deref(), Some("rw-s"));
}

/// What the address space knows of the guest is with whoever decides, never in the process: the
/// guest's code can write whatever the process can.
#[test]
fn fr49_the_room_holds_nothing_that_the_process_may_write() {
    let mut g = guest();
    g.space
        .apply([
            own(g.at, 4, 4 * PAGE),
            map(g.at + 8 * PAGE, 2, 0, Access::READ_WRITE),
        ])
        .unwrap();
    for page in 0..Room::len_for(POOL) / PAGE {
        assert_eq!(access_at(g.room + page * PAGE).unwrap()[..3], *"---");
    }
}

/// The host process's program, its stacks and what the kernel tells its threads are among the
/// guest's addresses, and no change may take their place.
#[test]
fn fr49_a_change_that_names_the_hosts_own_pages_is_refused() {
    let mut g = guest();
    let kept = g.at + 10 * PAGE;
    fill_new(kept, 5);
    g.space.keep(kept, 2 * PAGE);
    let access = Access::READ_WRITE;
    let refused = [
        map(kept, 1, 0, access),
        map(g.at, 11, 0, access),
        own(kept + PAGE, 4, 0),
        Change::Unmap {
            guest: g.at,
            pages: 32,
        },
        Change::MapFile {
            guest: kept,
            pages: 1,
            file: 0,
            at: 0,
            access,
        },
        Change::Home {
            guest: kept,
            pages: 1,
            at: 0,
            own: 0,
        },
        Change::Bring {
            guest: kept,
            pages: 1,
            at: 0,
            own: 0,
        },
    ];
    for change in refused {
        let error = g.space.apply([change]).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied);
        assert_eq!(read(kept), page(5), "{change:?}");
    }
    // What lies beside them is the guest's, and so are they once the host let go of them.
    let beside = [map(g.at, 10, 0, access), map(kept + 2 * PAGE, 1, 0, access)];
    g.space.apply(beside).unwrap();
    g.space.let_go(kept);
    g.space.apply([map(kept, 1, 0, access)]).unwrap();
    assert_eq!(read(kept), page(0));
}

#[test]
fn fr49_another_access_changes_only_the_access() {
    let mut g = guest();
    g.space
        .apply([map(g.at, 2, 0, Access::READ_WRITE)])
        .unwrap();
    fill(g.at, 4);
    g.space.apply([map(g.at, 2, 0, Access::READ)]).unwrap();
    assert_eq!(access_at(g.at).as_deref(), Some("r--s"));
    assert_eq!(read(g.at), page(4));
    assert_eq!(g.space.lookup(g.at), Some((0, Access::READ)));
    assert_eq!(g.space.lookup(g.at + PAGE), Some((PAGE, Access::READ)));
}

/// A process that forks may write none of its pages until the kernel says so again: those of the
/// pool and its own, which stay where they are with what is in them. What it could only read, and
/// what is beside the range, is as it was.
#[test]
fn nfr4_a_range_is_read_only_at_once_however_its_pages_lie() {
    let mut g = guest();
    let at = |page: u64| g.at + page * PAGE;
    let (first, second, third, code, hole, beside) = (at(0), at(1), at(2), at(3), at(4), at(5));
    g.space
        .apply([
            map(first, 1, 6 * PAGE, Access::READ_WRITE),
            own(second, 1, 2 * PAGE),
            map(third, 1, PAGE, Access::READ_WRITE),
            map(code, 1, 7 * PAGE, Access::READ_EXECUTE),
            map(beside, 1, 5 * PAGE, Access::READ_WRITE),
        ])
        .unwrap();
    for (byte, page) in (1..).zip([first, second, third]) {
        fill(page, byte);
    }
    g.space
        .apply([Change::ReadOnly {
            guest: first,
            pages: 5,
        }])
        .unwrap();
    for (byte, address, access) in [(1, first, "r--s"), (2, second, "r--p"), (3, third, "r--s")] {
        assert_eq!(access_at(address).as_deref(), Some(access));
        assert_eq!(read(address), page(byte));
        assert!(!g.space.lookup(address).unwrap().1.write);
    }
    assert_eq!(access_at(code).as_deref(), Some("r-xs"));
    assert_eq!(g.space.lookup(hole), None);
    assert_eq!(access_at(beside).as_deref(), Some("rw-s"));
    // The page is its own again to write, as it was.
    g.space.apply([own(second, 1, 2 * PAGE)]).unwrap();
    assert_eq!(read(second), page(2));
    fill(second, 9);
}

#[test]
fn fr49_a_page_of_its_own_is_private_memory_at_the_guest_address() {
    let mut g = guest();
    g.space.apply([own(g.at, 1, 5 * PAGE)]).unwrap();
    assert_eq!(read(g.at), page(0));
    fill(g.at, 3);
    assert_eq!(access_at(g.at).as_deref(), Some("rw-p"));
    // The pool's page has nothing of it.
    let mut pooled = page(1);
    g.pool.read(5 * PAGE, &mut pooled).unwrap();
    assert_eq!(pooled, page(0));
}

#[test]
fn fr49_an_unmapped_page_of_its_own_is_parked_and_moves_where_it_is_mapped_next() {
    let mut g = guest();
    g.space.apply([own(g.at, 1, 5 * PAGE)]).unwrap();
    fill(g.at, 6);
    g.space
        .apply([Change::Unmap {
            guest: g.at,
            pages: 1,
        }])
        .unwrap();
    // Still there, with no access: the guest's code faults on it.
    assert_eq!(access_at(g.at).as_deref(), Some("---p"));
    assert_eq!(peek(g.at).unwrap(), page(6));
    // Mapped where it was: allowed again.
    g.space.apply([own(g.at, 1, 5 * PAGE)]).unwrap();
    assert_eq!(read(g.at), page(6));
    // Mapped elsewhere: it moves there, and nothing is where it was.
    g.space
        .apply([
            Change::Unmap {
                guest: g.at,
                pages: 1,
            },
            own(g.at + 8 * PAGE, 1, 5 * PAGE),
        ])
        .unwrap();
    assert_eq!(read(g.at + 8 * PAGE), page(6));
    assert!(nothing_at(g.at));
}

/// Has a new empty mapping at `address` if nothing is there at this moment, as a thread of the
/// process that maps anywhere the host chooses may get. The address, when it was free.
fn take_if_free(address: u64) -> Option<u64> {
    // SAFETY: a new mapping only where nothing of this process is; nothing is touched.
    let at = unsafe {
        libc::mmap(
            address as *mut libc::c_void,
            PAGE as usize,
            libc::PROT_NONE,
            libc::MAP_PRIVATE
                | libc::MAP_ANONYMOUS
                | libc::MAP_NORESERVE
                | libc::MAP_FIXED_NOREPLACE,
            -1,
            0,
        )
    };
    if at == libc::MAP_FAILED {
        return None;
    }
    if at as u64 == address {
        return Some(address);
    }
    // A host from before the flag takes the address as a hint only, and placed it elsewhere.
    // SAFETY: the mapping made above, which nothing uses.
    unsafe { libc::munmap(at, PAGE as usize) };
    None
}

#[test]
fn fr49_a_parked_page_that_moves_never_leaves_its_address_free() {
    use std::sync::atomic::{AtomicBool, Ordering};
    const MOVES: u32 = 10_000;
    let mut g = guest();
    let (here, there) = (g.at, g.at + 8 * PAGE);
    g.space.apply([own(here, 1, 5 * PAGE)]).unwrap();
    fill(here, 6);
    // Another thread maps wherever it finds room, as the C library and a new thread's stack do:
    // it tries the two addresses the page moves between, all the while the page moves.
    let done = Arc::new(AtomicBool::new(false));
    let taker = {
        let done = done.clone();
        std::thread::spawn(move || {
            while !done.load(Ordering::Relaxed) {
                if let Some(taken) = take_if_free(here).or_else(|| take_if_free(there)) {
                    return Some(taken);
                }
            }
            None
        })
    };
    let mut at = here;
    for _ in 0..MOVES {
        let next = if at == here { there } else { here };
        g.space
            .apply([
                Change::Unmap {
                    guest: at,
                    pages: 1,
                },
                own(next, 1, 5 * PAGE),
            ])
            .unwrap();
        at = next;
    }
    done.store(true, Ordering::Relaxed);
    assert_eq!(taker.join().unwrap(), None);
    assert_eq!(read(at), page(6));
    let left = if at == here { there } else { here };
    assert!(nothing_at(left));
}

#[test]
fn fr49_a_page_of_its_own_that_something_is_mapped_over_keeps_its_bytes_on_the_shelf() {
    let mut g = guest();
    let room = g.space.room();
    g.pool.write(2 * PAGE, &page(8)).unwrap();
    g.space.apply([own(g.at, 1, 5 * PAGE)]).unwrap();
    fill(g.at, 6);
    // An empty place on the shelf cannot be read at all.
    assert!(peek(room.shelf(5 * PAGE)).is_err());
    g.space
        .apply([
            Change::Unmap {
                guest: g.at,
                pages: 1,
            },
            map(g.at, 1, 2 * PAGE, Access::READ),
        ])
        .unwrap();
    assert_eq!(read(g.at), page(8));
    // The parked page is on its place, among the room's addresses.
    assert_eq!(read(room.shelf(5 * PAGE)), page(6));
    assert!(room.shelf(5 * PAGE) >= room.at() && room.shelf(5 * PAGE) < room.at() + room.len());
    // A page mapped over without being unmapped first goes there too.
    g.space.apply([own(g.at + PAGE, 1, 6 * PAGE)]).unwrap();
    fill(g.at + PAGE, 2);
    g.space
        .apply([map(g.at + PAGE, 1, 2 * PAGE, Access::READ)])
        .unwrap();
    assert_eq!(read(room.shelf(6 * PAGE)), page(2));
    // Mapped again, each comes off its place with its bytes, and the place is empty again.
    g.space.apply([own(g.at + 9 * PAGE, 2, 5 * PAGE)]).unwrap();
    assert_eq!(read(g.at + 9 * PAGE), page(6));
    assert_eq!(read(g.at + 10 * PAGE), page(2));
    assert!(peek(room.shelf(5 * PAGE)).is_err());
    assert!(peek(room.shelf(6 * PAGE)).is_err());
}

/// The kernel copies many pages at once, and has to know where each is: pages that lie side by side in
/// the process are one part, wherever the kernel's changes came from.
#[test]
fn nfr4_the_pages_a_process_has_of_its_own_are_found_where_each_is() {
    let mut g = guest();
    let shelf = |page: u64| g.space.room().shelf(page * PAGE);
    let shelves = [shelf(6), shelf(7)];
    let at = |g: &Guest, from, len| g.space.own_at(from, len).collect::<Vec<_>>();
    assert_eq!(at(&g, 5 * PAGE, PAGE), [], "none is its own yet");
    // Two changes, and pages side by side after both. Page 9 is not the process's.
    g.space
        .apply([own(g.at, 2, 5 * PAGE), own(g.at + 2 * PAGE, 2, 7 * PAGE)])
        .unwrap();
    assert_eq!(at(&g, 5 * PAGE, 6 * PAGE), [(g.at, 4 * PAGE)]);
    let within = at(&g, 5 * PAGE + 100, PAGE);
    assert_eq!(within, [(g.at + 100, PAGE)], "from byte to byte");
    assert_eq!(at(&g, 9 * PAGE, PAGE), []);
    // One that has no access now is where it was, and one that something is mapped over is not.
    g.space
        .apply([
            Change::Unmap {
                guest: g.at,
                pages: 1,
            },
            map(g.at + PAGE, 2, 2 * PAGE, Access::READ),
        ])
        .unwrap();
    assert_eq!(shelves[1], shelves[0] + PAGE);
    let parts = [
        (g.at, PAGE),
        (shelves[0], 2 * PAGE),
        (g.at + 3 * PAGE, PAGE - 1),
    ];
    assert_eq!(at(&g, 5 * PAGE, 4 * PAGE - 1), parts);
    // Nothing goes on behind a page that is gone.
    (g.space)
        .apply([Change::Drop {
            pages: 1,
            at: 7 * PAGE,
            own: 7 * PAGE,
        }])
        .unwrap();
    assert_eq!(
        at(&g, 5 * PAGE, 4 * PAGE),
        parts[..1]
            .iter()
            .copied()
            .chain([(shelves[0], PAGE)])
            .collect::<Vec<_>>()
    );
}

#[test]
fn fr49_a_page_the_kernel_still_keeps_makes_way_for_what_the_host_maps_there() {
    let mut g = guest();
    let room = g.space.room();
    g.space.apply([own(g.at, 3, 5 * PAGE)]).unwrap();
    for (index, byte) in [(0, 4), (1, 5), (2, 6)] {
        fill(g.at + index * PAGE, byte);
    }
    let unmap = Change::Unmap {
        guest: g.at,
        pages: 3,
    };
    g.space.apply([unmap]).unwrap();
    // The last two pages of the three become a thread's own pages of the host's.
    let theirs = g.at + PAGE;
    g.space.make_way(theirs, 2).unwrap();
    assert!(nothing_at(theirs) && nothing_at(theirs + PAGE));
    // The kernel finds the pages on their places, and the one beside them where it was.
    assert_eq!(read(room.shelf(6 * PAGE)), page(5));
    assert_eq!(read(room.shelf(7 * PAGE)), page(6));
    assert_eq!(peek(g.at).unwrap(), page(4));
    // SAFETY: the addresses are the test's, and nothing is there.
    let mapped = unsafe {
        libc::mmap(
            theirs as *mut libc::c_void,
            2 * PAGE as usize,
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | libc::MAP_FIXED,
            -1,
            0,
        )
    };
    assert_eq!(mapped as u64, theirs);
    fill(theirs, 8);
    fill(theirs + PAGE, 9);
    // The kernel lets go of its pages only now, which leaves what is mapped there.
    let dropped = Change::Drop {
        pages: 3,
        at: 5 * PAGE,
        own: 5 * PAGE,
    };
    g.space.apply([dropped]).unwrap();
    assert_eq!(
        (read(theirs), read(theirs + PAGE)),
        (page(8), page(9)),
        "a page the kernel dropped took what the host had mapped there"
    );
    assert!(nothing_at(g.at));
    assert!(peek(room.shelf(6 * PAGE)).is_err());
}

#[test]
fn fr49_a_page_of_its_own_brought_into_the_pool_keeps_its_bytes_where_the_code_has_it() {
    let mut g = guest();
    g.space.apply([own(g.at, 2, 4 * PAGE)]).unwrap();
    fill(g.at, 5);
    fill(g.at + PAGE, 1);
    // One of them parked: it is brought too, and is mapped nowhere after.
    g.space
        .apply([
            Change::Unmap {
                guest: g.at + PAGE,
                pages: 1,
            },
            Change::Bring {
                guest: g.at,
                pages: 2,
                at: 4 * PAGE,
                own: 4 * PAGE,
            },
        ])
        .unwrap();
    let mut pooled = page(0);
    g.pool.read(4 * PAGE, &mut pooled).unwrap();
    assert_eq!(pooled, page(5));
    g.pool.read(5 * PAGE, &mut pooled).unwrap();
    assert_eq!(pooled, page(1));
    assert_eq!(read(g.at), page(5));
    assert_eq!(access_at(g.at).as_deref(), Some("rw-s"));
    assert!(nothing_at(g.at + PAGE));
    // It is the pool's page now.
    fill(g.at, 9);
    g.pool.read(4 * PAGE, &mut pooled).unwrap();
    assert_eq!(pooled, page(9));
}

#[test]
fn fr49_a_page_brought_that_the_process_never_had_is_zeros() {
    let mut g = guest();
    g.pool.write(7 * PAGE, &page(3)).unwrap();
    g.space
        .apply([Change::Bring {
            guest: g.at,
            pages: 1,
            at: 7 * PAGE,
            own: 7 * PAGE,
        }])
        .unwrap();
    let mut pooled = page(1);
    g.pool.read(7 * PAGE, &mut pooled).unwrap();
    assert_eq!(pooled, page(0));
}

#[test]
fn fr49_a_page_that_goes_home_keeps_its_bytes_and_is_the_processs_own() {
    let mut g = guest();
    g.pool.write(8 * PAGE, &page(4)).unwrap();
    g.pool.write(9 * PAGE, &page(5)).unwrap();
    g.space
        .apply([map(g.at, 1, 8 * PAGE, Access::READ_WRITE)])
        .unwrap();
    g.space
        .apply([Change::Home {
            guest: g.at,
            pages: 2,
            at: 8 * PAGE,
            own: 8 * PAGE,
        }])
        .unwrap();
    assert_eq!(read(g.at), page(4));
    assert_eq!(access_at(g.at).as_deref(), Some("rw-p"));
    // The kernel gives the pool's pages back: the process's own keep their bytes.
    g.pool.discard(8 * PAGE, 2 * PAGE).unwrap();
    assert_eq!(read(g.at), page(4));
    // The one that was mapped nowhere is on its place, and comes off it when it is mapped.
    assert_eq!(read(g.space.room().shelf(9 * PAGE)), page(5));
    g.space.apply([own(g.at + PAGE, 1, 9 * PAGE)]).unwrap();
    assert_eq!(read(g.at + PAGE), page(5));
}

/// How a collector of garbage moves what it keeps: a copy, and the change that maps it. Each holds
/// what the page held at that point among the changes, whatever happens to the page after.
#[test]
fn fr49_a_copy_of_its_own_page_is_mapped_with_what_the_page_held_then() {
    let mut g = guest();
    let copy = |at: u64, from: u64| Change::Copy {
        at: at * PAGE,
        from: from * PAGE,
    };
    let (from, to) = (g.at, g.at + 32 * PAGE);
    g.space.apply([own(from, 1, 0)]).unwrap();
    // More of them than the process makes copies in at once.
    for page in 1..=20u64 {
        fill(from, page as u8);
        g.space
            .apply([copy(page, 0), own(to + page * PAGE, 1, page * PAGE)])
            .unwrap();
    }
    fill(from, 99);
    for page in 1..=20u64 {
        assert_eq!(read(to + page * PAGE), self::page(page as u8));
        assert_eq!(access_at(to + page * PAGE).as_deref(), Some("rw-p"));
    }
    // The page goes right after it was copied, and the copy may only be read.
    let read_only = Change::MapOwn {
        guest: to,
        pages: 1,
        at: 21 * PAGE,
        own: 21 * PAGE,
        access: Access::READ,
    };
    let gone = [
        Change::Unmap {
            guest: from,
            pages: 1,
        },
        Change::Drop {
            pages: 1,
            at: 0,
            own: 0,
        },
    ];
    g.space.apply([copy(21, 0), read_only]).unwrap();
    g.space.apply(gone).unwrap();
    assert_eq!(read(to), self::page(99));
    assert_eq!(access_at(to).as_deref(), Some("r--p"));
    // One that the kernel took away and keeps, and one the process never had.
    g.space
        .apply([
            Change::Unmap {
                guest: to,
                pages: 1,
            },
            copy(22, 21),
            own(from, 1, 22 * PAGE),
            copy(23, 40),
            own(from + PAGE, 1, 23 * PAGE),
        ])
        .unwrap();
    assert_eq!(read(from), self::page(99));
    assert_eq!(read(from + PAGE), self::page(0));
    fill(from + PAGE, 5);
    assert_eq!(read(from + PAGE), self::page(5));
}

/// The kernel did not map the copy after all, or not yet: it is on its place, where the kernel's
/// process finds it, and is mapped from there.
#[test]
fn fr49_a_copy_that_is_not_mapped_next_is_on_its_place() {
    let mut g = guest();
    let room = g.space.room();
    g.space.apply([own(g.at, 1, 0)]).unwrap();
    fill(g.at, 7);
    let copies = [1, 2].map(|at| Change::Copy {
        at: at * PAGE,
        from: 0,
    });
    g.space.apply(copies).unwrap();
    assert_eq!(read(room.shelf(PAGE)), page(7));
    assert_eq!(read(room.shelf(2 * PAGE)), page(7));
    g.space.apply([own(g.at + PAGE, 1, PAGE)]).unwrap();
    assert_eq!(read(g.at + PAGE), page(7));
    g.space
        .apply([Change::Drop {
            pages: 1,
            at: 2 * PAGE,
            own: 2 * PAGE,
        }])
        .unwrap();
    assert!(peek(room.shelf(2 * PAGE)).is_err());
}

#[test]
fn fr49_a_dropped_page_goes_and_comes_back_as_zeros() {
    let mut g = guest();
    let room = g.space.room();
    g.space.apply([own(g.at, 2, 0)]).unwrap();
    fill(g.at, 7);
    fill(g.at + PAGE, 8);
    g.space
        .apply([
            Change::Unmap {
                guest: g.at,
                pages: 1,
            },
            map(g.at + PAGE, 1, 10 * PAGE, Access::READ),
            Change::Drop {
                pages: 2,
                at: 0,
                own: 0,
            },
        ])
        .unwrap();
    // The parked one is gone from its address, the shelved one from its place.
    assert!(nothing_at(g.at));
    assert!(peek(room.shelf(PAGE)).is_err());
    g.space.apply([own(g.at, 2, 0)]).unwrap();
    assert_eq!(read(g.at), page(0));
    assert_eq!(read(g.at + PAGE), page(0));
}

/// The kernel made a copy for the process and did not map it after all, as the first page of its
/// own the process ever had. It goes with the drop, and with the program, and the next page
/// there is zeros.
#[test]
fn fr49_a_page_of_its_own_that_was_never_mapped_goes_too() {
    for next_program in [false, true] {
        let mut g = guest();
        let room = g.space.room();
        g.pool.write(9 * PAGE, &page(5)).unwrap();
        g.space
            .apply([Change::Home {
                guest: 0,
                pages: 1,
                at: 9 * PAGE,
                own: 9 * PAGE,
            }])
            .unwrap();
        assert_eq!(read(room.shelf(9 * PAGE)), page(5));
        if next_program {
            g.space.clear().unwrap();
        } else {
            g.space
                .apply([Change::Drop {
                    pages: 1,
                    at: 9 * PAGE,
                    own: 9 * PAGE,
                }])
                .unwrap();
        }
        assert!(peek(room.shelf(9 * PAGE)).is_err());
        g.space.apply([own(g.at, 1, 9 * PAGE)]).unwrap();
        assert_eq!(read(g.at), page(0));
    }
}

#[test]
fn fr49_a_page_of_its_own_mapped_at_two_addresses_is_one_page() {
    let mut g = guest();
    g.space.apply([own(g.at, 1, 12 * PAGE)]).unwrap();
    fill(g.at, 3);
    g.space.apply([own(g.at + 4 * PAGE, 1, 12 * PAGE)]).unwrap();
    assert_eq!(read(g.at + 4 * PAGE), page(3));
    fill(g.at + 4 * PAGE, 6);
    assert_eq!(read(g.at), page(6));
    // The kernel's process finds it on its place.
    assert_eq!(read(g.space.room().shelf(12 * PAGE)), page(6));
}

#[test]
fn fr49_a_cleared_address_space_has_nothing_mapped() {
    let mut g = guest();
    g.space
        .apply([
            own(g.at, 1, 0),
            map(g.at + PAGE, 1, PAGE, Access::READ),
            own(g.at + 2 * PAGE, 1, 2 * PAGE),
            Change::Unmap {
                guest: g.at + 2 * PAGE,
                pages: 1,
            },
        ])
        .unwrap();
    g.space.clear().unwrap();
    assert_eq!(g.space.pages(), 0);
    for page in 0..3 {
        assert!(nothing_at(g.at + page * PAGE));
    }
}

/// The queue has both its ends on this side: what the kernel queues, whoever applies it takes.
#[test]
fn fr49_the_queue_is_read_where_the_kernel_writes_it() {
    let mut g = guest();
    let kernel = Changes::new(g.pool.clone(), 20 * PAGE, 2);
    let reader = Changes::new(g.pool.clone(), 20 * PAGE, 2);
    let sent = [
        own(g.at, 3, 4 * PAGE),
        map(g.at + 8 * PAGE, 1, PAGE, Access::READ_WRITE),
        Change::Unmap {
            guest: g.at,
            pages: 1,
        },
    ];
    for change in sent {
        assert!(kernel.push(change));
    }
    reader.apply(|taken| g.space.apply(taken)).unwrap();
    assert_eq!(kernel.applied(), 3);
    assert!(kernel.applied_since(kernel.written()));
    assert_eq!(g.space.pages(), 3);
}

#[test]
fn fr49_the_kernels_memory_is_read_and_written_through_the_pools_file() {
    let g = guest();
    g.file.write(PAGE + 8, b"extended").unwrap();
    let mut seen = [0; 8];
    g.pool.read(PAGE + 8, &mut seen).unwrap();
    assert_eq!(&seen, b"extended");
    g.pool.write(2 * PAGE, b"state").unwrap();
    let mut back = [0; 5];
    g.file.read(2 * PAGE, &mut back).unwrap();
    assert_eq!(&back, b"state");
    assert!(g.file.read(POOL - 2, &mut back).is_err());
}

/// A page a forked child shares is mapped for reading alone. One thread of the parent writes it and
/// gets a copy in its place; what the others can do at the address meanwhile is looked at each time
/// the host has moved a page and before anything else happens.
#[test]
fn fr49_no_thread_finds_an_empty_page_where_a_copy_takes_the_place_of_a_shared_one() {
    let seen: Arc<Mutex<Vec<(&str, String)>>> = Arc::default();
    let told = seen.clone();
    let mut g = guest_telling(|at| {
        Box::new(move |from, to| {
            assert!(from == at || to == at);
            let moved = if to == at { "came" } else { "left" };
            told.lock().unwrap().push((moved, access_at(at).unwrap()));
        })
    });
    let at = g.at;
    let own = |page: u64, access| Change::MapOwn {
        guest: at,
        pages: 1,
        at: page,
        own: page,
        access,
    };
    let (shared, copied) = (5 * PAGE, 6 * PAGE);
    for (page, byte) in [(copied, 6), (shared, 5)] {
        g.space.apply([own(page, Access::READ_WRITE)]).unwrap();
        fill(at, byte);
    }
    let shares = Change::ReadOnly {
        guest: at,
        pages: 1,
    };
    g.space.apply([shares]).unwrap();
    seen.lock().unwrap().clear();
    // The copy, first for reading alone, then what was there for writing.
    g.space.apply([own(copied, Access::READ)]).unwrap();
    g.space.apply([own(shared, Access::READ_WRITE)]).unwrap();
    let right = [
        ("left", "---p"),
        ("came", "r--p"),
        ("left", "---p"),
        ("came", "rw-p"),
    ];
    let seen = std::mem::take(&mut *seen.lock().unwrap());
    assert_eq!(seen, right.map(|(what, how)| (what, how.to_string())));
    assert_eq!(read(at), page(5));
}
