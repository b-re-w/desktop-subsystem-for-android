//! What the start of a partition on Windows is made of: each of the platform's calls, from the
//! first to the end of the first run of the guest's code. Only a build that says where the time
//! goes (`counts`) has any of it; in every other one a step is the call it is.

#[cfg(feature = "counts")]
pub use counted::Steps;

#[cfg(not(feature = "counts"))]
#[derive(Default)]
pub struct Steps {}

#[cfg(not(feature = "counts"))]
impl Steps {
    #[inline(always)]
    pub fn time<T>(&self, _name: &'static str, step: impl FnOnce() -> T) -> T {
        step()
    }

    #[cfg(target_arch = "aarch64")]
    #[inline(always)]
    pub fn after(&mut self, _before: Self) {}

    #[inline(always)]
    pub fn say(&self) {}
}

#[cfg(feature = "counts")]
mod counted {
    use std::cell::Cell;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Mutex, MutexGuard};
    use std::time::{Duration, Instant};

    thread_local! {
        /// The calling thread is in a step: the calls that one is made of are part of it.
        static INSIDE: Cell<bool> = const { Cell::new(false) };
    }

    /// A step's name, how often it was done and what it took in all.
    type Step = (&'static str, u32, Duration);

    #[derive(Default)]
    pub struct Steps {
        said: AtomicBool,
        took: Mutex<Vec<Step>>,
    }

    impl Steps {
        pub fn time<T>(&self, name: &'static str, step: impl FnOnce() -> T) -> T {
            if self.said.load(Ordering::Relaxed) || INSIDE.get() {
                return step();
            }
            INSIDE.set(true);
            let began = Instant::now();
            let done = step();
            let spent = began.elapsed();
            INSIDE.set(false);
            let mut took = self.took();
            match took.iter_mut().find(|(known, ..)| *known == name) {
                Some((_, count, all)) => {
                    *count += 1;
                    *all += spent;
                }
                None => took.push((name, 1, spent)),
            }
            done
        }

        /// Puts what came `before` this was there in front.
        #[cfg(target_arch = "aarch64")]
        pub fn after(&mut self, before: Self) {
            self.took().splice(..0, std::mem::take(&mut *before.took()));
        }

        /// Says it, once, as the guest's code has run for the first time.
        pub fn say(&self) {
            if self.said.load(Ordering::Relaxed)
                || INSIDE.get()
                || self.said.swap(true, Ordering::Relaxed)
            {
                return;
            }
            let steps: Vec<_> = (std::mem::take(&mut *self.took()).iter())
                .map(|(name, count, all)| format!("{name} {count}x {} us", all.as_micros()))
                .collect();
            eprintln!(
                "guest process {}: a partition made of: {}",
                std::process::id(),
                steps.join(", ")
            );
        }

        fn took(&self) -> MutexGuard<'_, Vec<Step>> {
            self.took.lock().unwrap_or_else(|held| held.into_inner())
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn nfr4_a_step_is_counted_with_all_that_it_is_made_of() {
            let steps = Steps::default();
            for _ in 0..2 {
                steps.time("outer", || steps.time("inner", || ()));
            }
            steps.time("other", || ());
            let took: Vec<_> = (steps.took().iter())
                .map(|&(name, count, _)| (name, count))
                .collect();
            assert_eq!(took, [("outer", 2), ("other", 1)]);
            steps.say();
            steps.time("late", || ());
            assert!(steps.took().is_empty());
        }
    }
}
