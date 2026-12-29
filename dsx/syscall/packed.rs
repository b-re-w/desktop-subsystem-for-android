//! Values that are mostly zeros, without the zeros.
//!
//! A thread that has no processor keeps its registers, and most threads of a process wait. All of
//! them together are 2.5 to 3.5 KiB on each kind of processor, of which most is room for vector
//! registers that the thread never used, or used the low half of. So of each eight bytes that are
//! not zeros the bytes are kept, and of the others one bit.

/// How many bytes one bit stands for.
const WORD: usize = 8;

/// The parts of a thread's registers, one after the other.
pub(crate) struct Packed {
    /// A bit for each word, lowest first, and then the words that are not zeros.
    bytes: Box<[u8]>,
    /// How many bytes the parts have.
    len: usize,
}

impl Packed {
    /// Keeps what is in `parts`.
    pub fn of(parts: &[&[u8]]) -> Self {
        let len = parts.iter().map(|part| part.len()).sum();
        let words = || parts.iter().flat_map(|part| part.chunks(WORD));
        let kept = words().filter(|word| used(word));
        let marks = words().count().div_ceil(8);
        // Counted first, so that nothing is given back or moved.
        let mut bytes = Vec::with_capacity(marks + kept.map(<[u8]>::len).sum::<usize>());
        bytes.resize(marks, 0);
        for (index, word) in words().enumerate().filter(|(_, word)| used(word)) {
            bytes[index / 8] |= 1 << (index % 8);
            bytes.extend_from_slice(word);
        }
        Packed {
            bytes: bytes.into_boxed_slice(),
            len,
        }
    }

    /// Writes what was kept to `parts`, which are as long as those it came from.
    pub fn put_into(&self, parts: &mut [&mut [u8]]) {
        assert_eq!(parts.iter().map(|part| part.len()).sum::<usize>(), self.len);
        let count: usize = parts.iter().map(|part| part.len().div_ceil(WORD)).sum();
        let (marks, mut kept) = self.bytes.split_at(count.div_ceil(8));
        let words = parts.iter_mut().flat_map(|part| part.chunks_mut(WORD));
        for (index, word) in words.enumerate() {
            if marks[index / 8] >> (index % 8) & 1 == 0 {
                word.fill(0);
                continue;
            }
            let (this, more) = kept.split_at(word.len());
            word.copy_from_slice(this);
            kept = more;
        }
    }

    /// How many bytes the parts have.
    pub fn len(&self) -> usize {
        self.len
    }

    /// How many bytes of memory they take.
    pub fn bytes(&self) -> usize {
        self.bytes.len()
    }
}

fn used(word: &[u8]) -> bool {
    word.iter().any(|&byte| byte != 0)
}

/// The bytes of `values`.
///
/// # Safety
///
/// `T` is plain data with no byte that is not written.
pub(crate) unsafe fn bytes_of<T>(values: &[T]) -> &[u8] {
    // SAFETY: the caller's contract, and the memory is that of the values.
    unsafe { std::slice::from_raw_parts(values.as_ptr().cast(), size_of_val(values)) }
}

/// The bytes of `values`, to write.
///
/// # Safety
///
/// As [`bytes_of`], and any bytes are a value of `T`.
pub(crate) unsafe fn bytes_of_mut<T>(values: &mut [T]) -> &mut [u8] {
    // SAFETY: as above.
    unsafe { std::slice::from_raw_parts_mut(values.as_mut_ptr().cast(), size_of_val(values)) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::any::rounds;

    #[test]
    fn x_fr2_whatever_a_program_has_in_its_registers_comes_back_and_reaches_nothing_beside() {
        rounds(|any| {
            let parts: Vec<Vec<u8>> = (0..1 + any.below(3))
                .map(|_| {
                    let len = any.below(3000);
                    // Mostly zeros, all of them or none.
                    let zeros = any.one_of(&[1, 2, 40, u64::MAX]);
                    (0..len)
                        .map(|_| {
                            if any.once_in(zeros) {
                                any.number() as u8
                            } else {
                                0
                            }
                        })
                        .collect()
                })
                .collect();
            let given: Vec<&[u8]> = parts.iter().map(Vec::as_slice).collect();
            let packed = Packed::of(&given);
            let words: usize = parts.iter().map(|part| part.len().div_ceil(WORD)).sum();
            assert!(packed.bytes() <= packed.len() + words.div_ceil(8));
            // Beside each part is something that is not its.
            let mut there: Vec<Vec<u8>> = (parts.iter())
                .map(|part| vec![0xA5; part.len() + 16])
                .collect();
            let mut into: Vec<&mut [u8]> = (there.iter_mut())
                .map(|it| {
                    let end = it.len() - 8;
                    &mut it[8..end]
                })
                .collect();
            packed.put_into(&mut into);
            for (there, part) in there.iter().zip(&parts) {
                let (before, rest) = there.split_at(8);
                let (its, behind) = rest.split_at(part.len());
                assert!(its == part && before == [0xA5; 8] && behind == [0xA5; 8]);
            }
        });
    }

    #[test]
    fn nfr1_registers_come_back_as_they_were_and_their_zeros_take_no_memory() {
        // As many as a thread has on an x86-64 processor, with a few in use.
        let mut values = [0u64; 70];
        for (index, value) in values.iter_mut().enumerate().filter(|(at, _)| at % 3 == 0) {
            *value = u64::MAX - index as u64;
        }
        let mut area = vec![0u8; 2696];
        area[..32].fill(0x7F);
        area[2695] = 1;
        // SAFETY (both): words are plain data, and any bytes are one.
        let packed = Packed::of(&[unsafe { bytes_of(&values) }, &area]);
        assert_eq!(packed.len(), 560 + 2696);
        assert!(packed.bytes() < 400, "{} bytes", packed.bytes());
        let (mut again, mut there) = ([1u64; 70], vec![2u8; area.len()]);
        packed.put_into(&mut [unsafe { bytes_of_mut(&mut again) }, &mut there]);
        assert!(again == values && there == area);
    }

    #[test]
    fn nfr1_parts_of_any_length_and_with_no_zeros_come_back_too() {
        for lens in [[0, 0], [1, 9], [8, 64], [513, 7]] {
            let parts = lens.map(|len| (0..len).map(|at| at as u8 | 1).collect::<Vec<u8>>());
            let packed = Packed::of(&[&parts[0], &parts[1]]);
            let mut there = lens.map(|len| vec![0; len]);
            let [one, other] = &mut there;
            packed.put_into(&mut [one, other]);
            assert_eq!(there, parts);
        }
    }
}
