//! Where the time of the guest's threads went between two questions, for a kernel made to be
//! tested (the feature `settle-dump`).
//!
//! Every thread counts in its channel ([`dsx_syscall::channel::counts`]), and here is what each
//! had counted when it was asked before. So whoever wants to know what one tap costs asks once,
//! taps, and asks again: what is said then is the tap's, and what ran beside it.

use dsx_syscall::channel::counts::{Counts, Sum, Work, KINDS, LENGTHS};
use std::collections::BTreeMap;
use std::fmt::Write;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

/// A thread of which less is to be said than this is only counted.
const LITTLE: u64 = 1_000_000;

/// The pages of the kernel's memory that the host was given back since this was last said, as their
/// bytes are in a process's from then on, and how many of them the host held memory for.
static EMPTIED: AtomicU64 = AtomicU64::new(0);
static THERE: AtomicU64 = AtomicU64::new(0);

/// Counts the pages that are about to be let go of: a page in `held` that is not 0 is there.
pub fn emptied(held: &[u8]) {
    let there = held.iter().filter(|&&held| held != 0).count();
    EMPTIED.fetch_add(held.len() as u64, Ordering::Relaxed);
    THERE.fetch_add(there as u64, Ordering::Relaxed);
}

/// A thread: its process and itself as the host numbers them, and when it began, since the host
/// gives a number again.
type Key = (u32, u64, u64);

fn key(host: u32, counts: &Counts) -> Key {
    (host, counts.host_thread, counts.began)
}

/// One process of the host's, since it was asked before.
#[derive(Default)]
struct Process {
    space: Option<u64>,
    threads: Vec<Counts>,
    /// The threads that ended meanwhile, and what they spent.
    ended: (u64, Counts),
}

#[derive(Default)]
pub struct SpentSince {
    asked: Option<Instant>,
    before: BTreeMap<Key, Counts>,
    ended: BTreeMap<u32, (u64, Counts)>,
}

impl SpentSince {
    /// A thread of the host's process `host` ends, which had counted `counts` in all.
    pub fn ended(&mut self, host: u32, counts: &Counts) {
        let since = match self.before.remove(&key(host, counts)) {
            Some(before) => counts.since(&before),
            None => counts.clone(),
        };
        let (threads, all) = self.ended.entry(host).or_default();
        *threads += 1;
        *all = all.and(&since);
    }

    /// What was spent since this was asked before, or since each thread began. `threads` are the
    /// ones that are there, each with its space and its process; `names` is asked after them for
    /// the guest's number and the name of the process of each space.
    pub fn say(
        &mut self,
        threads: Vec<(u64, u32, Counts)>,
        names: impl FnOnce() -> BTreeMap<u64, (u32, String)>,
    ) -> String {
        let now = Instant::now();
        let asked = self.asked.replace(now);
        let before = std::mem::take(&mut self.before);
        let mut processes: BTreeMap<u32, Process> = BTreeMap::new();
        for (space, host, counts) in threads {
            let process = processes.entry(host).or_default();
            process.space = Some(space);
            let key = key(host, &counts);
            process.threads.push(match before.get(&key) {
                Some(before) => counts.since(before),
                None => counts.clone(),
            });
            self.before.insert(key, counts);
        }
        for (host, ended) in std::mem::take(&mut self.ended) {
            processes.entry(host).or_default().ended = ended;
        }
        let names = names();

        let mut processes: Vec<_> = (processes.into_iter())
            .map(|(host, process)| {
                let all = (process.threads.iter())
                    .fold(process.ended.1.clone(), |all, thread| all.and(thread));
                (host, process, all)
            })
            .collect();
        processes.sort_by_key(|(.., all)| std::cmp::Reverse(all.busy()));
        let mut said = match asked {
            Some(asked) => format!(
                "spent: {} ms since it was asked before\n",
                (now - asked).as_millis()
            ),
            None => "spent: since each thread began\n".to_string(),
        };
        let whole = (processes.iter()).fold(Counts::default(), |all, one| all.and(&one.2));
        let _ = writeln!(
            said,
            "spent: all of the guest: {}",
            Told(&whole, usize::MAX)
        );
        for (lengths, name) in whole.lengths.iter().zip(["calls", "touches", "other"]) {
            let _ = write!(said, "spent: the kernel worked for {name}");
            for (two, times) in lengths.iter().enumerate().filter(|one| *one.1 != 0) {
                let _ = match two + 1 {
                    LENGTHS => write!(said, " longer x{times}"),
                    _ => write!(said, " <{}us x{times}", 1 << two),
                };
            }
            said.push('\n');
        }
        let [pages, there] = [&EMPTIED, &THERE].map(|sum| sum.swap(0, Ordering::Relaxed));
        let _ = writeln!(
            said,
            "spent: {pages} pages of the kernel's memory let go of as their bytes went to a \
             process, {there} of them there"
        );
        said += &crate::spent_running::said();
        for (host, mut process, all) in processes {
            if all.busy() < LITTLE {
                continue;
            }
            let name = match process.space.and_then(|space| names.get(&space)) {
                Some((pid, name)) => format!("{pid} {name}"),
                None => "that ended".to_string(),
            };
            let _ = writeln!(
                said,
                "spent: process {name} (host {host}), {} threads and {} that ended: {}",
                process.threads.len(),
                process.ended.0,
                Told(&all, FEW)
            );
            process
                .threads
                .sort_by_key(|thread| std::cmp::Reverse(thread.busy()));
            for thread in process
                .threads
                .iter()
                .take_while(|one| one.busy() >= LITTLE)
            {
                let number = match thread.guest_thread {
                    0 => "that never asked its number".to_string(),
                    number => number.to_string(),
                };
                let _ = writeln!(
                    said,
                    "spent:   thread {number} (host {}): {}",
                    thread.host_thread,
                    Told(thread, FEW)
                );
            }
        }
        said
    }
}

/// How many call numbers are said of a process or a thread, those that took longest.
const FEW: usize = 8;

/// Sums as a line of text, with so many of the call numbers. Times are in microseconds.
struct Told<'a>(&'a Counts, usize);

impl std::fmt::Display for Told<'_> {
    fn fmt(&self, to: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let counts = self.0;
        write!(to, "busy {} us;", counts.busy() / 1000)?;
        for (kind, name) in (0..KINDS).zip(["calls", "touches", "other"]) {
            let count = |which| counts.sum(kind, which);
            if count(Sum::Asked) == 0 {
                continue;
            }
            let us = |which| count(which) / 1000;
            write!(
                to,
                " {name} {} (heard {} us, {} heard by a sleeper {} us, {} of them soon, \
                 worked {} us, {} waited {} us, back {} us, {} woken {} us, {} of them soon);",
                count(Sum::Asked),
                us(Sum::Taken),
                count(Sum::TakerWoken),
                us(Sum::TakenWoken),
                count(Sum::TakerSoon),
                us(Sum::Worked),
                count(Sum::Waits),
                us(Sum::Waited),
                us(Sum::Back),
                count(Sum::ThreadWoken),
                us(Sum::BackWoken),
                count(Sum::ThreadSoon),
            )?;
        }
        let count = |which| counts.work(which);
        let us = |which| count(which) / 1000;
        write!(
            to,
            " its code {} runs {} us, {} exits answered here; {} changes in {} passes {} us and \
             {} us for the lock (attached {} in {} us, detached {} in {} us, settled {} in {} \
             us, released {} in {} us; named {} pieces idle and let go of {}; pieces mapped {} in \
             {} us, unmapped {} in {} us, rested {} in {} us, own made {} in {} us, dropped {} in \
             {} us, views made {} in {} us, gone {} in {} us; {} of all these slow, {} us; {} \
             changes said nothing new; pages taken up {} times in {} us, processors told to \
             forget {} times in {} us and {} stopped for it; {} long waits for the lock {} us);",
            count(Work::Runs),
            us(Work::Ran),
            count(Work::LeftForHost),
            count(Work::Changes),
            count(Work::Passes),
            us(Work::Applied),
            us(Work::Locked),
            count(Work::Attached),
            us(Work::Attaching),
            count(Work::Detached),
            us(Work::Detaching),
            count(Work::Settled),
            us(Work::Settling),
            count(Work::Released),
            us(Work::Releasing),
            count(Work::NamedIdle),
            count(Work::LetGo),
            count(Work::Given),
            us(Work::Giving),
            count(Work::Took),
            us(Work::Taking),
            count(Work::Rested),
            us(Work::Resting),
            count(Work::Made),
            us(Work::Making),
            count(Work::Dropped),
            us(Work::Dropping),
            count(Work::Viewed),
            us(Work::Viewing),
            count(Work::Unviewed),
            us(Work::Unviewing),
            count(Work::Slow),
            us(Work::Slowly),
            count(Work::Same),
            count(Work::Filled),
            us(Work::Filling),
            count(Work::Forgot),
            us(Work::Forgetting),
            count(Work::Canceled),
            count(Work::LockWaits),
            us(Work::LockWaited),
        )?;
        let mut numbers: Vec<_> = counts.numbers.iter().filter(|one| one.1 .0 != 0).collect();
        numbers.sort_by_key(|(_, (_, took))| std::cmp::Reverse(*took));
        write!(to, " by number")?;
        for (number, (times, took)) in numbers.iter().take(self.1) {
            write!(to, " {number}x{times}={}us", took / 1000)?;
        }
        for (what, on) in [("asked", &counts.asked_on), ("heard", &counts.taken_on)] {
            write!(to, "; {what} on")?;
            for (processor, times) in on.iter().enumerate().filter(|one| *one.1 != 0) {
                write!(to, " {processor}x{times}")?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dsx_syscall::{Call, Channel, Request};
    use std::sync::Arc;
    use std::time::Duration;

    fn call(number: u64) -> Call {
        Call {
            number,
            arguments: [0; 6],
            next: 0,
        }
    }

    /// A channel whose kernel's side answers each call with 7, and one it is asked for slowly.
    fn channel() -> Arc<Channel> {
        let channel = Arc::new(Channel::create(Channel::SPIN).unwrap());
        let kernel = channel.clone();
        std::thread::spawn(move || {
            while let Some(Request::Syscall(call)) = kernel.next() {
                if call.number == 200 {
                    std::thread::sleep(Duration::from_millis(20));
                }
                kernel.answer(7);
            }
        });
        channel
    }

    fn names() -> BTreeMap<u64, (u32, String)> {
        BTreeMap::from([(5, (42, "settings".to_string()))])
    }

    #[test]
    fn nfr4_what_a_thread_spent_is_said_since_it_was_asked_before() {
        let channel = channel();
        let mut since = SpentSince::default();
        for _ in 0..100 {
            channel.call(call(39)).unwrap();
        }
        channel.did(Work::Ran, 2 * LITTLE);
        let first = since.say(vec![(5, 1234, channel.counts())], names);
        assert!(first.contains("process 42 settings (host 1234)"), "{first}");
        assert!(first.contains("calls 100 "), "{first}");

        for _ in 0..3 {
            channel.call(call(39)).unwrap();
        }
        channel.call(call(200)).unwrap();
        channel.did(Work::Ran, 3 * LITTLE);
        channel.did(Work::Dropped, 2);
        channel.did(Work::Dropping, 7_000);
        let second = since.say(vec![(5, 1234, channel.counts())], names);
        assert!(second.contains("calls 4 "), "{second}");
        assert!(second.contains("its code 0 runs 3000 us"), "{second}");
        assert!(second.contains(" 39x3="), "{second}");
        assert!(second.contains(", dropped 2 in 7 us,"), "{second}");
        assert!(second.contains(", 1 waited "), "{second}");
        // The one that took 20 ms, by the length of the kernel's work.
        assert!(second.contains("worked for calls"), "{second}");
        assert!(second.contains(" longer x1\n"), "{second}");
        channel.close();
    }

    #[test]
    fn nfr4_a_thread_that_ended_between_two_questions_is_said_with_its_process() {
        let channel = channel();
        let mut since = SpentSince::default();
        channel.call(call(39)).unwrap();
        since.say(vec![(5, 1234, channel.counts())], names);
        channel.call(call(39)).unwrap();
        channel.did(Work::Ran, 2 * LITTLE);
        since.ended(1234, &channel.counts());
        let said = since.say(Vec::new(), names);
        assert!(
            said.contains("process that ended (host 1234), 0 threads and 1 that ended"),
            "{said}"
        );
        assert!(said.contains("calls 1 "), "{said}");
        channel.close();
    }
}
