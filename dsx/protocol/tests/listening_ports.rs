//! The kernel's process tells the service where the guest's programs listen, over the in-memory
//! transport.

use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use dsx_protocol::host_api::types::ListeningPort;
use dsx_protocol::listening_ports::{hear, tell, Latest};
use dsx_transport::memory::connection_pair;

const BUILD: &str = "test";

fn at(port: u32, uid: u32) -> ListeningPort {
    ListeningPort {
        port,
        uid,
        ..ListeningPort::default()
    }
}

#[test]
fn fr28_the_service_hears_each_change_of_the_listening_ports() {
    let (process, service) = connection_pair();
    let latest = Latest::default();
    // Known before the service is there.
    latest.set(vec![at(8080, 10_123)]);
    let news = latest.clone();
    let telling = thread::spawn(move || tell(Box::new(process), BUILD, &news, &|_| {}));
    let (heard, hearing) = mpsc::channel();
    let service = thread::spawn(move || {
        let mut heard = |ports| heard.send(ports).unwrap();
        hear(Box::new(service), BUILD, &mut heard, &|_| {});
    });
    let wait = Duration::from_secs(10);
    assert_eq!(hearing.recv_timeout(wait), Ok(vec![at(8080, 10_123)]));
    latest.set(Vec::new());
    assert_eq!(hearing.recv_timeout(wait), Ok(Vec::new()));
    latest.end();
    telling.join().unwrap();
    service.join().unwrap();
}
