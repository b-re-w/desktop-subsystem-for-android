//! The answers a program gets, from what a fake resolver in place of the operating system's gives.

use std::net::{Ipv4Addr, Ipv6Addr};

use dsx_names::wire::{
    self, Edns, Message, Name, Rcode, Rdata, Record, CLASS_IN, TYPE_A, TYPE_AAAA, TYPE_CNAME,
    TYPE_MX, TYPE_TXT,
};
use dsx_names::{response_of, HostResolver, Resolution};

fn name(text: &str) -> Name {
    Name::from_dotted(text).unwrap()
}

fn query_bytes(id: u16, text: &str, qtype: u16) -> Vec<u8> {
    wire::encode(&wire::query(id, &name(text), qtype))
}

/// A resolver that knows the names it is given, and no other.
#[derive(Default)]
struct FakeResolver {
    names: Vec<(Name, Resolution)>,
}

impl FakeResolver {
    fn with(mut self, text: &str, resolution: Resolution) -> Self {
        self.names.push((name(text), resolution));
        self
    }
}

impl HostResolver for FakeResolver {
    fn resolve(&self, question: &wire::Question, _query: &[u8]) -> Resolution {
        self.names
            .iter()
            .find(|(known, _)| known.same(&question.name))
            .map(|(_, resolution)| resolution.clone())
            .unwrap_or_else(Resolution::nxdomain)
    }
}

/// The bytes a program gets back for `query`, as a guest's host process makes them.
fn answered(resolver: &FakeResolver, query: &[u8], tcp: bool) -> Option<Vec<u8>> {
    dsx_names::answer(query, tcp, |question| {
        response_of(question, resolver.resolve(question, query))
    })
}

fn answer(resolver: &FakeResolver, query: &[u8], tcp: bool) -> Message {
    wire::parse(&answered(resolver, query, tcp).expect("an answer")).expect("a readable answer")
}

#[test]
fn fr28_a_query_reads_back_as_it_was_written() {
    let bytes = query_bytes(0x1234, "Host-Only.Example", TYPE_AAAA);
    let message = wire::parse(&bytes).unwrap();
    assert_eq!(message.id, 0x1234);
    assert!(message.recursion_desired());
    assert!(!message.is_response());
    assert_eq!(message.questions.len(), 1);
    assert_eq!(message.questions[0].name.to_dotted(), "Host-Only.Example");
    assert_eq!(message.questions[0].qtype, TYPE_AAAA);
    assert_eq!(message.questions[0].qclass, CLASS_IN);
    assert!(message.questions[0].name.same(&name("host-only.example")));
}

#[test]
fn fr28_names_are_compressed_and_compressed_names_are_followed() {
    let owner = name("www.example.com");
    let target = name("cdn.example.com");
    let mut response = wire::response_with(
        Rcode::NoError,
        vec![
            Record::with_name(&owner, TYPE_CNAME, 60, target.clone()),
            Record::a(&target, 30, Ipv4Addr::new(192, 0, 2, 7)),
        ],
        Vec::new(),
    );
    response.questions = wire::query(9, &owner, TYPE_A).questions;
    let bytes = wire::encode(&response);
    // The header, the question (17 + 4), the CNAME with its owner as a pointer and its target
    // as "cdn" and a pointer (2 + 10 + 6), and the A record under a pointer (2 + 10 + 4).
    assert_eq!(bytes.len(), 12 + 21 + 18 + 16);
    let read = wire::parse(&bytes).unwrap();
    assert_eq!(read.answers, response.answers);
    assert_eq!(read.questions, response.questions);
}

#[test]
fn fr28_a_message_with_a_pointer_loop_or_a_cut_is_refused() {
    let mut bytes = query_bytes(1, "a.example", TYPE_A);
    // The question's name becomes a pointer to itself.
    bytes[12] = 0xc0;
    bytes[13] = 12;
    assert!(wire::parse(&bytes).is_err());
    let bytes = query_bytes(1, "a.example", TYPE_A);
    for cut in 0..bytes.len() {
        assert!(wire::parse(&bytes[..cut]).is_err(), "cut at {cut}");
    }
    // A record whose stated length does not match its parts.
    let mut response = wire::response_with(
        Rcode::NoError,
        vec![Record::with_name(
            &name("a.example"),
            TYPE_CNAME,
            5,
            name("b.example"),
        )],
        Vec::new(),
    );
    response.questions = wire::query(1, &name("a.example"), TYPE_A).questions;
    let mut bytes = wire::encode(&response);
    let rdlength_at = bytes
        .windows(4)
        .rposition(|w| w == [0, 0, 0, 5])
        .map(|at| at + 4)
        .unwrap();
    bytes[rdlength_at + 1] += 1;
    bytes.push(0);
    assert!(wire::parse(&bytes).is_err());
}

#[test]
fn fr28_the_answer_carries_the_querys_id_question_and_records_with_their_ttls() {
    let resolver = FakeResolver::default().with(
        "host-only.example",
        Resolution::answers(vec![Record::a(
            &name("host-only.example"),
            1234,
            Ipv4Addr::new(198, 51, 100, 7),
        )]),
    );
    let response = answer(
        &resolver,
        &query_bytes(0xbeef, "HOST-ONLY.example", TYPE_A),
        false,
    );
    assert_eq!(response.id, 0xbeef);
    assert!(response.is_response());
    assert!(response.recursion_desired());
    assert_eq!(response.rcode, Rcode::NoError);
    assert_eq!(response.questions[0].name.to_dotted(), "HOST-ONLY.example");
    assert_eq!(response.answers.len(), 1);
    assert_eq!(response.answers[0].ttl, 1234);
    assert_eq!(response.answers[0].data, Rdata::Raw(vec![198, 51, 100, 7]));
}

#[test]
fn fr28_a_name_the_host_blocks_is_nxdomain_and_a_failure_is_servfail() {
    let resolver = FakeResolver::default()
        .with("blocked.example", Resolution::nxdomain())
        .with("broken.example", Resolution::Failed("no network".into()))
        .with("v4-only.example", Resolution::no_data());
    assert_eq!(
        answer(&resolver, &query_bytes(1, "blocked.example", TYPE_A), false).rcode,
        Rcode::NxDomain
    );
    assert_eq!(
        answer(&resolver, &query_bytes(2, "broken.example", TYPE_A), false).rcode,
        Rcode::ServFail
    );
    let empty = answer(
        &resolver,
        &query_bytes(3, "v4-only.example", TYPE_AAAA),
        false,
    );
    assert_eq!(empty.rcode, Rcode::NoError);
    assert!(empty.answers.is_empty());
}

#[test]
fn fr28_a_whole_response_from_the_resolver_keeps_its_cname_chain_and_aaaa_records() {
    let owner = name("www.example.net");
    let middle = name("edge.example.net");
    let last = name("node.cdn.example");
    let mut upstream = wire::response_with(
        Rcode::NoError,
        vec![
            Record::with_name(&owner, TYPE_CNAME, 300, middle.clone()),
            Record::with_name(&middle, TYPE_CNAME, 120, last.clone()),
            Record::aaaa(&last, 20, "2001:db8::7".parse::<Ipv6Addr>().unwrap()),
        ],
        Vec::new(),
    );
    upstream.id = 777;
    upstream.questions = wire::query(777, &owner, TYPE_AAAA).questions;
    let resolver = FakeResolver::default().with(
        "www.example.net",
        Resolution::Message(wire::encode(&upstream)),
    );
    let response = answer(
        &resolver,
        &query_bytes(5, "www.example.net", TYPE_AAAA),
        false,
    );
    assert_eq!(response.id, 5);
    assert_eq!(response.answers, upstream.answers);
}

#[test]
fn fr28_a_response_to_another_question_is_servfail() {
    let mut upstream = wire::response_with(Rcode::NoError, Vec::new(), Vec::new());
    upstream.questions = wire::query(1, &name("other.example"), TYPE_A).questions;
    let resolver = FakeResolver::default().with(
        "asked.example",
        Resolution::Message(wire::encode(&upstream)),
    );
    assert_eq!(
        answer(&resolver, &query_bytes(1, "asked.example", TYPE_A), false).rcode,
        Rcode::ServFail
    );
}

#[test]
fn fr28_a_large_udp_answer_is_truncated_and_comes_whole_over_tcp() {
    let owner = name("many.example");
    let records: Vec<Record> = (0..60)
        .map(|i| Record::a(&owner, 60, Ipv4Addr::new(203, 0, 113, i)))
        .collect();
    let resolver = FakeResolver::default().with("many.example", Resolution::answers(records));
    let query = query_bytes(8, "many.example", TYPE_A);
    let udp = answered(&resolver, &query, false).unwrap();
    assert!(udp.len() <= wire::CLASSIC_UDP_LIMIT);
    let udp = wire::parse(&udp).unwrap();
    assert!(udp.truncated());
    assert_eq!(udp.questions.len(), 1);
    assert!(udp.answers.is_empty());
    let tcp = answer(&resolver, &query, true);
    assert!(!tcp.truncated());
    assert_eq!(tcp.answers.len(), 60);
}

#[test]
fn fr28_an_edns_query_gets_a_larger_udp_answer_and_an_edns_record() {
    let owner = name("many.example");
    let records: Vec<Record> = (0..60)
        .map(|i| Record::a(&owner, 60, Ipv4Addr::new(203, 0, 113, i)))
        .collect();
    let resolver = FakeResolver::default().with("many.example", Resolution::answers(records));
    let mut query = wire::query(4, &owner, TYPE_A);
    query.edns = Some(Edns {
        udp_size: 4096,
        dnssec_ok: false,
    });
    let response = answer(&resolver, &wire::encode(&query), false);
    assert!(!response.truncated());
    assert_eq!(response.answers.len(), 60);
    assert_eq!(response.edns.map(|e| e.udp_size), Some(wire::EDNS_UDP_SIZE));
}

#[test]
fn fr28_other_record_types_go_through_whole() {
    let owner = name("example.org");
    let txt = Record {
        name: owner.clone(),
        rtype: TYPE_TXT,
        class: CLASS_IN,
        ttl: 60,
        data: Rdata::Raw(b"\x0bhello world".to_vec()),
    };
    let mx = Record {
        name: owner.clone(),
        rtype: TYPE_MX,
        class: CLASS_IN,
        ttl: 60,
        data: Rdata::Mx {
            preference: 10,
            exchange: name("mail.example.org"),
        },
    };
    let mut upstream = wire::response_with(Rcode::NoError, vec![txt, mx], Vec::new());
    upstream.questions = wire::query(1, &owner, TYPE_TXT).questions;
    let read = wire::parse(&wire::encode(&upstream)).unwrap();
    assert_eq!(read.answers, upstream.answers);
}

#[test]
fn fr28_a_query_that_cannot_be_read_gets_formerr_and_a_non_query_gets_nothing() {
    let resolver = FakeResolver::default();
    let mut bytes = query_bytes(0x4242, "x.example", TYPE_A);
    bytes.truncate(wire::HEADER_LEN + 3);
    let answer = wire::parse(&answered(&resolver, &bytes, false).unwrap()).unwrap();
    assert_eq!(answer.id, 0x4242);
    assert_eq!(answer.rcode, Rcode::FormErr);
    assert!(answered(&resolver, &bytes[..5], false).is_none());
    let mut response = wire::query(1, &name("x.example"), TYPE_A);
    response.flags |= 0x8000;
    assert!(answered(&resolver, &wire::encode(&response), false).is_none());
}
