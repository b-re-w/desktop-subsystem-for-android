//! The system's resolver answering the guest's DNS queries, in the words of DNS.
#![cfg(any(target_os = "linux", target_os = "macos"))]

use dsx_names::host::SystemResolver;
use dsx_names::wire::{self, Name, Rcode, Rdata, TYPE_A, TYPE_AAAA};
use dsx_names::{answer, response_of, HostResolver};

fn ask(name: &str, qtype: u16) -> wire::Message {
    let query = wire::encode(&wire::query(
        0x2828,
        &Name::from_dotted(name).unwrap(),
        qtype,
    ));
    let answer = answer(&query, false, |_, question| {
        response_of(question, SystemResolver.resolve(question, &query))
    });
    wire::parse(&answer.expect("an answer")).unwrap()
}

#[test]
fn fr28_the_system_resolver_answers_a_name_from_the_hosts_file() {
    // localhost is in every hosts file, which DNS servers never answer from.
    let answer = ask("localhost", TYPE_A);
    assert_eq!(answer.id, 0x2828);
    assert_eq!(answer.rcode, Rcode::NoError, "{answer:?}");
    assert!(
        answer
            .answers
            .iter()
            .any(|r| r.rtype == TYPE_A && r.data == Rdata::Raw(vec![127, 0, 0, 1])),
        "{answer:?}"
    );
}

#[test]
fn fr28_a_name_that_exists_without_the_family_asked_is_not_nxdomain() {
    let v4 = ask("localhost", TYPE_A);
    let v6 = ask("localhost", TYPE_AAAA);
    assert_eq!(v4.rcode, Rcode::NoError);
    // ::1 may or may not be in the hosts file; either way the name exists.
    assert_ne!(v6.rcode, Rcode::NxDomain, "{v6:?}");
}
