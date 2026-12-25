//! A guest process that does what no host process of a guest does: it answers something else than
//! it was asked, says that it did what it did not, or does not answer. The kernel's side ends the
//! first two and holds up nobody else for the third.
//!
//! The process here is this test's own program, started again, with nothing of a guest in it. What
//! a hostile one writes into the memory it shares, this program writes in its place.
#![cfg(any(
    all(windows, any(target_arch = "x86_64", target_arch = "aarch64")),
    all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    ),
    all(target_os = "macos", target_arch = "aarch64")
))]

use dsx_kernel::owners::Owner;
use dsx_kernel::spaces::{Left, Registers, Spaces, REGISTERS};
use dsx_memory::{Access, Change, Changes, Pool, PAGE, VIEW};
use dsx_process::guests::{Begins, Guests, Host, Process};
#[cfg(not(target_os = "linux"))]
use dsx_process::kernel::Watch;
use dsx_process::kernel::{ask_socket, Control};
use dsx_process::priority::Level;
use dsx_syscall::channel::{Call, Socket};
use dsx_syscall::{Channel, Reply, Request};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Condvar, Mutex};
use std::time::Duration;

const SOON: Duration = Duration::from_secs(20);

/// The end of a process, watched: its channel is closed then. On this host the kernel's side
/// hears of it with everything else it waits for, and only together with a whole guest process.
#[cfg(target_os = "linux")]
struct Watch {
    child: Arc<Mutex<Child>>,
    ended: std::thread::JoinHandle<std::io::Result<std::process::ExitStatus>>,
}

#[cfg(target_os = "linux")]
impl Watch {
    fn start(child: Child, channels: &[&Arc<Channel>]) -> std::io::Result<Self> {
        let channels: Vec<Arc<Channel>> = channels.iter().map(|&it| it.clone()).collect();
        let pid = child.id() as libc::id_t;
        let child = Arc::new(Mutex::new(child));
        let watched = child.clone();
        let ended = std::thread::spawn(move || {
            // Not locked while it runs: whoever ends it needs it then.
            // SAFETY: zeros are a valid record, which the call fills.
            let mut about: libc::siginfo_t = unsafe { std::mem::zeroed() };
            let how = libc::WEXITED | libc::WNOWAIT;
            // SAFETY: as above.
            while unsafe { libc::waitid(libc::P_PID, pid, &mut about, how) } != 0 {
                let why = std::io::Error::last_os_error();
                assert_eq!(why.kind(), std::io::ErrorKind::Interrupted);
            }
            let status = watched.lock().unwrap().wait();
            for channel in channels {
                channel.close();
            }
            status
        });
        Ok(Self { child, ended })
    }

    fn child(&self) -> &Arc<Mutex<Child>> {
        &self.child
    }

    fn wait(self) -> std::io::Result<std::process::ExitStatus> {
        self.ended.join().unwrap()
    }
}

/// What the started program runs: it does nothing until its input ends, with the test.
#[test]
#[ignore = "the other tests here start it"]
fn stays() {
    let _ = std::io::read_to_string(std::io::stdin());
}

fn other_process() -> Child {
    Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "stays", "--ignored"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .unwrap()
}

/// Has `said` go over the process's control, one after the other, while the kernel's side does
/// `asked`, and returns whether that process ended before it was let go of.
fn ends(said: Vec<Request>, asked: impl FnOnce(&Control)) -> bool {
    let channel = Arc::new(Channel::create(Channel::SPIN).unwrap());
    let mut child = other_process();
    // It ends with its input, whatever becomes of the test.
    let input = child.stdin.take();
    let watch = Watch::start(child, &[&channel]).unwrap();
    let control = Control::new(channel.clone(), watch.child().clone());
    let (tell, told) = mpsc::channel();
    std::thread::scope(|scope| {
        scope.spawn(|| {
            for request in said {
                if channel.request(request).is_none() {
                    break;
                }
            }
        });
        asked(&control);
        scope.spawn(move || tell.send(watch.wait().is_ok()));
        let ended = told.recv_timeout(Duration::from_secs(2)).is_ok();
        drop(input);
        if !ended {
            told.recv_timeout(SOON).unwrap();
        }
        ended
    })
}

#[test]
fn nfr5_a_process_that_answers_something_else_is_ended() {
    let lies = vec![Request::Spawned, Request::Renewed];
    assert!(ends(lies, |control| assert!(!control.settle())));
    let lies = vec![Request::Applied];
    assert!(ends(lies, |control| assert!(!control.ask(Reply::Proxy(0)))));
    let honest = vec![Request::Spawned, Request::Applied, Request::Spawned];
    assert!(!ends(honest, |control| assert!(control.settle())));
}

#[test]
fn nfr5_a_process_that_gives_no_socket_when_asked_for_one_is_ended() {
    let kind = Socket {
        ipv6: false,
        datagrams: false,
        echoes: false,
    };
    let channel = Arc::new(Channel::create(Channel::SPIN).unwrap());
    let mut child = other_process();
    let _input = child.stdin.take();
    let watch = Watch::start(child, &[&channel]).unwrap();
    std::thread::scope(|scope| {
        scope.spawn(|| {
            channel.request(Request::Start { place: 0 });
            channel.request(Request::Applied);
        });
        assert_eq!(channel.next(), Some(Request::Start { place: 0 }));
        assert!(ask_socket(&channel, kind, watch.child()).is_err());
    });
    // The kernel's side holds its end of the input still, so it did not end by itself.
    assert!(!watch.wait().unwrap().success());
}

/// A gate that is shut until somebody opens it.
#[derive(Default)]
struct Gate(Mutex<bool>, Condvar);

impl Gate {
    fn open(&self) {
        *self.0.lock().unwrap() = true;
        self.1.notify_all();
    }

    fn pass(&self) {
        let _open = (self.1)
            .wait_while(self.0.lock().unwrap(), |open| !*open)
            .unwrap();
    }
}

/// How the processes of a [`Fake`] host behave.
#[derive(Default)]
struct Manner {
    /// The process whose number this is answers its control only once `answers` is open.
    silent: AtomicU64,
    answers: Gate,
    /// Somebody waits for the silent one.
    asked: Gate,
    /// Whether the processes say they applied changes that they leave in their queue.
    lies: AtomicBool,
    /// The number of a process that was ended, or 0.
    ended: AtomicU64,
    /// The process whose number this is was ended by somebody else, and the kernel has not heard.
    dead: AtomicU64,
    made: AtomicU64,
    /// The process whose number this is takes its time to be made: its host begins once `begin` is
    /// open, and its first thread says that it starts once `speak` is.
    slow: AtomicU64,
    begin: Gate,
    speak: Gate,
    /// The host was asked for the slow one, and has given it.
    wanted: Gate,
    given: Gate,
    /// Whether a thread that is let into its code makes a system call there.
    calls: AtomicBool,
    /// Whether the silent process is at the first change of its queue while it does not answer.
    applies: AtomicBool,
    /// What the silent process took from its queue then.
    took: Mutex<Vec<Change>>,
    /// Whether the processes have every piece of the kernel's memory.
    pieces: AtomicBool,
    /// The extended state of every thread, and how much longer than it is a thread says it is.
    state: Mutex<Vec<u8>>,
    longer: AtomicU64,
}

/// A host whose processes are only their answers: each applies its queue, or acts as [`Manner`]
/// says.
struct Fake(Arc<Manner>);

struct FakeProcess {
    number: u64,
    manner: Arc<Manner>,
    channel: Arc<Channel>,
    queue: Changes,
    own: Mutex<Vec<u8>>,
    /// Goes with this value, which is as long as the process is there.
    kept: Mutex<Vec<Box<dyn Send + Sync>>>,
}

impl Host for Fake {
    type Process = FakeProcess;

    fn start(
        &self,
        pool: &Arc<Pool>,
        queue_at: u64,
        queue_pages: u64,
        _begins: Begins,
    ) -> std::io::Result<FakeProcess> {
        let number = self.0.made.fetch_add(1, Ordering::SeqCst) + 1;
        let slow = self.0.slow.load(Ordering::SeqCst) == number;
        if slow {
            self.0.wanted.open();
            self.0.begin.pass();
        }
        let channel = Arc::new(Channel::create(Channel::SPIN)?);
        let theirs = channel.clone();
        let manner = self.0.clone();
        // The thread says it starts, gives and takes its extended state, and says that it did
        // whatever else it is told.
        std::thread::spawn(move || {
            if slow {
                manner.speak.pass();
            }
            let mut request = Request::Start { place: 0 };
            while let Some(reply) = theirs.request(request) {
                request = match reply {
                    Reply::End => return,
                    Reply::WantState => {
                        let state = manner.state.lock().unwrap();
                        assert!(theirs.leave_state(&state));
                        let len = state.len() as u64 + manner.longer.load(Ordering::SeqCst);
                        Request::Extended { len, features: 3 }
                    }
                    Reply::SetState { len } => {
                        *manner.state.lock().unwrap() = theirs.state_left(len).unwrap();
                        Request::ExtendedSet { taken: true }
                    }
                    Reply::SetFrame(_) if manner.calls.load(Ordering::SeqCst) => {
                        Request::Syscall(Call {
                            number: 0,
                            arguments: [0; 6],
                            next: AT,
                        })
                    }
                    _ => Request::Renewed,
                };
            }
        });
        Ok(FakeProcess {
            number,
            manner: self.0.clone(),
            channel,
            queue: Changes::new(pool.clone(), queue_at, queue_pages),
            own: Mutex::new(vec![0; pool.len() as usize]),
            kept: Mutex::default(),
        })
    }
}

impl FakeProcess {
    fn dead(&self) -> bool {
        self.manner.dead.load(Ordering::SeqCst) == self.number
    }
}

impl Process for FakeProcess {
    fn channel(&self) -> Arc<Channel> {
        if self.manner.slow.load(Ordering::SeqCst) == self.number {
            self.manner.given.open();
        }
        self.channel.clone()
    }

    #[cfg(feature = "settle-dump")]
    fn channels(&self) -> Vec<Arc<Channel>> {
        vec![self.channel.clone()]
    }

    fn thread(&self) -> std::io::Result<Arc<Channel>> {
        Err(std::io::ErrorKind::Unsupported.into())
    }

    fn settle(&self) -> bool {
        if self.dead() {
            return false;
        }
        let silent = self.manner.silent.load(Ordering::SeqCst) == self.number;
        if silent && self.manner.applies.load(Ordering::SeqCst) {
            // As a guest process does it: a record is read when its turn comes.
            let took = self.queue.apply(|changes| {
                self.manner.asked.open();
                self.manner.answers.pass();
                changes.collect::<Vec<_>>()
            });
            self.manner.took.lock().unwrap().extend(took);
            return true;
        }
        if silent {
            self.manner.asked.open();
            self.manner.answers.pass();
        }
        if !self.manner.lies.load(Ordering::SeqCst) {
            self.queue.take();
        }
        true
    }

    fn keep(&self, held: Box<dyn Send + Sync>) {
        self.kept.lock().unwrap().push(held);
    }

    fn piece_gone(&self, _at: u64, _made: u64) -> bool {
        self.manner.pieces.load(Ordering::SeqCst)
    }

    fn let_go(&self) -> bool {
        self.manner.pieces.load(Ordering::SeqCst)
    }

    fn host_id(&self) -> u32 {
        self.number as u32
    }

    fn end(&self) {
        self.manner.ended.store(self.number, Ordering::SeqCst);
        self.channel.close();
    }

    fn stop(&self, _place: u32) {}

    fn give_level(&self, _level: Level) -> std::io::Result<()> {
        Ok(())
    }

    fn own_read(&self, at: u64, _guest: u64, into: &mut [u8]) -> std::io::Result<()> {
        if self.dead() {
            return Err(std::io::ErrorKind::BrokenPipe.into());
        }
        let at = at as usize;
        into.copy_from_slice(&self.own.lock().unwrap()[at..at + into.len()]);
        Ok(())
    }

    fn own_write(&self, at: u64, _guest: u64, bytes: &[u8]) -> std::io::Result<()> {
        let at = at as usize;
        self.own.lock().unwrap()[at..at + bytes.len()].copy_from_slice(bytes);
        Ok(())
    }

    fn give_file(&self, _file: u32) -> std::io::Result<u32> {
        Err(std::io::ErrorKind::Unsupported.into())
    }
}

/// Where the processes have their pages.
const AT: u64 = 0x40_0000;

/// A guest with one process for each of `pages`, which that process has as its own.
fn guest(manner: &Arc<Manner>, pages: &[u64]) -> (Guests<Fake>, Vec<(u64, u64)>) {
    let pool = Arc::new(Pool::create(4 * VIEW).unwrap());
    guest_in(&pool, manner, pages)
}

/// The same, whose memory is `pool`.
fn guest_in(
    pool: &Arc<Pool>,
    manner: &Arc<Manner>,
    pages: &[u64],
) -> (Guests<Fake>, Vec<(u64, u64)>) {
    pool.commit(0, VIEW).unwrap();
    let guests = Guests::with_host(Fake(manner.clone()));
    guests.begin(pool);
    let made = (0..)
        .zip(pages)
        .map(|(queue, &page)| {
            let space = guests.open(queue * PAGE, 1).unwrap();
            let thread = guests.thread_open(space).unwrap();
            assert!(guests.owners().unwrap().ready(page));
            guests.owners().unwrap().set(page, Owner::New);
            guests.map(space, AT, 1, page, Access::READ_WRITE);
            assert_eq!(
                guests.owners().unwrap().of(page),
                Owner::Space { space, guest: AT }
            );
            (space, thread)
        })
        .collect();
    (guests, made)
}

#[test]
fn nfr5_a_process_that_does_not_answer_holds_up_no_other() {
    const FIRST: u64 = 16 * PAGE;
    const SECOND: u64 = 17 * PAGE;
    let manner = Arc::new(Manner::default());
    let (guests, made) = guest(&manner, &[FIRST, SECOND]);
    let (silent, other) = (made[0].0, made[1].0);
    manner.silent.store(1, Ordering::SeqCst);
    std::thread::scope(|scope| {
        let guests = &guests;
        let stuck = scope.spawn(move || guests.bring(FIRST, None));
        manner.asked.pass();
        let (tell, told) = mpsc::channel();
        scope.spawn(move || {
            // Everything that a processor of the guest asks for another process.
            let mut word = [7u8; 8];
            // SAFETY: eight bytes of this function's own.
            assert!(unsafe { guests.own_bytes(SECOND, word.as_mut_ptr(), 8, true) });
            assert!(guests.own_copy_for(18 * PAGE, SECOND, other));
            assert!(guests.own_copy_beside(19 * PAGE, SECOND));
            assert!(guests.owners().unwrap().ready(20 * PAGE));
            guests.owners().unwrap().set(20 * PAGE, Owner::New);
            guests.map(other, AT + PAGE, 1, 20 * PAGE, Access::READ_WRITE);
            guests.unmap(other, AT + PAGE, 1);
            guests.settle(other);
            guests.bring(SECOND, None);
            guests.drop_pages(20 * PAGE, 1);
            guests.pieces_gone(&[(VIEW, 1)]);
            guests.memory();
            // And what the kernel says of the silent one without asking it.
            guests.unmap(silent, AT + PAGE, 1);
            let next = guests.open(8 * PAGE, 1).unwrap();
            assert!(guests.thread_open(next).is_some());
            guests.close(next, true);
            let _ = tell.send(());
        });
        let went = told.recv_timeout(SOON);
        manner.answers.open();
        stuck.join().unwrap();
        went.expect("the others waited for a process that does not answer");
    });
    let owners = guests.owners().unwrap();
    assert_eq!(owners.of(FIRST), Owner::Kernel);
    assert_eq!(owners.of(SECOND), Owner::Kernel);
    assert_eq!(manner.ended.load(Ordering::SeqCst), 0);
}

/// The kernel gives memory back to the host, and a process whose queue is full is asked to apply what
/// is there. While it is at that, the last user of its address space goes, and the kernel zeroes the
/// queues that are its own again for the next process, as a fork does.
#[test]
fn nfr5_a_queue_is_the_kernels_again_only_once_its_process_ended() {
    let manner = Arc::new(Manner::default());
    let pool = Arc::new(Pool::create(4 * VIEW).unwrap());
    let (guests, made) = guest_in(&pool, &manner, &[16 * PAGE, 17 * PAGE]);
    let (busy, other) = (made[0].0, made[1].0);
    let told = Arc::new(AtomicU64::new(0));
    guests.on_free_queue(Box::new({
        let told = told.clone();
        move || {
            told.fetch_add(1, Ordering::SeqCst);
        }
    }));
    let free = || {
        let mut queues = [u64::MAX; 4];
        let count = guests.free_queues(&mut queues);
        queues[..count].to_vec()
    };
    // More than a queue of one page has room for.
    for page in 0..PAGE / 32 {
        guests.unmap(busy, AT + (16 + 2 * page) * PAGE, 1);
    }
    manner.pieces.store(true, Ordering::SeqCst);
    manner.applies.store(true, Ordering::SeqCst);
    manner.silent.store(1, Ordering::SeqCst);
    let zeros = [0; PAGE as usize];
    std::thread::scope(|scope| {
        let guests = &guests;
        let gives = scope.spawn(move || guests.pieces_gone(&[(VIEW, 1)]));
        manner.asked.pass();
        let early = guests.close(busy, false);
        let mut queues = free();
        if early {
            queues.push(0);
        }
        for &at in &queues {
            pool.write(at, &zeros).unwrap();
        }
        manner.answers.open();
        gives.join().unwrap();
        assert!(
            queues.is_empty(),
            "the queue was the kernel's again while its process read it"
        );
    });
    let took = std::mem::take(&mut *manner.took.lock().unwrap());
    assert!(!took.is_empty());
    let nothing = Change::Unmap { guest: 0, pages: 0 };
    assert!(
        !took.contains(&nothing),
        "the process read a change that the kernel never made"
    );
    // Nobody holds the process any more, so it is gone, and the kernel hears of it.
    assert_eq!(told.load(Ordering::SeqCst), 1);
    assert_eq!(free(), [0]);
    assert_eq!(free(), []);
    // One that nobody else holds is gone with its space, and nothing goes into its queue after.
    assert!(guests.close(other, false));
    pool.write(PAGE, &zeros).unwrap();
    guests.pieces_gone(&[(VIEW, 1)]);
    guests.unmap(other, AT, 1);
    let mut left = [1; PAGE as usize];
    pool.read(PAGE, &mut left).unwrap();
    assert_eq!(left, zeros);
    assert_eq!(told.load(Ordering::SeqCst), 1);
}

/// A call of one process begins and ends while the host makes another process, and again while that
/// one has not said its first word. Neither goes on before the call was answered, so a call that
/// waits for either is never answered, however long it is given.
#[test]
fn nfr1_a_process_is_not_held_up_while_another_is_made() {
    let manner = Arc::new(Manner::default());
    let (guests, made) = guest(&manner, &[16 * PAGE]);
    // Nothing waits in the queue, so the thread is let into its code at once.
    guests.bring(16 * PAGE, None);
    let thread = made[0].1;
    manner.calls.store(true, Ordering::SeqCst);
    manner.slow.store(2, Ordering::SeqCst);
    let next = guests.open(8 * PAGE, 1).unwrap();
    let call = || {
        let mut registers: Registers = [0; REGISTERS];
        guests.run(0, thread, &mut registers, true, &AtomicU64::new(0))
    };
    std::thread::scope(|scope| {
        let making = scope.spawn(|| guests.thread_open(next));
        let steps = [
            (&manner.wanted, &manner.begin),
            (&manner.given, &manner.speak),
        ];
        let answers = steps.map(|(reached, go_on)| {
            reached.pass();
            let (tell, told) = mpsc::channel();
            scope.spawn(move || tell.send(call()));
            let answer = told.recv_timeout(SOON);
            // Also when there was none, for the test to end.
            go_on.open();
            answer
        });
        assert!(making.join().unwrap().is_some());
        assert_eq!(
            answers,
            [Ok(Left::Syscall), Ok(Left::Syscall)],
            "a call waited while the host made another process, or for its first word"
        );
    });
    assert_eq!(manner.ended.load(Ordering::SeqCst), 0);
}

#[test]
fn fr44_a_page_freed_while_its_process_closes_is_handed_out_again_only_once_it_came() {
    const FREED: u64 = 16 * PAGE;
    let manner = Arc::new(Manner::default());
    let (guests, made) = guest(&manner, &[FREED]);
    // The process takes its time to bring the page, which a process forked from it still uses.
    manner.silent.store(1, Ordering::SeqCst);
    let early = std::thread::scope(|scope| {
        let guests = &guests;
        let space = made[0].0;
        scope.spawn(move || guests.close(space, true));
        manner.asked.pass();
        let (tell, told) = mpsc::channel();
        scope.spawn(move || {
            // The other process frees the page, and the kernel hands it out as a new one.
            guests.drop_pages(FREED, 1);
            guests.owners().unwrap().set(FREED, Owner::New);
            let _ = tell.send(());
        });
        let early = told.recv_timeout(Duration::from_secs(1)).is_ok();
        manner.answers.open();
        early
    });
    assert!(
        !early,
        "the page was handed out again while its old bytes were still to come into it"
    );
    assert_eq!(
        guests.owners().unwrap().of(FREED),
        Owner::New,
        "the page does not read as zeros any more for whoever got it"
    );
}

/// A page that a driver of the host's may hold is free only once its process let go of it, and
/// whoever wants a claim on it meanwhile does not wait for that process.
#[cfg(target_os = "linux")]
#[test]
fn nfr5_a_held_page_waits_for_its_process_without_a_claim() {
    const FREED: u64 = 16 * PAGE;
    let manner = Arc::new(Manner::default());
    let (guests, made) = guest(&manner, &[FREED]);
    let space = made[0].0;
    // At a second address it is in the kernel's memory too, where the driver may hold it.
    guests.map(space, AT + PAGE, 1, FREED, Access::READ_WRITE);
    guests.device_holds(space, FREED, 1);
    manner.silent.store(1, Ordering::SeqCst);
    std::thread::scope(|scope| {
        let guests = &guests;
        let (tell, told) = mpsc::channel();
        scope.spawn(move || {
            guests.drop_pages(FREED, 1);
            let _ = tell.send(());
        });
        manner.asked.pass();
        let (claimed, claims) = mpsc::channel();
        scope.spawn(move || {
            guests.bring(FREED, None);
            let _ = claimed.send(());
        });
        let went = claims.recv_timeout(SOON);
        let early = told.try_recv().is_ok();
        manner.answers.open();
        went.expect("a claim on the page waited for a process that does not answer");
        assert!(!early, "the page was free while its process still had it");
    });
    assert_eq!(guests.owners().unwrap().of(FREED), Owner::Kernel);
}

#[test]
fn nfr5_a_process_that_says_it_applied_what_it_did_not_is_ended() {
    const PAGE_AT: u64 = 16 * PAGE;
    let manner = Arc::new(Manner::default());
    let (guests, _) = guest(&manner, &[PAGE_AT]);
    manner.lies.store(true, Ordering::SeqCst);
    guests.bring(PAGE_AT, None);
    assert_eq!(manner.ended.load(Ordering::SeqCst), 1);
    assert_eq!(guests.owners().unwrap().of(PAGE_AT), Owner::Lost);
}

/// Somebody ends a process of the guest, and the kernel hears nothing of it. The bytes of the page
/// that process had are nowhere: another one that has the page too is not shown it, whoever finds
/// that they are gone, until the kernel filled it again.
#[test]
fn fr51_a_page_that_went_with_its_process_is_shown_to_nobody_until_the_kernel_fills_it() {
    const FIRST: u64 = 16 * PAGE;
    const LOST: u64 = 17 * PAGE;
    const OTHER: u64 = 24 * PAGE;
    for closed in [false, true] {
        let manner = Arc::new(Manner::default());
        let (guests, made) = guest(&manner, &[LOST, OTHER]);
        let (dead, other) = (made[0].0, made[1].0);
        let owners = guests.owners().unwrap();
        manner.dead.store(1, Ordering::SeqCst);
        // What the other process takes from its queue is kept.
        manner.silent.store(2, Ordering::SeqCst);
        manner.applies.store(true, Ordering::SeqCst);
        manner.answers.open();
        if closed {
            guests.close(dead, true);
            assert_eq!(owners.of(LOST), Owner::Lost);
        }

        // The page between two that the kernel has.
        let at = AT + PAGE;
        guests.map(other, at, 3, FIRST, Access::READ);
        assert_eq!(owners.of(LOST), Owner::Lost);
        guests.bring(LOST, None);
        assert_eq!(owners.of(LOST), Owner::Lost);
        let mut byte = [7u8];
        // SAFETY: a byte of this function's own.
        assert!(!unsafe { guests.own_bytes(LOST, byte.as_mut_ptr(), 1, false) });
        assert!(!guests.own_copy_for(25 * PAGE, LOST, other));
        assert!(!guests.own_copy_beside(25 * PAGE, LOST));
        assert_eq!(owners.of(25 * PAGE), Owner::Kernel);
        assert_eq!(
            shown(&guests, &manner, at),
            [Some(FIRST), None, Some(18 * PAGE)]
        );

        // The kernel read the page anew.
        owners.set(LOST, Owner::Kernel);
        guests.map(other, at + PAGE, 1, LOST, Access::READ);
        assert_eq!(
            shown(&guests, &manner, at),
            [Some(FIRST), Some(LOST), Some(18 * PAGE)]
        );
        // One that nobody filled is any page again once it is free.
        owners.set(LOST, Owner::Lost);
        guests.drop_pages(LOST, 1);
        assert_eq!(owners.of(LOST), Owner::Kernel);
    }
}

/// The kernel's pages that the second process was shown at the three from `at`, as its queue said.
fn shown(guests: &Guests<Fake>, manner: &Manner, at: u64) -> [Option<u64>; 3] {
    // It applies what waits as a page of its own is asked for.
    const ITS: u64 = 24 * PAGE;
    let owners = guests.owners().unwrap();
    let space = guests.host_ids().into_iter().find(|&(_, id)| id == 2);
    let space = space.unwrap().0;
    owners.set(ITS, Owner::Space { space, guest: AT });
    guests.bring(ITS, None);
    let mut there = [None; 3];
    for change in manner.took.lock().unwrap().iter() {
        let (from, pages, page) = match *change {
            Change::Map {
                guest, pages, at, ..
            } => (guest, pages, Some(at)),
            Change::Unmap { guest, pages } => (guest, pages, None),
            _ => continue,
        };
        for number in 0..pages {
            let guest = from + number * PAGE;
            if (at..at + 3 * PAGE).contains(&guest) {
                there[((guest - at) / PAGE) as usize] = page.map(|at| at + number * PAGE);
            }
        }
    }
    there
}

#[test]
fn nfr5_a_thread_that_leaves_its_code_for_what_no_code_asks_ends_its_process() {
    let manner = Arc::new(Manner::default());
    let (guests, made) = guest(&manner, &[16 * PAGE]);
    // Nothing waits in the queue, so the thread is let into its code at once.
    guests.bring(16 * PAGE, None);
    let mut registers: Registers = [0; REGISTERS];
    let left = guests.run(0, made[0].1, &mut registers, true, &AtomicU64::new(0));
    assert_eq!(left, Left::Gone);
    assert_eq!(manner.ended.load(Ordering::SeqCst), 1);
}

/// A signal's frame needs the thread's extended state twice, going in and coming back. A process
/// that was given a piece of the kernel's memory for it would have to apply that change, which the
/// thread here answers wrongly, and would see what else the piece holds.
#[cfg(not(target_os = "linux"))]
#[test]
fn nfr4_a_threads_extended_state_changes_nothing_of_its_processs_memory() {
    const AREA: u64 = 32 * PAGE;
    const ROOM: u64 = 4 * PAGE;
    let manner = Arc::new(Manner::default());
    let state: Vec<u8> = (0..1099u32).map(|at| at as u8).collect();
    *manner.state.lock().unwrap() = state.clone();
    let (guests, made) = guest(&manner, &[16 * PAGE]);
    let (_, thread) = made[0];

    let told = guests.extended(thread, AREA, ROOM);
    assert_eq!(told, Some((state.len() as u64, 3)));
    let there = guests.set_extended(thread, AREA + 9, 900);
    assert!(there);
    assert_eq!(*manner.state.lock().unwrap(), state[9..909]);

    assert_eq!(guests.extended(thread, AREA, 899), None, "no room for it");
    assert!(!guests.set_extended(thread, AREA, ROOM), "longer than any");
    manner.longer.store(ROOM, Ordering::SeqCst);
    assert_eq!(
        guests.extended(thread, AREA, ROOM),
        None,
        "it says too much"
    );
    manner.longer.store(u64::MAX - 900, Ordering::SeqCst);
    assert_eq!(guests.extended(thread, AREA, u64::MAX), None);
    assert_eq!(manner.ended.load(Ordering::SeqCst), 0);
}
