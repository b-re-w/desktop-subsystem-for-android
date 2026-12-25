//! The graphics memory of the guest: how large its window is, and the layout of the grants table
//! and the release slots, before the renderer hands the window out.
//!
//! Three parts, laid out the same on every host (the renderer's allocator and the guest
//! kernel's driver keep the rest of the layout, `dsx/hal/graphics/include/dsx_graphics_memory.h`
//! and `dsx/kernel/linux/arch/hosted/net/graphics_memory.c`, and a test keeps the constants here in
//! step with both):
//!
//! - the grants table, which the guest may only read: a header, then one entry for each grant
//!   the renderer may give out. An entry names where its grant lies in the data window, how
//!   long it is and its key.
//! - the release slots, which the guest writes: one u64 for each entry, where the guest's
//!   kernel says it bound or let go of that entry's grant.
//! - the data window, where Vulkan host-visible memory and gralloc buffers' staging copies
//!   live. Only the parts a grant covers are backed by memory: each grant is a piece of its
//!   own, made when the renderer needs it and dropped when the guest has let go of it, so the
//!   memory and its commit follow use.
//!
//! The table and the slots follow use too, a unit of [`UNIT_SLOTS`] entries at a time
//! ([`TABLE_UNIT_BYTES`]: the unit's part of the table, then its part of the slots, in one
//! piece of memory). The first unit is there from the start, since it holds the header; the
//! renderer asks for the next when every entry is in use and lets the last go once none of its
//! entries is. The table can hold as many grants as the window can, each of a granule
//! ([`table_units_max`]), so an allocation never finds the table full while the window has room.
//!
//! The memory of every piece and unit is the guest kernel's own, which it lends the renderer on
//! a link ([`crate::graphics_link`], [`crate::lent_graphics`]). The window is only the renderer's
//! address space, which costs nothing until a piece backs part of it. It has no size limit of its
//! own: unless the user's settings set a cap, it is as large as the host's memory
//! ([`data_window`]), so a piece is refused only when there is no memory for it or when it would
//! pass the cap the user chose. With a cap, the window holds a layout in which a grant that fits
//! under the cap always finds a place ([`cap_layout_bytes`]), so the window's free ranges never
//! stand in for the cap.

/// The unit the data window is handed out in.
pub const GRANULE: u64 = 64 * 1024;

/// The first eight bytes of the grants table. The 3 says the table and the slots grow by units,
/// entry `n` at `(n + 1) * 64` of the table and its slot at `(n + 1) * 8` of the slots.
pub const GRANTS_MAGIC: [u8; 8] = *b"DSAGRNT3";

/// The table's header, then the entries of [`GRANT_ENTRY_BYTES`], the first right after it.
pub const GRANTS_HEADER_BYTES: u64 = 64;
pub const GRANT_ENTRY_BYTES: u64 = 64;

/// A release slot: one u64 for each entry, the first u64 of the slots unused, so entry `n`'s
/// slot lies in the same unit as the entry.
pub const RELEASE_SLOT_ENTRY_BYTES: u64 = 8;

/// The entries a unit of the table holds room for: the first unit's first room is the header.
pub const UNIT_SLOTS: u64 = 8192;

/// A unit's part of the table, and of the release slots: whole granules, so each maps in its
/// place on its own.
pub const UNIT_TABLE_BYTES: u64 = UNIT_SLOTS * GRANT_ENTRY_BYTES;
pub const UNIT_SLOT_BYTES: u64 = UNIT_SLOTS * RELEASE_SLOT_ENTRY_BYTES;

/// The memory of a unit: its part of the table, then its part of the slots.
pub const TABLE_UNIT_BYTES: u64 = UNIT_TABLE_BYTES + UNIT_SLOT_BYTES;

/// The grants `units` units of the table hold: every room but the header's.
pub fn table_slots(units: u64) -> u64 {
    (units * UNIT_SLOTS).saturating_sub(1)
}

/// The unit of the table that holds entry `slot` and its release slot.
pub fn table_unit_of(slot: u64) -> u64 {
    (slot + 1) / UNIT_SLOTS
}

/// The most units the table of `window` may grow to: room for as many grants as the window
/// holds when each is one granule, the smallest a grant is. So the table is never what refuses
/// a grant while the window has room.
pub fn table_units_max(window: &DataWindow) -> u64 {
    window.window_bytes / GRANULE / UNIT_SLOTS + 1
}

/// The header's fields, as little-endian u64s at these offsets after the magic.
pub const GRANTS_REGION_ID_AT: usize = 8;
pub const GRANTS_DATA_LENGTH_AT: usize = 16;
pub const GRANTS_GRANULE_AT: usize = 24;
/// Where the data window starts after the release slots: 0, since they lie apart from it.
pub const GRANTS_ACK_BYTES_AT: usize = 32;
pub const GRANTS_GENERATION_AT: usize = 40;
pub const GRANTS_NEXT_SEQ_AT: usize = 48;
/// How many entries the table holds now ([`table_slots`] of the units backed): the renderer
/// writes it as the table grows and shrinks, and the guest reads no entry past it.
pub const GRANTS_SLOTS_AT: usize = 56;

/// The smallest window worth making: one 16 MiB block, the unit a guest driver allocates
/// host-visible memory in.
pub const MIN_WINDOW_BYTES: u64 = 16 * 1024 * 1024;

/// The window when the user set no cap and the host's memory is unknown.
pub const FALLBACK_WINDOW_BYTES: u64 = 16 * 1024 * 1024 * 1024;

/// The data window a guest gets, and the cap the user's settings put on what is backed in it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DataWindow {
    /// The window's size: a power of two.
    pub window_bytes: u64,
    /// What may be backed at once, when the user set a cap; `None` for no cap but the host's
    /// memory.
    pub cap_bytes: Option<u64>,
}

/// The largest window a cap gets for its layout ([`cap_layout_bytes`]) on a host whose window
/// with no cap is smaller: the window a 64 GiB host gets with no cap. The window is address space
/// of the renderer's, beside everything else the graphics driver maps there.
pub const CAPPED_WINDOW_LIMIT_BYTES: u64 = 64 * 1024 * 1024 * 1024;

/// How many size classes the layout of a cap of `cap_granules` granules has: class `k` holds
/// grants of more than `2^(k-1)` and at most `2^k` granules, up to the first class whose grants
/// reach the cap.
pub fn cap_class_count(cap_granules: u64) -> u64 {
    if cap_granules == 0 {
        return 0;
    }
    cap_granules
        .checked_next_power_of_two()
        .map_or(0, |top| u64::from(top.trailing_zeros()) + 1)
}

/// The granules class `class` of a cap of `cap_granules` granules takes in the window: room for
/// twice the cap, in whole slots of `2^class` granules.
///
/// A grant of the class lies at the start of a slot of its own, and is more than half the slot
/// (a grant of one granule fills its slot). So the slots in use cover at most twice what the
/// class's grants are, and while what the window holds and a new grant of `l` granules stay
/// within the cap, the slots in use cover at most `2 * (cap - l)` granules: less than twice the
/// cap less one slot, since a slot is less than `2 * l`. A class of twice the cap always has a
/// free slot left for it, however the grants before it came and went.
pub fn cap_class_granules(cap_granules: u64, class: u64) -> u64 {
    let slot = 1u64 << class;
    (2 * cap_granules).div_ceil(slot) * slot
}

/// The bytes the layout of a cap of `cap_bytes` takes, its classes one after the other from
/// the window's start ([`cap_class_granules`]); the renderer lays a capped window out this way
/// when the window holds it. `None` when it does not fit in 64 bits.
pub fn cap_layout_bytes(cap_bytes: u64) -> Option<u64> {
    let granules = cap_bytes / GRANULE;
    let mut total = 0u64;
    for class in 0..cap_class_count(granules) {
        total = total.checked_add(cap_class_granules(granules, class))?;
    }
    total.checked_mul(GRANULE)
}

/// The window with no cap: the host's memory (`host_memory_bytes`, 0 when unknown) as a power of
/// two.
fn uncapped_window_bytes(host_memory_bytes: u64) -> Option<u64> {
    let host = if host_memory_bytes == 0 {
        FALLBACK_WINDOW_BYTES
    } else {
        host_memory_bytes
    };
    host.max(MIN_WINDOW_BYTES).checked_next_power_of_two()
}

/// The data window for a setting of `mb` MiB on a host with `host_memory_bytes` of physical
/// memory (0 when unknown). `None` when the setting turns it off (0) or is too small to hold
/// one block. `None` for `mb` is no cap: the window is as large as the host's memory, so the
/// guest's graphics memory can grow until the host has none left.
///
/// A cap limits what is backed at once, not where a piece lies, so the cap, never the window,
/// must be what refuses a grant: one that fits under the cap must always find a free range in
/// the window, however pieces let go in the middle left it. So the window holds the cap's
/// layout ([`cap_layout_bytes`]), in which a grant that fits under the cap always has a place
/// ([`cap_class_granules`]), as a power of two. A window as large as only the cap, or
/// twice the cap, does not do that: once grants of many sizes come and go, the free ranges can
/// all be shorter than a grant that fits under the cap, whatever an allocator does.
///
/// The window is no larger than the one with no cap or [`CAPPED_WINDOW_LIMIT_BYTES`], whichever
/// is larger, so a cap takes no more of the renderer's address space than a large host does. A cap whose layout passes that (a cap of more
/// than 2 GiB on a host of 64 GiB or less) gets that window, or the smallest power of two past
/// the cap when the cap passes it, and the renderer hands it out first fit: there a grant that
/// fits under the cap can still find no free range once grants of many sizes came and went.
pub fn data_window(mb: Option<u64>, host_memory_bytes: u64) -> Option<DataWindow> {
    match mb {
        Some(0) => None,
        Some(mb) => {
            let cap = mb.checked_mul(1024 * 1024)?;
            if cap < MIN_WINDOW_BYTES {
                return None;
            }
            let cap = cap.div_ceil(GRANULE) * GRANULE;
            let limit = uncapped_window_bytes(host_memory_bytes)?.max(CAPPED_WINDOW_LIMIT_BYTES);
            let layout = cap_layout_bytes(cap).and_then(u64::checked_next_power_of_two);
            let window_bytes = match layout {
                Some(layout) if layout <= limit => layout,
                _ => limit.max(cap.checked_add(1)?.checked_next_power_of_two()?),
            };
            Some(DataWindow {
                window_bytes,
                cap_bytes: Some(cap),
            })
        }
        None => Some(DataWindow {
            window_bytes: uncapped_window_bytes(host_memory_bytes)?,
            cap_bytes: None,
        }),
    }
}

/// Writes the grants table's header into `table` (the start of the first unit, zero after the
/// header) for a data window of `data_len` whose release slots take its first `ack_bytes`,
/// with the id `id`, and the entries of one unit. False when `table` is too short.
pub fn write_grants_header(table: &mut [u8], id: u64, data_len: u64, ack_bytes: u64) -> bool {
    if (table.len() as u64) < GRANTS_HEADER_BYTES {
        return false;
    }
    table[..8].copy_from_slice(&GRANTS_MAGIC);
    let fields = [id, data_len, GRANULE, ack_bytes, 0, 1, table_slots(1)];
    for (i, value) in fields.iter().enumerate() {
        let at = 8 + i * 8;
        table[at..at + 8].copy_from_slice(&value.to_le_bytes());
    }
    true
}
