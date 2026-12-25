//! What a host thread's stack keeps of the computer's memory, which a thread that waits for long
//! gives back.
//!
//! On Linux a guest thread's host thread has its stack in the guest's own layout, and no wait of
//! it ends for this.

#[cfg_attr(windows, path = "stack.mingw.rs")]
#[cfg_attr(target_os = "macos", path = "stack.macos.rs")]
mod host;

pub use host::give_back;

#[cfg(test)]
mod tests {
    use super::*;

    /// Uses `deep` KiB of the stack or a little more, and says a number that only comes of all
    /// of them.
    #[inline(never)]
    fn used(deep: u32) -> u64 {
        let mut here = [0u8; 1 << 10];
        std::hint::black_box(&mut here).fill(deep as u8);
        let below = if deep > 1 { used(deep - 1) } else { 0 };
        below
            + std::hint::black_box(&here)
                .iter()
                .map(|&byte| u64::from(byte))
                .sum::<u64>()
    }

    #[test]
    fn nfr1_a_thread_that_waits_gives_back_the_stack_it_does_not_use() {
        let thread = std::thread::Builder::new().stack_size(1 << 20);
        let waited = thread.spawn(|| {
            let mine = std::hint::black_box([7u8; 9 << 10]);
            let first = used(100);
            #[cfg(windows)]
            assert!(host::held() > 100 << 10);
            give_back();
            #[cfg(windows)]
            {
                let held = host::held();
                assert!(held <= 64 << 10, "{held} bytes");
            }
            // What functions have now is as it was, and the rest is there to be used again.
            assert!(std::hint::black_box(&mine).iter().all(|&byte| byte == 7));
            assert_eq!(used(100), first);
            give_back();
            assert_eq!(used(200), used(200));
        });
        waited.unwrap().join().unwrap();
    }
}
