//! GUID partition tables: finding a disk's partitions by name.

use std::io::{self, Read, Seek, SeekFrom};

/// The sector size of every disk DSA makes.
pub const SECTOR: u64 = 512;

/// One partition: its name and where it lies, in bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Partition {
    pub name: String,
    pub start: u64,
    pub len: u64,
}

fn invalid(why: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, why.into())
}

/// Reads the partition table of `disk`.
pub fn partitions(disk: &mut (impl Read + Seek)) -> io::Result<Vec<Partition>> {
    let mut header = [0u8; SECTOR as usize];
    disk.seek(SeekFrom::Start(SECTOR))?;
    disk.read_exact(&mut header)?;
    if &header[0..8] != b"EFI PART" {
        return Err(invalid("the disk has no GUID partition table"));
    }
    let entries_lba = u64::from_le_bytes(header[72..80].try_into().unwrap());
    let count = u32::from_le_bytes(header[80..84].try_into().unwrap()) as usize;
    let entry_size = u32::from_le_bytes(header[84..88].try_into().unwrap()) as usize;
    if !(128..=4096).contains(&entry_size) || count > 1024 {
        return Err(invalid(
            "the partition table's entry size or count is not plausible",
        ));
    }
    // Read whole sectors, which raw disk devices require.
    let bytes = (count * entry_size).div_ceil(SECTOR as usize) * SECTOR as usize;
    let mut table = vec![0u8; bytes];
    let entries_offset = entries_lba
        .checked_mul(SECTOR)
        .ok_or_else(|| invalid("partition table location overflows"))?;
    disk.seek(SeekFrom::Start(entries_offset))?;
    disk.read_exact(&mut table)?;
    let mut found = Vec::new();
    for entry in table.chunks(entry_size).take(count) {
        if entry[0..16].iter().all(|&b| b == 0) {
            continue;
        }
        let first = u64::from_le_bytes(entry[32..40].try_into().unwrap());
        let last = u64::from_le_bytes(entry[40..48].try_into().unwrap());
        if last < first {
            return Err(invalid("partition last sector is before first sector"));
        }
        let sectors = last
            .checked_sub(first)
            .and_then(|diff| diff.checked_add(1))
            .ok_or_else(|| invalid("partition sector count overflows"))?;
        let len = sectors
            .checked_mul(SECTOR)
            .ok_or_else(|| invalid("partition length in bytes overflows"))?;
        let start = first
            .checked_mul(SECTOR)
            .ok_or_else(|| invalid("partition start in bytes overflows"))?;
        let units: Vec<u16> = entry[56..128]
            .chunks(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .take_while(|&u| u != 0)
            .collect();
        found.push(Partition {
            name: String::from_utf16_lossy(&units),
            start,
            len,
        });
    }
    Ok(found)
}
