//! Whether the host's time format shows a 24-hour clock, from its pattern.

/// Whether a time format pattern (an `NSDateFormatter` hour format, or Windows'
/// `LOCALE_SSHORTTIME` such as "HH:mm" or "h:mm tt") shows a 24-hour clock. The letters outside
/// quotes decide, the first hour letter first: `H` and `k` are a 24-hour clock, `h` and `K` a
/// 12-hour one. Quoted text is literal, not a pattern.
pub fn is_24_hour_pattern(pattern: &str) -> bool {
    let mut quoted = false;
    for c in pattern.chars() {
        match c {
            '\'' => quoted = !quoted,
            'H' | 'k' if !quoted => return true,
            'h' | 'K' if !quoted => return false,
            _ => {}
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fr30_the_clock_follows_the_hour_letter_of_the_time_pattern() {
        assert!(is_24_hour_pattern("HH"));
        assert!(is_24_hour_pattern("HH:mm"));
        assert!(!is_24_hour_pattern("h a"));
        assert!(!is_24_hour_pattern("h:mm tt"));
        assert!(!is_24_hour_pattern("'H' h a"));
        assert!(!is_24_hour_pattern("h 'H' mm"));
        assert!(is_24_hour_pattern("k"));
        assert!(!is_24_hour_pattern("K"));
        assert!(!is_24_hour_pattern(""));
    }
}
