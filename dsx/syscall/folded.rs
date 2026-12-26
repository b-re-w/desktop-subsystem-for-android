//! The entries of page tables that nobody reads for now, in as few bytes as they can be told.
//!
//! A process that rests keeps no page tables, only what was in them: tens of thousands of entries
//! in a large one. Many of them go on from the one before, an entry further in the table and a page
//! further in memory, and the others mostly differ from it in a few bits. So what is kept is a list
//! of steps: how many entries are passed over, how many follow that go on from each other, and how
//! far the first of them is from where the last ones ended. Each number takes a byte for every seven
//! bits it has.

/// The size of a page: how much further each entry leads than the one before when they go on.
const PAGE: u64 = 0x1000;

pub(crate) struct Folded(Vec<u8>);

/// Entries that go on from each other: where the first is, what it is, and how many.
struct Step {
    place: u32,
    entry: u64,
    count: u32,
}

impl Step {
    /// Where the next step begins if it goes on from this one.
    fn end(&self) -> (u32, u64) {
        let on = u64::from(self.count).wrapping_mul(PAGE);
        (self.place + self.count, self.entry.wrapping_add(on))
    }
}

impl Folded {
    /// Keeps `entries`, each with its place, in the order of their places.
    pub fn of(entries: impl Iterator<Item = (u32, u64)>) -> Self {
        let mut bytes = Vec::new();
        let (mut from, mut step) = ((0, 0), None::<Step>);
        let mut tell = |step: &Step| {
            let (place, entry) = from;
            number(&mut bytes, (step.place - place).into());
            number(&mut bytes, step.count.into());
            // The highest bit of an entry says something of the page on some processors, so it
            // goes to the lowest place, and a step back is as short as one on.
            let far = (turned(step.entry).wrapping_sub(turned(entry))) as i64;
            number(&mut bytes, (far << 1 ^ far >> 63) as u64);
            from = step.end();
        };
        for (place, entry) in entries {
            match &mut step {
                Some(step) if step.end() == (place, entry) => step.count += 1,
                other => {
                    let count = 1;
                    let next = Step {
                        place,
                        entry,
                        count,
                    };
                    if let Some(done) = other.replace(next) {
                        tell(&done);
                    }
                }
            }
        }
        if let Some(last) = step {
            tell(&last);
        }
        bytes.shrink_to_fit();
        Folded(bytes)
    }

    /// The entries, each with its place, as they were given.
    pub fn entries(&self) -> impl Iterator<Item = (u32, u64)> + '_ {
        let (mut bytes, mut from) = (self.0.iter().copied(), (0, 0));
        let steps = std::iter::from_fn(move || {
            let (place, entry) = from;
            let place = place + read(&mut bytes)? as u32;
            let count = read(&mut bytes)? as u32;
            let far = read(&mut bytes)?;
            let far = far >> 1 ^ (far & 1).wrapping_neg();
            let entry = turned(entry).wrapping_add(far).rotate_right(1);
            let step = Step {
                place,
                entry,
                count,
            };
            from = step.end();
            Some(step)
        });
        steps.flat_map(|step| {
            let on = move |index| step.entry.wrapping_add(u64::from(index) * PAGE);
            (0..step.count).map(move |index| (step.place + index, on(index)))
        })
    }

    /// How many bytes of memory they take.
    pub fn bytes(&self) -> usize {
        self.0.capacity()
    }
}

/// `entry` with its highest bit in the lowest place.
fn turned(entry: u64) -> u64 {
    entry.rotate_left(1)
}

/// Writes `value` to `bytes`, seven bits in each, with the eighth set in all but the last.
fn number(bytes: &mut Vec<u8>, mut value: u64) {
    while value > 0x7F {
        bytes.push(value as u8 | 0x80);
        value >>= 7;
    }
    bytes.push(value as u8);
}

/// Reads what [`number`] wrote. `None` at the end.
fn read(bytes: &mut impl Iterator<Item = u8>) -> Option<u64> {
    let mut value = 0;
    for shift in (0..64).step_by(7) {
        let byte = bytes.next()?;
        value |= u64::from(byte & 0x7F) << shift;
        if byte < 0x80 {
            break;
        }
    }
    Some(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn there_and_back(entries: &[(u32, u64)]) -> usize {
        let folded = Folded::of(entries.iter().copied());
        assert!(folded.entries().eq(entries.iter().copied()));
        folded.bytes()
    }

    #[test]
    fn nfr1_folded_entries_come_back_as_they_were_whatever_is_in_them() {
        assert_eq!(there_and_back(&[]), 0);
        there_and_back(&[
            (0, 1),
            (1, 1),
            (2, 0x1001),
            (u32::MAX / 2, u64::MAX),
            (u32::MAX - 1, 1),
        ]);
        // Over the end of what 64 bits hold.
        there_and_back(&[(7, u64::MAX - 5), (8, PAGE - 6), (9, 2 * PAGE - 6)]);
        let mut seed = 12345u64;
        let any: Vec<(u32, u64)> = (0..5000)
            .map(|index| {
                seed = (seed.wrapping_mul(6364136223846793005)).wrapping_add(1442695040888963407);
                (
                    index * 3 + (seed >> 40) as u32 % 3,
                    seed.rotate_left(23) | 1,
                )
            })
            .collect();
        there_and_back(&any);
    }

    #[test]
    fn nfr1_folded_entries_take_half_of_what_they_say_or_far_less() {
        const NO_CODE: u64 = 1 << 63;
        // 50,000 pages that lie together, of which every other table may be run.
        let together: Vec<(u32, u64)> = (0..50_000)
            .map(|index| {
                let code = if index / 512 % 2 == 0 { NO_CODE } else { 0 };
                (index, (0x10_0000_0007 + u64::from(index) * PAGE) | code)
            })
            .collect();
        assert!(there_and_back(&together) < 1000);
        // As many that lie anywhere in 4 GiB, each alone: 12 bytes say the place and the entry.
        let mut seed = 1u64;
        let apart: Vec<(u32, u64)> = (0..50_000)
            .map(|index| {
                seed = (seed.wrapping_mul(6364136223846793005)).wrapping_add(1442695040888963407);
                (index, (0x10_0000_0007 + (seed >> 44) * PAGE) | NO_CODE)
            })
            .collect();
        assert!(there_and_back(&apart) <= 50_000 * 8);
    }
}
