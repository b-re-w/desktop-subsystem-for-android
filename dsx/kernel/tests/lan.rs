//! A network with two computers on it: this one, with the guest's sockets, and another device,
//! which has its own address and is reached by nothing but the cable between them.
//!
//! Each is a network namespace of Linux, so what one sends to a group really leaves it: no
//! program on the same computer stands in for the device. Making them takes the computer's
//! administrator, so CI runs this test with sudo and a user's run of the tests leaves it.
#![cfg(target_os = "linux")]

use dsx_kernel::apart::{Done, Make};
use dsx_kernel::datagrams::{Wanted, AGAIN as NO_DATAGRAM};
use dsx_kernel::guard::{Guard, Own};
use dsx_kernel::links::{Group, Links, Setting, BROKEN, BYTES, ENDED, SPACE};
use dsx_kernel::networks::Networks;
use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::process::Command;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const SOON: Duration = Duration::from_secs(10);
const COMPUTER: Ipv4Addr = Ipv4Addr::new(10, 77, 0, 1);
const DEVICE: Ipv4Addr = Ipv4Addr::new(10, 77, 0, 2);
/// Another address of this computer's, which it has for a while.
const SECOND: Ipv4Addr = Ipv4Addr::new(10, 77, 0, 9);
/// Where devices ask and answer for each other's names and services (mDNS).
const MDNS: Ipv4Addr = Ipv4Addr::new(224, 0, 0, 251);
const MDNS_PORT: u16 = 5353;

/// Who offers `_googlecast._tcp.local`: a query for its PTR records.
const QUERY: &[u8] = b"\0\0\0\0\0\x01\0\0\0\0\0\0\x0b_googlecast\x04_tcp\x05local\0\0\x0c\0\x01";
/// The device's answer: `tv` offers it.
const ANSWER: &[u8] = b"\0\0\x84\0\0\0\0\x01\0\0\0\0\x0b_googlecast\x04_tcp\x05local\0\0\x0c\0\x01\
    \0\0\0\x78\0\x05\x02tv\xc0\x0c";

fn ip(arguments: &str) {
    let ran = Command::new("ip")
        .args(arguments.split(' '))
        .output()
        .unwrap();
    assert!(ran.status.success(), "ip {arguments}: {ran:?}");
}

/// This thread, and the programs it starts, are on a network of their own from here on.
fn own_network() {
    // SAFETY: changes what this thread's new sockets belong to, and nothing else.
    let made = unsafe { libc::unshare(libc::CLONE_NEWNET) };
    assert_eq!(made, 0, "{}", std::io::Error::last_os_error());
}

fn up(address: Ipv4Addr) {
    ip(&format!("address add {address}/24 dev lan"));
    ip("link set lan up");
    ip("link set lo up");
}

/// A socket as a guest process makes one.
fn socket(kind: libc::c_int) -> usize {
    // SAFETY: plain values.
    let socket = unsafe { libc::socket(libc::AF_INET, kind | libc::SOCK_CLOEXEC, 0) };
    assert!(socket >= 0);
    socket as usize
}

/// The other device: connects to what the guest listens on, then answers what it asks the group.
fn device(tell: Sender<i32>, listens: Receiver<Option<u16>>) {
    own_network();
    // SAFETY: a plain call.
    tell.send(unsafe { libc::gettid() }).unwrap();
    assert_eq!(listens.recv_timeout(SOON).unwrap(), None, "the cable is in");
    up(DEVICE);
    ip("route add 224.0.0.0/4 dev lan");
    let responder = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, MDNS_PORT)).unwrap();
    responder.join_multicast_v4(&MDNS, &DEVICE).unwrap();
    responder.set_multicast_loop_v4(false).unwrap();
    responder.set_read_timeout(Some(SOON)).unwrap();
    tell.send(0).unwrap();

    let port = listens.recv_timeout(SOON).unwrap().unwrap();
    let mut guest = TcpStream::connect_timeout(&(COMPUTER, port).into(), SOON).unwrap();
    guest.set_read_timeout(Some(SOON)).unwrap();
    guest.write_all(b"a file for you").unwrap();
    let mut back = [0; 6];
    guest.read_exact(&mut back).unwrap();
    assert_eq!(&back, b"thanks");

    let mut asked = [0; 512];
    let (length, asker) = responder.recv_from(&mut asked).unwrap();
    assert_eq!(&asked[..length], QUERY);
    // It is the computer's own address, with no router's or bridge's between them.
    assert_eq!(asker, SocketAddr::from((COMPUTER, MDNS_PORT)));
    // To everybody, as mDNS answers, and to the one that asked, as it may.
    responder.send_to(ANSWER, (MDNS, MDNS_PORT)).unwrap();
    responder.send_to(ANSWER, asker).unwrap();
    // The cable goes with this network, and the computer still needs it.
    assert!(listens.recv().is_err());
}

struct Guest {
    links: Links,
    raised: Receiver<()>,
}

impl Guest {
    fn new() -> Self {
        let (raise, raised) = channel();
        let raise = Mutex::new(raise);
        let own = || Ok(vec![IpAddr::from(COMPUTER)]);
        let links = Links::new(&[], move || {
            let _ = raise.lock().unwrap().send(());
        })
        .with_guard(Guard::new(Arc::new(Own::new(own))));
        Self { links, raised }
    }

    /// What `look` finds, which it looks for again each time the kernel is told of something.
    fn until<T>(&self, what: &str, mut look: impl FnMut() -> Option<T>) -> T {
        let begun = Instant::now();
        loop {
            if let Some(found) = look() {
                return found;
            }
            // It may be told of other things without end.
            let left = SOON.saturating_sub(begun.elapsed());
            let told = !left.is_zero() && self.raised.recv_timeout(left).is_ok();
            assert!(told, "within {SOON:?} there was not {what}");
            while self.links.news(&mut [0; 4]) > 0 {}
        }
    }

    fn wait(&self, link: u64, states: u64, what: &str) -> u64 {
        self.until(what, || {
            Some(self.links.state(link)).filter(|state| state & states != 0)
        })
    }

    fn hears(&self, link: u64, what: &str) -> (Vec<u8>, SocketAddr) {
        let mut room = [0; 512];
        self.until(what, || match self.links.receive(link, &mut room) {
            Ok((count, from)) => Some((room[..count].to_vec(), from)),
            Err(why) => {
                assert_eq!(why, NO_DATAGRAM, "{what}");
                None
            }
        })
    }

    fn next_socket(&self) -> Option<usize> {
        (self.links.takes_sockets_for_listens()).then(|| socket(libc::SOCK_STREAM))
    }

    /// An app that receives files, as LocalSend does.
    fn serves(&self, listens: &Sender<Option<u16>>) {
        let anywhere = SocketAddr::from((Ipv4Addr::UNSPECIFIED, 0));
        let place = (self.links)
            .bind(socket(libc::SOCK_STREAM), anywhere, false)
            .unwrap();
        self.links.listen(place, self.next_socket(), 8).unwrap();
        let port = self.links.here(place).unwrap().port();
        listens.send(Some(port)).unwrap();
        self.wait(place, BYTES, "the device's connection");
        let (link, whose) = self.links.accept(place, self.next_socket()).unwrap();
        assert_eq!(whose.ip(), IpAddr::from(DEVICE));
        assert_eq!(self.links.here(link), Some((COMPUTER, port).into()));
        let mut came = Vec::new();
        while came.len() < 14 {
            let state = self.wait(link, BYTES | ENDED, "what the device sends");
            assert_ne!(state & BYTES, 0, "{came:?}");
            let (from, count) = self.links.waiting(link);
            // SAFETY: the bytes stay until this side says `taken`.
            came.extend_from_slice(unsafe { std::slice::from_raw_parts(from, count) });
            self.links.taken(link, count);
        }
        assert_eq!(came, b"a file for you");
        let state = self.wait(link, SPACE | BROKEN, "room for the answer");
        assert_eq!(state & BROKEN, 0);
        let (to, room) = self.links.space(link);
        assert!(room >= 6);
        // SAFETY: the room is this side's until it says `sent`.
        unsafe { std::ptr::copy_nonoverlapping(b"thanks".as_ptr(), to, 6) };
        self.links.sent(link, 6);
    }

    /// An app that looks for devices, as one that casts to a television does.
    fn finds(&self) {
        // SAFETY: a name that ends in zero.
        let network = unsafe { libc::if_nametoindex(c"lan".as_ptr()) };
        assert_ne!(network, 0);
        let at = SocketAddr::from((Ipv4Addr::UNSPECIFIED, MDNS_PORT));
        let wanted = Wanted {
            exact: true,
            shared: true,
            ..Default::default()
        };
        let link = (self.links)
            .datagrams(socket(libc::SOCK_DGRAM), at, wanted)
            .unwrap();
        self.links.group(link, MDNS.into(), network, true).unwrap();
        self.links.set(
            link,
            Setting::Group(Group {
                ipv6: false,
                network,
                hops: 255,
                here: true,
            }),
        );
        let to = SocketAddr::from((MDNS, MDNS_PORT));
        self.links.send(link, Some(to), QUERY).unwrap();
        for way in ["to the group", "to the one that asked"] {
            let (answer, from) = self.hears(link, &format!("the device's answer {way}"));
            assert_eq!(answer, ANSWER, "the answer {way}");
            assert_eq!(from, SocketAddr::from((DEVICE, MDNS_PORT)));
        }
        self.links.close(link);
    }

    /// An app at a port that a program of the computer has at localhost: the app has it at each of
    /// the computer's addresses, also at one that comes later, and hears what goes to everybody.
    fn is_beside_a_program_at_localhost(&self) {
        let make = |kind| -> Option<Make<'static>> {
            let made = move |_: bool| Ok(socket(kind));
            Some(Make {
                now: Box::new(made),
                later: Arc::new(move |ipv6, done: Done| done(made(ipv6))),
            })
        };
        // As the kernel does when it hears that the networks changed.
        let changed = || {
            self.links.networks_changed();
            let mut numbers = [0; 4];
            let count = self.links.wanted(&mut numbers);
            for &number in &numbers[..count] {
                let kind = |datagrams| match datagrams {
                    true => libc::SOCK_DGRAM,
                    false => libc::SOCK_STREAM,
                };
                (self.links)
                    .adopt(number, 1, |it| Ok(make(kind(it)).unwrap().later))
                    .unwrap();
            }
        };
        let taken = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let udp = taken.local_addr().unwrap().port();
        let every = SocketAddr::from((Ipv4Addr::UNSPECIFIED, udp));
        let exact = Wanted {
            exact: true,
            ..Wanted::default()
        };
        let kind = libc::SOCK_DGRAM;
        let link = (self.links)
            .datagrams_with(socket(kind), every, exact, || make(kind))
            .unwrap();

        // It hears of the networks after that one, so once it is at an address both are.
        let held = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = held.local_addr().unwrap().port();
        let every = SocketAddr::from((Ipv4Addr::UNSPECIFIED, port));
        let kind = libc::SOCK_STREAM;
        let place = (self.links)
            .bind_with(socket(kind), every, false, || make(kind))
            .unwrap();
        self.links.listen(place, None, 8).unwrap();

        let (tell, told) = channel();
        let tell = Mutex::new(tell);
        let _networks = Networks::new(move || {
            let _ = tell.lock().unwrap().send(());
        });
        let comes = |ip: Ipv4Addr| {
            let stream = TcpStream::connect((ip, port)).ok()?;
            self.wait(place, BYTES, &format!("the connection to {ip}"));
            let (link, whose) = self.links.accept(place, None).unwrap();
            assert_eq!(whose, stream.local_addr().unwrap());
            self.links.close(link);
            Some(())
        };
        // The networks change more than once, and not each time is it that address.
        let comes_at_last = |ip: Ipv4Addr| {
            let begun = Instant::now();
            while comes(ip).is_none() {
                let left = SOON.saturating_sub(begun.elapsed());
                let told = !left.is_zero() && told.recv_timeout(left).is_ok();
                assert!(told, "within {SOON:?} the guest was not at {ip}");
                changed();
            }
        };
        comes(COMPUTER).expect("the first address");
        assert!(comes(SECOND).is_none());
        ip(&format!("address add {SECOND}/24 dev lan"));
        comes_at_last(SECOND);
        comes(COMPUTER).expect("the first address stays");

        let sender = UdpSocket::bind((COMPUTER, 0)).unwrap();
        sender.set_broadcast(true).unwrap();
        let network = Ipv4Addr::new(10, 77, 0, 255);
        let group = Ipv4Addr::new(239, 255, 77, 78);
        // SAFETY: a name that ends in zero.
        let index = unsafe { libc::if_nametoindex(c"lan".as_ptr()) };
        // The kernel names the thread that asks, whose process makes the socket for the group.
        let now = |_: bool| Ok(socket(libc::SOCK_DGRAM));
        let member = |join| (self.links).group_with(link, group.into(), index, join, Some(&now));
        member(true).unwrap();
        for ip in [SECOND, Ipv4Addr::BROADCAST, network, group, COMPUTER] {
            // Each is heard once, before anything that is sent after it.
            sender
                .send_to(ip.to_string().as_bytes(), (ip, udp))
                .unwrap();
            let heard = self.hears(link, &format!("the datagram to {ip}"));
            assert_eq!(heard.0, ip.to_string().as_bytes());
        }
        member(false).unwrap();
        sender.send_to(b"group", (group, udp)).unwrap();
        sender.send_to(b"one", (COMPUTER, udp)).unwrap();
        let heard = self.hears(link, "the datagram after the group's");
        assert_eq!(heard.0, b"one");

        // While the address is gone and back the guest goes on at the other.
        ip(&format!("address del {SECOND}/24 dev lan"));
        comes(COMPUTER).expect("the first address stays");
        ip(&format!("address add {SECOND}/24 dev lan"));
        comes_at_last(SECOND);
        self.links.close(link);
        self.links.close(place);
    }
}

#[test]
fn fr28_android_apps_find_and_serve_lan_devices_through_the_host() {
    // SAFETY: a plain call.
    if unsafe { libc::geteuid() } != 0 {
        eprintln!("this test needs the computer's administrator (sudo): not run");
        return;
    }
    let (tell, told) = channel();
    let (listens, port) = channel();
    let other = std::thread::spawn(move || device(tell, port));
    let its_network = told.recv_timeout(SOON).unwrap();
    own_network();
    ip(&format!(
        "link add lan type veth peer name lan netns {its_network}"
    ));
    up(COMPUTER);
    listens.send(None).unwrap();
    told.recv_timeout(SOON).expect("the device is up");

    let guest = Guest::new();
    // First, as a connection waits for the cable to be ready and a datagram does not.
    guest.serves(&listens);
    guest.finds();
    guest.is_beside_a_program_at_localhost();
    drop(listens);
    other.join().unwrap();
}
