//! A number for what has to keep one name from one run, and from one build, to the next.

/// A number for `text` that is the same on every host and in every build (FNV-1a). It tells names
/// apart and keeps nobody out: whoever wants two texts of one number can find them.
pub fn number(text: &[u8]) -> u64 {
    text.iter().fold(0xcbf2_9ce4_8422_2325, |number, byte| {
        (number ^ u64::from(*byte)).wrapping_mul(0x0100_0000_01b3)
    })
}

#[cfg(test)]
mod tests {
    use super::number;

    #[test]
    fn d9_a_number_is_the_same_in_every_build() {
        assert_eq!(number(b""), 0xcbf2_9ce4_8422_2325);
        assert_eq!(number(b"a"), 0xaf63_dc4c_8601_ec8c);
        assert_eq!(number(b"foobar"), 0x8594_4171_f739_67e8);
    }
}
