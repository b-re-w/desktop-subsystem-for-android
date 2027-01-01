//! Whether the guest uses a stream while it records. In a program of its own: every stream of a process
//! counts.

use dsx_hal::audio::{
    in_use, plays, serve_stream, AudioDevice, CaptureSink, Playback, Recording, SharedBuffer,
};
use dsx_protocol::control::envelope::Body;
use dsx_protocol::control::{AudioInputOpen, AudioSampleFormat, Envelope, Role};
use dsx_protocol::handshake::local_hello;
use dsx_protocol::{decode, encode};
use dsx_transport::{memory, Connection, Connector, Listener};
use std::thread;
use std::time::Duration;

const WAIT: Duration = Duration::from_secs(10);

struct Microphone;

/// It holds the sink, as a device does that has nothing to say yet.
struct Records(#[allow(dead_code)] CaptureSink);

impl Recording for Records {
    fn device_frames(&self) -> u32 {
        0
    }
}

impl AudioDevice for Microphone {
    fn play(&self, _name: &str, _source: SharedBuffer) -> Result<Box<dyn Playback>, String> {
        Err("it only records".into())
    }

    fn record(&self, _name: &str, sink: CaptureSink) -> Result<Box<dyn Recording>, String> {
        Ok(Box::new(Records(sink)))
    }
}

fn send(guest: &mut dyn Connection, body: Body) {
    guest.send(&encode(&Envelope { body: Some(body) })).unwrap();
}

fn answer(guest: &mut dyn Connection) -> Option<Body> {
    decode(&guest.recv(Some(WAIT)).unwrap()).unwrap().body
}

#[test]
fn nfr1_a_stream_that_records_is_in_use_until_the_guest_closes_it() {
    let (mut listener, mut connector) = memory::pair();
    let mut guest = connector.connect(WAIT).unwrap();
    let mut host = listener.accept(Some(WAIT)).unwrap();
    let served = thread::spawn(move || {
        serve_stream(host.as_mut(), &Microphone, "test", &|_: &str| {}).map(|_| ())
    });
    send(
        guest.as_mut(),
        Body::Hello(local_hello(Role::GuestAudio, "test")),
    );
    assert!(matches!(
        answer(guest.as_mut()),
        Some(Body::HelloAccepted(_))
    ));
    assert!(!in_use(), "nothing records yet");
    send(
        guest.as_mut(),
        Body::AudioInputOpen(AudioInputOpen {
            sample_rate: 48_000,
            channel_count: 2,
            format: AudioSampleFormat::S16le as i32,
            frames_per_burst: 960,
            name: "microphone".into(),
        }),
    );
    assert!(matches!(
        answer(guest.as_mut()),
        Some(Body::AudioInputOpened(_))
    ));
    assert!(in_use() && !plays());
    guest.close();
    served.join().unwrap().unwrap();
    assert!(!in_use());
}
