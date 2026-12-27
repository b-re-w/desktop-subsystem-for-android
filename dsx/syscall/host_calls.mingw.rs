//! What each kind of call of the platform's costs a thread, in a build that counts: how often it was made, and
//! the cycles the thread was on a processor for in it. A run's are the code's own too.

/// The kinds of calls, in the order that [`taken`] has them.
#[derive(Clone, Copy)]
#[cfg_attr(not(feature = "counts"), allow(dead_code))]
pub(crate) enum Kind {
    /// The thread's code runs until it leaves.
    Run,
    /// Registers read, and written.
    Read,
    Write,
    /// The extended state read or written, as a thread changes its processor.
    State,
    /// A processor made.
    Make,
    /// Memory attached or detached, and taken up ahead of its touch.
    Map,
    TakeUp,
    /// What only a build that counts asks.
    Look,
}

/// How many kinds there are.
#[cfg(feature = "counts")]
pub const KINDS: usize = 8;

#[cfg(feature = "counts")]
thread_local! {
    static COST: [std::cell::Cell<[u64; 2]>; KINDS] =
        const { [const { std::cell::Cell::new([0; 2]) }; KINDS] };
}

#[cfg(feature = "counts")]
fn cycles() -> u64 {
    use windows_sys::Win32::System::Threading::GetCurrentThread;
    use windows_sys::Win32::System::WindowsProgramming::QueryThreadCycleTime;
    let mut cycles = 0;
    // SAFETY: the call writes one word for the calling thread.
    unsafe { QueryThreadCycleTime(GetCurrentThread(), &mut cycles) };
    cycles
}

/// Does `work`, which is one call of `_kind`.
#[inline]
pub(crate) fn of<T>(_kind: Kind, work: impl FnOnce() -> T) -> T {
    #[cfg(feature = "counts")]
    {
        let began = cycles();
        let done = work();
        let took = cycles().saturating_sub(began);
        COST.with(|cost| {
            let one = &cost[_kind as usize];
            let [times, all] = one.get();
            one.set([times + 1, all + took]);
        });
        done
    }
    #[cfg(not(feature = "counts"))]
    work()
}

/// How often the calling thread made a call of each kind since it asked this before, and the cycles in them.
#[cfg(feature = "counts")]
pub fn taken() -> [[u64; 2]; KINDS] {
    COST.with(|cost| std::array::from_fn(|kind| cost[kind].take()))
}

#[cfg(all(test, feature = "counts"))]
mod tests {
    use super::*;

    #[test]
    fn nfr4_a_threads_calls_are_counted_by_kind_until_it_asks() {
        taken();
        assert_eq!(of(Kind::Read, || 5), 5);
        of(Kind::Read, || ());
        of(Kind::Look, || ());
        assert_eq!(taken().map(|[times, _]| times), [0, 2, 0, 0, 0, 0, 0, 1]);
        assert_eq!(taken(), [[0; 2]; KINDS]);
    }
}
