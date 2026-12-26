//! A process that a signal ended has 128 and the signal's number as its code, as a shell gives it.

/// The codes of a process that a signal ended: Linux's signals go to 64, and macOS's to 31.
const SIGNALS: std::ops::RangeInclusive<u32> = 129..=192;

pub(super) fn end(code: u32) -> ! {
    // What the host gives whoever waits for the process.
    std::process::exit((code & 0xff) as i32)
}

pub(super) fn now(code: i32) -> ! {
    std::process::exit(code)
}

pub(super) fn by_the_host(code: u32) -> Option<String> {
    if !SIGNALS.contains(&code) {
        return None;
    }
    let signal = code - 128;
    // SAFETY: the C library gives a text that lives until the next question of this thread or
    // longer, and it is copied at once.
    let name = unsafe {
        let name = libc::strsignal(signal as libc::c_int);
        (!name.is_null()).then(|| {
            std::ffi::CStr::from_ptr(name)
                .to_string_lossy()
                .into_owned()
        })
    };
    let name = name.unwrap_or_default();
    // Nobody inside the process says anything of this one: it cannot be caught.
    let killed = if signal == libc::SIGKILL as u32 {
        "; Linux ends a program this way when the computer's memory runs out"
    } else {
        ""
    };
    Some(format!("signal {signal} ({name}){killed}"))
}

#[cfg(test)]
mod tests {
    use super::super::by_the_host;
    use std::os::unix::process::ExitStatusExt;
    use std::process::Command;

    #[test]
    fn nfr5_a_process_that_a_signal_ended_is_told_from_one_that_ended_itself() {
        let killed = Command::new("sh")
            .args(["-c", "kill -9 $$"])
            .status()
            .unwrap();
        let said = by_the_host(128 + killed.signal().unwrap() as u32).unwrap();
        assert!(said.starts_with("signal 9 ("), "{said}");
        assert!(said.contains("memory"), "{said}");
        let faulted = by_the_host(128 + libc::SIGSEGV as u32).unwrap();
        assert!(faulted.starts_with("signal 11 ("), "{faulted}");
        // What the kernel's process ends with itself, a panic of it included.
        for code in [0, 1, 2, 3, 101, 125, 128] {
            assert_eq!(by_the_host(code), None, "code {code}");
        }
    }
}
