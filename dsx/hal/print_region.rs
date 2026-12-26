//! What the memory of a printed document looks like, and the document as the window manager reads
//! it there.
//!
//! The guest's agent makes the memory on a link of its own ([`crate::print_link`]), reads the
//! app's PDF straight into it, and the window manager reads it in the memory it took. The document
//! is written once and copied nowhere.
//!
//! The memory starts with a header the agent writes ([`write_header`]): the magic [`MAGIC`], the
//! id the layout named, and the memory's length, each eight bytes, little endian. The document
//! starts at [`SLOTS_START`].
//!
//! Nothing here names a host operating system API.

use std::sync::Arc;

use crate::video_slots::SharedRegion;

/// The first eight bytes of the memory's header.
pub const MAGIC: [u8; 8] = *b"DSAPDOC1";

/// Where the document starts: the header has the first 64 KiB to itself, the largest page a host
/// or guest maps such memory in.
pub const SLOTS_START: usize = 64 * 1024;

/// The smallest memory worth making: the header and room for a document of a few pages with
/// pictures.
pub const MIN_REGION_BYTES: u64 = (SLOTS_START + 4 * 1024 * 1024) as u64;

/// Writes the region's header into its first bytes: [`MAGIC`], `id` and `len`.
pub fn write_header(bytes: &mut [u8], id: u64, len: u64) -> bool {
    if bytes.len() < 24 {
        return false;
    }
    bytes[..8].copy_from_slice(&MAGIC);
    bytes[8..16].copy_from_slice(&id.to_le_bytes());
    bytes[16..24].copy_from_slice(&len.to_le_bytes());
    true
}

/// The id and the length a region's header gives, or `None` when it has no print documents'
/// header.
pub fn read_header(bytes: &[u8]) -> Option<(u64, u64)> {
    if bytes.len() < 24 || bytes[..8] != MAGIC {
        return None;
    }
    let id = u64::from_le_bytes(bytes[8..16].try_into().ok()?);
    let len = u64::from_le_bytes(bytes[16..24].try_into().ok()?);
    Some((id, len))
}

/// Reads the header of `region`, a view whose first page is committed, and checks it against the
/// view: the region's id, or why the view is not a print documents' region.
pub fn region_id(region: &dyn SharedRegion) -> Result<u64, String> {
    let len = region.len();
    if (len as u64) < MIN_REGION_BYTES {
        return Err(format!(
            "the shared print document region of {len} bytes is smaller than {MIN_REGION_BYTES}"
        ));
    }
    // SAFETY: the view is `len` bytes long, at least 24, and outlives this read; its first page
    // is committed by whoever made the region.
    let header = unsafe { std::slice::from_raw_parts(region.as_ptr(), 24) };
    let (id, said) = read_header(header).ok_or_else(|| {
        "the shared print document region has no header; the service did not make it".to_string()
    })?;
    if said > len as u64 || id == 0 {
        return Err(format!(
            "the shared print document region's header says {said} bytes and id {id:x}, but the \
             view has {len}"
        ));
    }
    Ok(id)
}

/// Where the guest writes one layout's document: the id of its memory, the place in it and the
/// room there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DocumentSlot {
    pub region_id: u64,
    pub offset: u64,
    pub len: u64,
}

/// A document the window manager reads where it lies, in the memory it took. The memory
/// goes back with the last reference.
pub struct RegionPdf {
    region: Arc<dyn SharedRegion>,
    offset: usize,
    len: usize,
}

impl RegionPdf {
    /// The `len` bytes from `offset` of `region`, whose header carries `region_id`. An error says
    /// why they cannot be read here (another region, a place outside it).
    pub fn new(
        region: Arc<dyn SharedRegion>,
        region_id: u64,
        offset: u64,
        len: u64,
    ) -> Result<RegionPdf, String> {
        let id = self::region_id(region.as_ref())?;
        if id != region_id {
            return Err(format!(
                "the document lies in shared memory {region_id:x}, but this desktop session \
                 sees {id:x}"
            ));
        }
        let (offset, len) = (offset as usize, len as usize);
        if offset < SLOTS_START || len == 0 || offset.saturating_add(len) > region.len() {
            return Err(format!(
                "the document's {len} bytes at {offset} lie outside the shared memory"
            ));
        }
        Ok(RegionPdf {
            region,
            offset,
            len,
        })
    }

    /// Where the document starts in this process's memory, for a host API that reads it there.
    pub fn as_ptr(&self) -> *const u8 {
        // SAFETY: inside the view (checked in `new`).
        unsafe { self.region.as_ptr().add(self.offset) }
    }
}

impl std::ops::Deref for RegionPdf {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        // SAFETY: inside the view, whose memory the kernel gave for this document alone and which
        // lives as long as `region`.
        unsafe { std::slice::from_raw_parts(self.as_ptr(), self.len) }
    }
}

impl std::fmt::Debug for RegionPdf {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RegionPdf")
            .field("offset", &self.offset)
            .field("len", &self.len)
            .finish()
    }
}

/// A document's memory in this process, for tests: what the kernel would give, without a guest.
pub fn memory_region(len: usize, id: u64) -> Arc<crate::video_slots::MemoryRegion> {
    let region = Arc::new(crate::video_slots::MemoryRegion::new(len, id));
    // SAFETY: the region is new, nothing else refers to it, and it is at least 24 bytes.
    let header = unsafe { std::slice::from_raw_parts_mut(region.as_ptr(), 24.min(len)) };
    write_header(header, id, len as u64);
    region
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fr26_a_view_of_another_region_does_not_read_the_document() {
        let region = memory_region(8 * 1024 * 1024, 0x5150);
        let read = |id, offset, len| RegionPdf::new(region.clone(), id, offset, len);
        assert!(read(0x9999, SLOTS_START as u64, 10).is_err());
        // Nor a place in the header or past the memory's end.
        assert!(read(0x5150, 0, 10).is_err());
        assert!(read(0x5150, SLOTS_START as u64, 8 * 1024 * 1024).is_err());
        assert_eq!(read(0x5150, SLOTS_START as u64, 10).unwrap().len(), 10);
    }
}
