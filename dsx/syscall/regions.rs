//! Where in a compartment each part of a guest process's addresses is.
//!
//! A process uses addresses of the whole range a host program has, 47 bits on x86-64. A
//! compartment's own addresses are fewer: a processor may give them no more than 39 bits. So
//! the process's addresses are taken in regions of 1 GiB, and a region gets a place in the
//! compartment when the process first has memory there. Inside a region everything is where it
//! was, so attaching a page costs no more than it would without regions, and the only thing
//! written to a page table is one entry for each region.
//!
//! The kernel and the code never learn of places. What the hypervisor says of one is turned
//! back here before anyone else hears it.

use crate::compartment::Pages;
use crate::x86_64::{self, PAGE, REGION};
use std::collections::btree_map::{BTreeMap, Entry};
use std::sync::atomic::{AtomicU64, Ordering};

/// The regions of a process that have a place, and the tables that lead to them.
pub struct Regions {
    /// The place of each region, by where the region begins.
    places: BTreeMap<u64, u64>,
    /// The places that regions gave up.
    free: Vec<u64>,
    /// The lowest place that no region had yet.
    next: u64,
    /// The end of the last place.
    end: u64,
    /// The user tables, each made when its part of the addresses first gets a region.
    tables: BTreeMap<u64, Pages>,
}

/// Which region is in each place, for the threads that leave the compartment. It is apart from
/// [`Regions`] so that they need no lock.
pub struct Owners(Box<[AtomicU64]>);

/// What has to be done before a region's new place can be used.
pub struct Table {
    /// Where the new user table goes in the compartment, and where it is in the host.
    pub at: u64,
    pub memory: *mut u8,
    /// The entry of the top level that leads to it.
    pub entry: (u64, u64),
}

impl Regions {
    /// No regions yet, and room for `places` of them.
    pub fn new(places: usize) -> (Self, Owners) {
        let regions = Regions {
            places: BTreeMap::new(),
            free: Vec::new(),
            // The first place holds the fixed pages and the user tables.
            next: REGION,
            end: (places as u64 + 1) * REGION,
            tables: BTreeMap::new(),
        };
        let owners = (0..=places).map(|_| AtomicU64::new(0)).collect();
        (regions, Owners(owners))
    }

    /// Where `address` is in the compartment, if its region has a place.
    pub fn find(&self, address: u64) -> Option<u64> {
        let place = self.places.get(&(address - address % REGION))?;
        Some(place + address % REGION)
    }

    /// Gives the region of `address` a place, which no other has. `None` when there is none
    /// left. `attach` puts a new user table where it goes before anything leads there.
    pub fn place<E>(
        &mut self,
        owners: &Owners,
        address: u64,
        attach: impl FnOnce(Table) -> Result<(), E>,
    ) -> Result<Option<u64>, E> {
        if let Some(at) = self.find(address) {
            return Ok(Some(at));
        }
        if self.free.is_empty() && self.next == self.end {
            return Ok(None);
        }
        let table_at = x86_64::user_table_at(address);
        if let Entry::Vacant(missing) = self.tables.entry(table_at) {
            let mut table = Pages::new(PAGE as usize);
            attach(Table {
                at: table_at,
                memory: table.bytes_mut().as_mut_ptr(),
                entry: x86_64::top_entry(address),
            })?;
            missing.insert(table);
        }
        let place = self.free.pop().unwrap_or_else(|| {
            let place = self.next;
            self.next += REGION;
            place
        });
        let region = address - address % REGION;
        self.places.insert(region, place);
        owners.0[(place / REGION) as usize].store(region, Ordering::SeqCst);
        let (at, entry) = x86_64::region_entry(address, place);
        self.write(table_at, at, entry);
        Ok(Some(place + address % REGION))
    }

    /// Takes the places of `regions` away. They are nobody's until [`Regions::release`]: a
    /// processor may still remember the way to them.
    pub fn close(&mut self, regions: &[u64]) -> Vec<u64> {
        let mut closed = Vec::with_capacity(regions.len());
        for &region in regions {
            if let Some(place) = self.places.remove(&region) {
                let (at, _) = x86_64::region_entry(region, 0);
                self.write(x86_64::user_table_at(region), at, 0);
                closed.push(place);
            }
        }
        closed
    }

    /// Gives places that no processor remembers any more to whoever asks next.
    pub fn release(&mut self, places: Vec<u64>) {
        self.free.extend(places);
    }

    /// Writes one entry of a user table, which processors read at any time.
    fn write(&self, table_at: u64, at: usize, entry: u64) {
        let table = self.tables[&table_at].bytes();
        // SAFETY: the entry is inside the table's page, which has no Rust reader or writer but
        // this, and an atomic store is what a processor that walks the table expects.
        let place = unsafe { AtomicU64::from_ptr(table[at..at + 8].as_ptr() as *mut u64) };
        place.store(entry, Ordering::SeqCst);
    }
}

impl Owners {
    /// The process's address that is at `at` in the compartment.
    pub fn address(&self, at: u64) -> u64 {
        match self.0.get((at / REGION) as usize) {
            Some(region) => region.load(Ordering::SeqCst) + at % REGION,
            None => at,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn place(
        regions: &mut Regions,
        owners: &Owners,
        address: u64,
        tables: &mut u32,
    ) -> Option<u64> {
        regions
            .place(owners, address, |_| {
                *tables += 1;
                Ok::<(), ()>(())
            })
            .unwrap()
    }

    #[test]
    fn fr54_addresses_all_over_the_range_share_the_few_a_compartment_has() {
        let (mut regions, owners) = Regions::new(3);
        let mut tables = 0;
        let low = x86_64::USER_START;
        let high = x86_64::USER_END - PAGE;
        let a = place(&mut regions, &owners, low, &mut tables).unwrap();
        let b = place(&mut regions, &owners, high, &mut tables).unwrap();
        assert_eq!((a % REGION, b % REGION), (low % REGION, high % REGION));
        assert_ne!(a / REGION, b / REGION);
        assert!(a >= REGION, "the first place is the fixed pages'");
        assert_eq!((owners.address(a), owners.address(b)), (low, high));
        // Another page of a region costs no table and no place.
        assert_eq!(
            place(&mut regions, &owners, low + PAGE, &mut tables),
            Some(a + PAGE)
        );
        assert_eq!(tables, 2);
    }

    #[test]
    fn fr54_a_place_is_given_again_only_once_it_is_released() {
        let (mut regions, owners) = Regions::new(1);
        let mut tables = 0;
        let first = place(&mut regions, &owners, REGION, &mut tables).unwrap();
        assert_eq!(place(&mut regions, &owners, 2 * REGION, &mut tables), None);
        let closed = regions.close(&[REGION]);
        assert_eq!(closed, [first]);
        assert_eq!(place(&mut regions, &owners, 2 * REGION, &mut tables), None);
        regions.release(closed);
        assert_eq!(
            place(&mut regions, &owners, 2 * REGION, &mut tables),
            Some(first)
        );
        assert_eq!(owners.address(first), 2 * REGION);
        assert_eq!(regions.find(REGION), None);
    }
}
