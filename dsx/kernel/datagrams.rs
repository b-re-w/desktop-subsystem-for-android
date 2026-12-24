//! The datagrams a guest exchanges with other computers.
//!
//! A socket of the guest's for datagrams has one of the host's beside it from when it takes an
//! address for others to send to, or from the first time it reaches out. The two have the same
//! port. What comes is taken
//! by the guest's kernel itself, straight from the host, when it has been told that there is
//! something: nothing is kept here.

use crate::guard::{Guard, Peers};
use crate::links::{Setting, Shared, BROKEN, ENDED, MADE, SPACE};
use std::collections::BTreeMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex, MutexGuard, Weak};

#[cfg(windows)]
#[path = "datagrams.mingw.rs"]
mod host;
#[cfg(unix)]
#[path = "datagrams.posix.rs"]
mod host;
#[cfg(not(any(windows, unix)))]
mod host {
    //! No guest process runs on these hosts yet, so there is no socket of one.
    use super::{IpAddr, Place, Setting, SocketAddr};
    use std::sync::Arc;

    pub(super) enum Socket {}

    impl Socket {
        pub(super) fn new(
            _: usize,
            _: SocketAddr,
            _: super::Wanted,
        ) -> Result<(Self, SocketAddr), i32> {
            Err(super::UNREACHABLE)
        }
        pub(super) fn peer(&self, _: Option<SocketAddr>) -> Result<SocketAddr, i32> {
            match *self {}
        }
        pub(super) fn send(
            &self,
            _: &Arc<Place>,
            _: Option<SocketAddr>,
            _: &[u8],
        ) -> Result<bool, i32> {
            match *self {}
        }
        pub(super) fn receive(&self, _: &mut [u8]) -> Result<Option<(usize, SocketAddr)>, i32> {
            match *self {}
        }
        pub(super) fn watch(&self, _: &Arc<Place>) -> Result<bool, i32> {
            match *self {}
        }
        pub(super) fn set(&self, _: Setting) {
            match *self {}
        }
        pub(super) fn group(&self, _: IpAddr, _: u32, _: bool) -> Result<(), i32> {
            match *self {}
        }
        pub(super) fn abandon(&self) {
            match *self {}
        }
        pub(super) fn close(&self) {
            match *self {}
        }
    }
}

/// How a socket for datagrams is to have its address.
#[derive(Clone, Copy, Default)]
pub struct Wanted {
    /// With that port, and no other when the host has given it away.
    pub exact: bool,
    /// Others may have the same one when they want it so too, as a program says of a port at
    /// which many listen.
    pub shared: bool,
    /// One for IPv6 is not for IPv4 as well.
    pub ipv6_alone: bool,
}

/// How many bytes the host keeps for a socket until the guest's kernel takes them. The kernel
/// counts what it keeps for the program by itself.
#[cfg_attr(
    not(any(windows, unix)),
    expect(dead_code, reason = "only a host with sockets keeps bytes")
)]
const ROOM: u32 = 1 << 20;

/// The address of anyone, of IPv6 or of IPv4, at `port`.
#[cfg_attr(
    not(any(windows, unix, test)),
    expect(dead_code, reason = "only a host with sockets has addresses")
)]
fn anyone(ipv6: bool, port: u16) -> SocketAddr {
    match ipv6 {
        true => (std::net::Ipv6Addr::UNSPECIFIED, port).into(),
        false => (std::net::Ipv4Addr::UNSPECIFIED, port).into(),
    }
}

/// Where a datagram for `to` goes from a socket for IPv6 (`ipv6`) or for IPv4: a socket for
/// IPv6 reaches IPv4 too, by addresses that say so.
#[cfg_attr(
    not(any(windows, unix, test)),
    expect(dead_code, reason = "only a host with sockets sends")
)]
fn reaching(ipv6: bool, to: SocketAddr) -> SocketAddr {
    match to {
        SocketAddr::V4(to) if ipv6 => (to.ip().to_ipv6_mapped(), to.port()).into(),
        to => to,
    }
}

/// Has a socket take the address `at` with `have`, or, when the host has given that port away
/// and the socket is not `wanted` with that one alone, one whose port the host chooses.
#[cfg_attr(
    not(any(windows, unix, test)),
    expect(dead_code, reason = "only a host with sockets has addresses")
)]
fn take_address(
    at: SocketAddr,
    wanted: Wanted,
    have: impl Fn(SocketAddr) -> Result<(), i32>,
) -> Result<(), i32> {
    match have(at) {
        Err(_) if !wanted.exact && at.port() != 0 => have(anyone(at.is_ipv6(), 0)),
        had => had,
    }
}

/// The kernel's error number for a network that cannot be reached (`ENETUNREACH`).
#[cfg_attr(
    any(windows, unix),
    expect(dead_code, reason = "the host says why itself")
)]
const UNREACHABLE: i32 = 101;
/// The kernel's error number for what cannot be done without waiting (`EAGAIN`).
pub const AGAIN: i32 = 11;
/// The kernel's error number for a socket that is not there (`EBADF`).
const GONE: i32 = 9;

struct State {
    /// The host tells of the next datagram that comes.
    watching: bool,
    /// The host has yet to take the last datagram.
    sending: bool,
    /// What the host said while it sent for the guest: the last of it, until the kernel takes it.
    said: Option<i32>,
    here: SocketAddr,
    /// The host's programs it heard from, which it may answer.
    heard: Peers,
    over: bool,
    closed: bool,
}

/// One socket.
struct Place {
    number: u64,
    links: Weak<Shared>,
    socket: host::Socket,
    state: Mutex<State>,
}

#[cfg_attr(
    not(any(windows, unix)),
    expect(dead_code, reason = "only a host with sockets says how it went")
)]
impl Place {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|held| held.into_inner())
    }

    /// Something came, or the host watches no more.
    fn stirred(&self) {
        let mut state = self.state();
        state.watching = false;
        self.settle(state);
    }

    /// The host took the datagram that it had no room for at first.
    fn went(&self) {
        let mut state = self.state();
        state.sending = false;
        self.settle(state);
    }

    /// The host said `error` of the socket to a call the guest's program does not wait for. It hears
    /// it once, from the next that looks, as of any error of a socket.
    #[cfg(unix)]
    fn said(&self, error: i32) {
        let mut state = self.state();
        state.said = Some(error);
        self.settle(state);
    }

    fn settle(&self, mut state: MutexGuard<'_, State>) {
        if !state.over {
            drop(state);
            if let Some(links) = self.links.upgrade() {
                links.tell(self.number);
            }
        } else if !state.watching && !state.sending && !state.closed {
            state.closed = true;
            self.socket.close();
        }
    }

    fn end(&self) {
        let mut state = self.state();
        state.over = true;
        self.socket.abandon();
        self.settle(state);
    }
}

/// The sockets of one kernel.
#[derive(Default)]
pub(crate) struct Datagrams {
    places: Mutex<BTreeMap<u64, Arc<Place>>>,
    /// Keeps the guest from the host's own services, where this process does.
    pub(crate) guard: Option<Guard>,
}

impl Datagrams {
    fn places(&self) -> MutexGuard<'_, BTreeMap<u64, Arc<Place>>> {
        self.places.lock().unwrap_or_else(|held| held.into_inner())
    }

    fn place(&self, number: u64) -> Option<Arc<Place>> {
        self.places().get(&number).cloned()
    }

    pub(crate) fn open(
        &self,
        links: &Arc<Shared>,
        socket: usize,
        at: SocketAddr,
        wanted: Wanted,
    ) -> Result<u64, i32> {
        let (socket, here) = host::Socket::new(socket, at, wanted)?;
        if let Some(guard) = &self.guard {
            socket.set(Setting::Group(guard.first_group(at.is_ipv6())));
        }
        let place = Arc::new(Place {
            number: links.number(),
            links: Arc::downgrade(links),
            socket,
            state: Mutex::new(State {
                watching: false,
                sending: false,
                said: None,
                here,
                heard: Peers::default(),
                over: false,
                closed: false,
            }),
        });
        self.places().insert(place.number, place.clone());
        Ok(place.number)
    }

    /// Whether a socket in `state` may send to `to`.
    fn check(&self, to: Option<SocketAddr>, state: &State) -> Result<(), i32> {
        match (&self.guard, to) {
            (Some(guard), Some(to)) => guard.check(to, &state.heard),
            _ => Ok(()),
        }
    }

    pub(crate) fn peer(&self, number: u64, to: Option<SocketAddr>) -> Result<(), i32> {
        let place = self.place(number).ok_or(GONE)?;
        let mut state = place.state();
        self.check(to, &state)?;
        state.here = place.socket.peer(to)?;
        Ok(())
    }

    pub(crate) fn send(
        &self,
        number: u64,
        to: Option<SocketAddr>,
        bytes: &[u8],
    ) -> Result<(), i32> {
        let place = self.place(number).ok_or(GONE)?;
        let mut state = place.state();
        if state.sending {
            return Err(AGAIN);
        }
        self.check(to, &state)?;
        state.sending = !place.socket.send(&place, to, bytes)?;
        Ok(())
    }

    /// Takes the next datagram, and whose it is. [`AGAIN`] when none is there: the kernel is
    /// told of the next one then.
    pub(crate) fn receive(&self, number: u64, to: &mut [u8]) -> Result<(usize, SocketAddr), i32> {
        let place = self.place(number).ok_or(GONE)?;
        let mut state = place.state();
        if let Some(error) = state.said.take() {
            return Err(error);
        }
        loop {
            if let Some(came) = place.socket.receive(to)? {
                if let Some(guard) = &self.guard {
                    guard.heard(came.1, &mut state.heard);
                }
                return Ok(came);
            }
            if state.watching || state.over {
                return Err(AGAIN);
            }
            #[cfg(test)]
            tests::nothing_was_there();
            state.watching = place.socket.watch(&place)?;
            if state.watching {
                return Err(AGAIN);
            }
            // Something came since, which the host tells only who takes it: once.
        }
    }

    pub(crate) fn here(&self, number: u64) -> Option<SocketAddr> {
        Some(self.place(number)?.state().here)
    }

    pub(crate) fn state(&self, number: u64) -> u64 {
        match self.place(number) {
            None => ENDED | BROKEN,
            Some(place) if place.state().sending => MADE,
            Some(_) => MADE | SPACE,
        }
    }

    pub(crate) fn set(&self, number: u64, setting: Setting) {
        if let Some(place) = self.place(number) {
            place.socket.set(match (&self.guard, setting) {
                (Some(guard), Setting::Group(to)) => Setting::Group(guard.group(to)),
                (_, setting) => setting,
            });
        }
    }

    pub(crate) fn group(
        &self,
        number: u64,
        group: IpAddr,
        network: u32,
        join: bool,
    ) -> Result<(), i32> {
        self.place(number)
            .ok_or(GONE)?
            .socket
            .group(group, network, join)
    }

    pub(crate) fn close(&self, number: u64) {
        let place = self.places().remove(&number);
        if let Some(place) = place {
            place.end();
        }
    }
}

impl Drop for Datagrams {
    fn drop(&mut self) {
        let places = std::mem::take(&mut *self.places());
        for place in places.into_values() {
            place.end();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::links::Links;
    use std::cell::RefCell;
    use std::mem::ManuallyDrop;
    use std::net::{Ipv4Addr, Ipv6Addr, UdpSocket};
    use std::sync::mpsc::{channel, Receiver};
    use std::time::Duration;

    const SOON: Duration = Duration::from_secs(10);
    const ECONNREFUSED: i32 = 111;

    thread_local! {
        /// What a test does on this thread once, after a socket was found empty and before the host
        /// is asked to tell of the next datagram.
        static THEN: RefCell<Option<Box<dyn FnOnce()>>> = const { RefCell::new(None) };
        /// What a test does on this thread once as the guest sends, for which the host has no room
        /// then.
        #[cfg(unix)]
        static FULL: RefCell<Option<Box<dyn FnOnce()>>> = const { RefCell::new(None) };
    }

    /// Only a build of these tests has the call of this, too.
    #[cfg(unix)]
    pub(super) fn no_room() -> bool {
        FULL.take().map(|then| then()).is_some()
    }

    /// Only a build of these tests has the call of this.
    pub(super) fn nothing_was_there() {
        if let Some(then) = THEN.take() {
            then();
        }
    }

    #[cfg(windows)]
    thread_local! {
        /// How often the host reported on this thread that a datagram's time to live ended, for a
        /// test that has it say so.
        static EXPIRED: std::cell::Cell<Option<u32>> = const { std::cell::Cell::new(None) };
    }

    /// The host's report that nobody was there, as the one that a datagram's time to live ended
    /// when a test wants that: no router is near that says so. Only a build of these tests has the
    /// call of this.
    #[cfg(windows)]
    pub(super) fn reported(error: i32) -> i32 {
        use windows_sys::Win32::Networking::WinSock::{WSAECONNRESET, WSAENETRESET};
        match EXPIRED.get() {
            Some(count) if error == WSAECONNRESET => {
                EXPIRED.set(Some(count + 1));
                WSAENETRESET
            }
            _ => error,
        }
    }

    /// A socket as a guest process makes one, and until the test ends the same for the test.
    #[cfg(windows)]
    fn socket() -> (usize, ManuallyDrop<UdpSocket>) {
        use std::os::windows::io::FromRawSocket;
        use windows_sys::Win32::Networking::WinSock as winsock;
        crate::links::sockets::ready();
        // SAFETY: the call takes values only.
        let socket = unsafe {
            winsock::WSASocketW(
                winsock::AF_INET.into(),
                winsock::SOCK_DGRAM,
                winsock::IPPROTO_UDP,
                std::ptr::null(),
                0,
                winsock::WSA_FLAG_OVERLAPPED | winsock::WSA_FLAG_NO_HANDLE_INHERIT,
            )
        };
        assert_ne!(socket, winsock::INVALID_SOCKET);
        // SAFETY: made just now, and closed only by whom it is given to.
        let same = unsafe { UdpSocket::from_raw_socket(socket as _) };
        (socket, ManuallyDrop::new(same))
    }

    #[cfg(unix)]
    fn socket() -> (usize, ManuallyDrop<UdpSocket>) {
        use std::os::fd::FromRawFd;
        // SAFETY: the call takes values only.
        let socket = unsafe { libc::socket(libc::AF_INET, libc::SOCK_DGRAM, 0) };
        assert_ne!(socket, -1);
        // SAFETY: made just now, and closed only by whom it is given to.
        let same = unsafe { UdpSocket::from_raw_fd(socket) };
        (socket as usize, ManuallyDrop::new(same))
    }

    /// Waits until the host has something to read from `socket`, and takes nothing.
    #[cfg(windows)]
    fn wait_for_news(socket: &UdpSocket) {
        use std::os::windows::io::AsRawSocket;
        use windows_sys::Win32::Networking::WinSock as winsock;
        let mut one = winsock::WSAPOLLFD {
            fd: socket.as_raw_socket() as usize,
            events: winsock::POLLRDNORM,
            revents: 0,
        };
        // SAFETY: one entry of this function's.
        let ready = unsafe { winsock::WSAPoll(&mut one, 1, SOON.as_millis() as i32) };
        assert_eq!(ready, 1, "nothing came");
    }

    #[cfg(unix)]
    fn wait_for_news(socket: &UdpSocket) {
        use std::os::fd::AsRawFd;
        let mut one = libc::pollfd {
            fd: socket.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: one entry of this function's.
        let ready = unsafe { libc::poll(&mut one, 1, SOON.as_millis() as i32) };
        assert_eq!(ready, 1, "nothing came");
    }

    /// The guest's sockets, and one of them for one other side.
    struct Guest {
        links: Links,
        raised: Receiver<()>,
        link: u64,
        /// The host's socket beside the guest's.
        same: ManuallyDrop<UdpSocket>,
    }

    impl Guest {
        fn of(peer: &UdpSocket) -> Self {
            let (raise, raised) = channel();
            let raise = Mutex::new(raise);
            let links = Links::new(&[], move || {
                let _ = raise.lock().unwrap().send(());
            });
            let (socket, same) = socket();
            let link = links
                .datagrams(socket, anyone(false, 0), Wanted::default())
                .unwrap();
            links.peer(link, peer.local_addr().ok()).unwrap();
            Self {
                links,
                raised,
                link,
                same,
            }
        }

        fn take(&self) -> Result<Vec<u8>, i32> {
            let mut room = [0; 100];
            let (count, _) = self.links.receive(self.link, &mut room)?;
            Ok(room[..count].to_vec())
        }

        /// Waits until the kernel is told that something came.
        fn told(&self) {
            self.raised.recv_timeout(SOON).expect("nobody was told");
            let mut news = [0; 4];
            let count = self.links.news(&mut news);
            assert_eq!(news[..count], [self.link]);
        }

        /// The socket is for another side now, and what that sends is all there is.
        fn hears_nothing_but(&self, bytes: &[u8]) {
            let peer = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
            (self.links.peer(self.link, peer.local_addr().ok())).unwrap();
            peer.send_to(bytes, self.links.here(self.link).unwrap())
                .unwrap();
            self.told();
            assert_eq!(self.take().as_deref(), Ok(bytes));
            assert_eq!(self.take(), Err(AGAIN));
        }
    }

    #[test]
    fn fr28_a_refusal_that_comes_before_the_wait_for_it_is_told_once() {
        let peer = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let guest = Guest::of(&peer);
        drop(peer);
        // The socket is found empty first, and the wait begins after this.
        // The guest's own way to send waits for the taking to be over, so the host's is used.
        let socket = guest.same.try_clone().unwrap();
        THEN.set(Some(Box::new(move || {
            socket.send(b"anybody?").unwrap();
            wait_for_news(&socket);
        })));
        let taken = guest.take();
        // Linux and macOS begin the wait all the same, which ends at once.
        if taken == Err(AGAIN) {
            guest.told();
            assert_eq!(guest.take(), Err(ECONNREFUSED));
        } else {
            assert_eq!(taken, Err(ECONNREFUSED));
        }
        assert!(THEN.take().is_none(), "the refusal came in no such moment");
        assert_eq!(guest.take(), Err(AGAIN));
        guest.hears_nothing_but(b"later");
    }

    #[test]
    fn fr28_a_refusal_that_ends_the_wait_for_it_is_told_once() {
        let peer = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let guest = Guest::of(&peer);
        drop(peer);
        assert_eq!(guest.take(), Err(AGAIN));
        guest.links.send(guest.link, None, b"anybody?").unwrap();
        guest.told();
        assert_eq!(guest.take(), Err(ECONNREFUSED));
        assert_eq!(guest.take(), Err(AGAIN));
        guest.hears_nothing_but(b"later");
    }

    #[cfg(windows)]
    #[test]
    fn fr28_the_guest_hears_nothing_of_a_datagram_whose_time_to_live_ended() {
        let peer = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let guest = Guest::of(&peer);
        drop(peer);
        EXPIRED.set(Some(0));
        // It comes before the wait for the next begins, which the host refuses then: told twice.
        let socket = guest.same.try_clone().unwrap();
        THEN.set(Some(Box::new(move || {
            socket.send(b"far away").unwrap();
            wait_for_news(&socket);
        })));
        assert_eq!(guest.take(), Err(AGAIN));
        assert_eq!(EXPIRED.get(), Some(2));
        // It ends the wait.
        guest.links.send(guest.link, None, b"far away").unwrap();
        guest.told();
        assert_eq!(guest.take(), Err(AGAIN));
        assert_eq!(EXPIRED.get(), Some(3));
        guest.hears_nothing_but(b"later");
    }

    #[cfg(unix)]
    #[test]
    fn fr28_a_refusal_told_to_a_datagram_that_waited_for_room_costs_neither() {
        // A port that the host gives to nobody who asks for any, so it is free again below.
        let peer = (20000..32768)
            .find_map(|port| UdpSocket::bind((Ipv4Addr::LOCALHOST, port)).ok())
            .unwrap();
        let at = peer.local_addr().unwrap();
        let guest = Guest::of(&peer);
        let socket = guest.same.try_clone().unwrap();
        let (back, there) = channel();
        FULL.set(Some(Box::new(move || {
            drop(peer);
            socket.send(b"anybody?").unwrap();
            wait_for_news(&socket);
            back.send(UdpSocket::bind(at).unwrap()).unwrap();
        })));
        guest.links.send(guest.link, None, b"late").unwrap();
        let peer = there.try_recv().expect("the datagram did not wait");
        peer.set_read_timeout(Some(SOON)).unwrap();
        let mut room = [0; 100];
        let count = peer.recv(&mut room).expect("the datagram was lost");
        assert_eq!(&room[..count], b"late");
        // The kernel is told of the refusal, and that the next datagram may be sent.
        guest.raised.recv_timeout(SOON).expect("nobody was told");
        guest.raised.recv_timeout(SOON).expect("nobody was told");
        assert_eq!(guest.take(), Err(ECONNREFUSED));
        assert_eq!(guest.take(), Err(AGAIN));
        guest.hears_nothing_but(b"later");
    }

    #[test]
    fn fr28_a_datagram_that_comes_before_the_wait_for_it_is_taken_once() {
        let peer = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let guest = Guest::of(&peer);
        let here = guest.links.here(guest.link).unwrap();
        let socket = guest.same.try_clone().unwrap();
        THEN.set(Some(Box::new(move || {
            peer.send_to(b"now", here).unwrap();
            wait_for_news(&socket);
        })));
        assert_eq!(guest.take(), Err(AGAIN));
        guest.told();
        assert_eq!(guest.take().as_deref(), Ok(&b"now"[..]));
        assert_eq!(guest.take(), Err(AGAIN));
        guest.hears_nothing_but(b"later");
    }

    #[test]
    fn fr49_a_socket_for_ipv6_reaches_ipv4_by_a_mapped_address() {
        let to = SocketAddr::from((Ipv4Addr::new(10, 0, 0, 2), 53));
        let mapped = SocketAddr::from((Ipv4Addr::new(10, 0, 0, 2).to_ipv6_mapped(), 53));
        assert_eq!(reaching(true, to), mapped);
        assert_eq!(reaching(false, to), to);
        let six = SocketAddr::from((Ipv6Addr::LOCALHOST, 53));
        assert_eq!(reaching(true, six), six);
    }

    #[test]
    fn fr49_a_port_given_away_is_chosen_anew_unless_it_is_wanted_alone() {
        let at = SocketAddr::from((Ipv4Addr::UNSPECIFIED, 5353));
        let tried = Mutex::new(Vec::new());
        let have = |at: SocketAddr| {
            tried.lock().unwrap().push(at);
            if at.port() == 0 {
                Ok(())
            } else {
                Err(98)
            }
        };
        assert_eq!(take_address(at, Wanted::default(), have), Ok(()));
        assert_eq!(
            *tried.lock().unwrap(),
            [at, SocketAddr::from((Ipv4Addr::UNSPECIFIED, 0))]
        );
        tried.lock().unwrap().clear();
        let exact = Wanted {
            exact: true,
            ..Wanted::default()
        };
        assert_eq!(take_address(at, exact, have), Err(98));
        assert_eq!(*tried.lock().unwrap(), [at]);
    }
}
