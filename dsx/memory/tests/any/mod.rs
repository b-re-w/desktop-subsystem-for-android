//! Inputs that nobody thought of, for tests that hold for every one: numbers of a kind that breaks things,
//! and time to go through many.
//!
//! A test runs for [`SECONDS`], or as long as `DSX_ANY_SECONDS` says. When one fails it says the number of the
//! round, and `DSX_ANY_ROUND` runs that one again, alone.

use std::time::{Duration, Instant};

/// Short enough that every run of the tests has it.
const SECONDS: u64 = 2;

/// Where one round's numbers come from.
pub struct Any(u64);

impl Any {
    fn of_round(round: u64) -> Self {
        // Any number but 0, and far from the one of the next round.
        Self((round + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
    }

    /// Any number.
    pub fn number(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    /// A number below `end`.
    pub fn below(&mut self, end: u64) -> u64 {
        self.number() % end
    }

    /// Once in `times`.
    pub fn once_in(&mut self, times: u64) -> bool {
        self.below(times) == 0
    }

    pub fn one_of<T: Copy>(&mut self, all: &[T]) -> T {
        all[self.below(all.len() as u64) as usize]
    }

    /// `number` with something done to it that a wrong number has.
    #[allow(dead_code)]
    pub fn broken(&mut self, number: u64) -> u64 {
        const EDGES: [u64; 12] = [
            0,
            1,
            0xFFF,
            0x1000,
            0x1_0000,
            1 << 32,
            0x7FFF_FFFF_F000,
            1 << 48,
            1 << 52,
            1 << 63,
            !0xFFF,
            u64::MAX,
        ];
        match self.below(6) {
            0 => self.one_of(&EDGES),
            1 => number.wrapping_add(self.one_of(&EDGES)),
            2 => number.wrapping_sub(self.one_of(&EDGES)),
            3 => number ^ 1 << self.below(64),
            4 => number << self.below(20),
            _ => self.number(),
        }
    }
}

/// Runs `round` again and again, each time with other numbers.
pub fn rounds(mut round: impl FnMut(&mut Any)) {
    /// Says which round failed.
    struct Round(u64);
    impl Drop for Round {
        fn drop(&mut self) {
            if std::thread::panicking() {
                eprintln!("DSX_ANY_ROUND={} runs this one again", self.0);
            }
        }
    }
    let asked = |name| std::env::var(name).ok()?.parse::<u64>().ok();
    if let Some(number) = asked("DSX_ANY_ROUND") {
        return round(&mut Any::of_round(number));
    }
    let long = Duration::from_secs(asked("DSX_ANY_SECONDS").unwrap_or(SECONDS));
    let began = Instant::now();
    let mut said = Round(0);
    // Each run begins with the same ones, and a long one goes further.
    while said.0 < 50 || began.elapsed() < long {
        round(&mut Any::of_round(said.0));
        said.0 += 1;
    }
    println!("{} rounds in {:?}", said.0, began.elapsed());
}
