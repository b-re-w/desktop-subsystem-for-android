//! The kernel's process asks the service which program a process runs from, over the in-memory
//! transport.

use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use dsx_protocol::guest_programs::{ask, serve, Said, Sayings};
use dsx_protocol::host_api::types::GuestProgram;
use dsx_transport::memory::connection_pair;
use dsx_transport::Connection;

const BUILD: &str = "test";
const WAIT: Duration = Duration::from_secs(10);

fn wants(name: &str) -> Said {
    Said::Wants(name.into())
}

#[test]
fn fr37_the_service_answers_each_question_of_the_kernels_process() {
    let (process, service) = connection_pair();
    let sayings = Sayings::default();
    // Asked before the service is there.
    assert!(sayings.say(wants("org.example.one")));
    let says = sayings.clone();
    let (answers, answered) = mpsc::channel();
    let asking = thread::spawn(move || {
        let mut answered = |program: GuestProgram| answers.send(program).unwrap();
        ask(Box::new(process), BUILD, &says, &mut answered, &|_| {});
    });
    let (heard, hearing) = mpsc::channel();
    let serving = thread::spawn(move || {
        let mut number = 0;
        let mut answer = |said: Said| {
            heard.send(said.clone()).unwrap();
            number += 1;
            match said {
                Said::Wants(name) => GuestProgram {
                    program: format!("{name}.exe"),
                    name,
                    number,
                    ..GuestProgram::default()
                },
                Said::Ended(_) => GuestProgram::default(),
            }
        };
        serve(Box::new(service), BUILD, &mut answer, &|_| {});
    });
    let one = answered.recv_timeout(WAIT).unwrap();
    assert_eq!(
        (&*one.name, &*one.program),
        ("org.example.one", "org.example.one.exe")
    );
    assert!(sayings.say(Said::Ended(one.number)));
    assert!(sayings.say(wants("org.example.two")));
    let two = answered.recv_timeout(WAIT).unwrap();
    assert_eq!(two.program, "org.example.two.exe");
    let all: Vec<_> = (0..3)
        .map(|_| hearing.recv_timeout(WAIT).unwrap())
        .collect();
    assert_eq!(
        all,
        [
            wants("org.example.one"),
            Said::Ended(1),
            wants("org.example.two")
        ]
    );
    sayings.end();
    asking.join().unwrap();
    serving.join().unwrap();
}

#[test]
fn nfr5_a_service_that_dies_while_it_is_asked_ends_the_wait() {
    let (process, mut service) = connection_pair();
    let sayings = Sayings::default();
    assert!(sayings.say(wants("org.example.one")));
    let says = sayings.clone();
    let asking = thread::spawn(move || {
        let mut answered = |_| panic!("nobody answered");
        ask(Box::new(process), BUILD, &says, &mut answered, &|_| {});
    });
    // The handshake goes unanswered too.
    service.close();
    asking.join().unwrap();
    // Whoever asks from here on hears at once that nobody answers.
    assert!(!sayings.say(wants("org.example.two")));
}
