//! A process that an exception ended has the exception as its code, whose two highest bits say it
//! is an error of the system's.

pub(super) fn end(code: u32) -> ! {
    // The same 32 bits: Windows keeps them all.
    std::process::exit(code as i32)
}

pub(super) fn by_the_host(code: u32) -> Option<String> {
    (code >> 30 == 3).then(|| format!("exception {code:#x}"))
}

#[cfg(test)]
mod tests {
    use super::super::by_the_host;

    #[test]
    fn nfr5_a_process_that_an_exception_ended_is_told_from_one_that_ended_itself() {
        let faulted = by_the_host(0xC000_0005);
        assert_eq!(faulted.as_deref(), Some("exception 0xc0000005"));
        for code in [0, 1, 2, 3, 101, 125] {
            assert_eq!(by_the_host(code), None, "code {code}");
        }
    }
}
