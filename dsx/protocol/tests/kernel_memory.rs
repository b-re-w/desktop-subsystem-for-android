//! The service asks the kernel's process what the guest's memory is, and the process answers,
//! over the in-memory transport.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::thread;

use dsx_protocol::host_api::types::{GuestProcess, KernelMemory, LocalhostPort, LocalhostPorts};
use dsx_protocol::kernel_memory::{accept, answer, ask, tell_localhost_ports};
use dsx_transport::memory::connection_pair;
use dsx_transport::Connection;

const BUILD: &str = "test";

fn said(in_use_kb: u64) -> KernelMemory {
    KernelMemory {
        in_use_kb: Some(in_use_kb),
        processes: vec![GuestProcess {
            pid: 40,
            guest_pid: 1200,
            uid: 10_123,
            name: "com.example.notes".into(),
            oom_score_adj: -800,
        }],
        ..Default::default()
    }
}

#[test]
fn nfr1_the_kernels_process_answers_what_is_so_each_time_it_is_asked() {
    let (process, mut service) = connection_pair();
    let asked = AtomicU64::new(0);
    let answering = thread::spawn(move || {
        let now = || said(asked.fetch_add(1, Ordering::Relaxed));
        answer(Box::new(process), BUILD, &now, &|_| {}, &|_| {});
    });
    accept(&mut service, BUILD).unwrap();
    for time in 0..2 {
        assert_eq!(ask(&mut service).unwrap(), said(time));
    }
    // The process ends its answers when the service lets go of the connection.
    service.close();
    answering.join().unwrap();
}

#[test]
fn nfr1_a_process_that_is_gone_answers_nothing() {
    let (process, mut service) = connection_pair();
    let answering = thread::spawn(move || {
        answer(Box::new(process), BUILD, &|| said(0), &|_| {}, &|_| {});
    });
    accept(&mut service, BUILD).unwrap();
    service.close();
    answering.join().unwrap();
    assert!(ask(&mut service).is_err());
}

#[test]
fn fr28_the_kernels_process_hears_each_rule_for_the_ports_between_the_questions() {
    let (process, mut service) = connection_pair();
    let (heard, hearing) = mpsc::channel();
    let answering = thread::spawn(move || {
        let ports = |rule| heard.send(rule).unwrap();
        answer(Box::new(process), BUILD, &|| said(0), &ports, &|_| {});
    });
    accept(&mut service, BUILD).unwrap();
    let open = LocalhostPorts {
        open_by_default: false,
        ports: vec![LocalhostPort {
            uid: 10_123,
            port: 8080,
            open: true,
            host_port: 9090,
            ..Default::default()
        }],
    };
    let mut sender = service.try_clone_sender().unwrap();
    for rule in [open, LocalhostPorts::default()] {
        tell_localhost_ports(&mut *sender, rule.clone()).unwrap();
        assert_eq!(hearing.recv().unwrap(), rule);
        assert_eq!(ask(&mut service).unwrap(), said(0));
    }
    drop(sender);
    service.close();
    answering.join().unwrap();
}
