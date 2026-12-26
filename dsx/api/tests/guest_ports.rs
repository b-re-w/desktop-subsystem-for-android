//! What a user chose for the guest's ports at the host's localhost, and the list and the rule
//! made of it.

use dsx_api::guest_ports::{asked, rows, rule, Choice, Choices, Listener, Port, Whose};
use dsx_protocol::host_api::types::{GuestPort, LocalhostPort, SetGuestPort};

const NOTES: &str = "com.example.notes";
const MAPS: &str = "com.example.maps";

fn open(host_port: Option<u16>) -> Choice {
    Choice {
        open: true,
        host_port,
    }
}

fn at_localhost(owner: &str, port: u16) -> Listener {
    Listener {
        port,
        udp: false,
        owner: owner.into(),
        name: format!("The app {owner}"),
        at_localhost: true,
        taken: false,
    }
}

fn shown(listening: Vec<Listener>, choices: &Choices, open_by_default: bool) -> Vec<GuestPort> {
    rows(listening, choices, open_by_default, |it| {
        format!("The app {it}")
    })
}

#[test]
fn fr28_a_choice_is_kept_by_owner_and_port_and_forgotten_when_it_is_the_default() {
    let mut choices = Choices::default();
    choices.set(NOTES, 8080, open(None), false);
    choices.set(NOTES, 9090, open(Some(9191)), false);
    assert_eq!(choices.get(NOTES, 8080), Some(open(None)));
    assert_eq!(choices.get(MAPS, 8080), None, "another app's port");
    let text = serde_json::to_string(&choices).unwrap();
    assert_eq!(serde_json::from_str::<Choices>(&text).unwrap(), choices);

    // Closed again with another port of the host: the number is still the user's.
    let closed = Choice {
        open: false,
        host_port: Some(9191),
    };
    choices.set(NOTES, 9090, closed, false);
    assert_eq!(choices.get(NOTES, 9090), Some(closed));
    choices.set(NOTES, 9090, Choice::default_of(false), false);
    choices.set(NOTES, 8080, Choice::default_of(false), false);
    assert!(choices.is_empty());

    // Where ports are open by default, a closed one is what is kept.
    choices.set("ubuntu", 3000, Choice::default_of(true), true);
    assert!(choices.is_empty());
    choices.set("ubuntu", 3000, Choice::default_of(false), true);
    assert_eq!(choices.of("ubuntu").count(), 1);
    assert!(choices.forget("ubuntu"));
    assert!(choices.is_empty());
}

#[test]
fn x_fr7_a_port_of_udp_has_its_own_choice_and_a_number_that_was_kept_alone_is_of_tcp() {
    let old = r#"{"ubuntu":{"53":{"open":false}}}"#;
    let mut choices: Choices = serde_json::from_str(old).unwrap();
    let closed = Choice::default_of(false);
    let udp = Port {
        number: 53,
        udp: true,
    };
    assert_eq!(choices.get("ubuntu", 53), Some(closed));
    assert_eq!(choices.get("ubuntu", udp), None);
    // What has none of UDP is kept as it was.
    assert_eq!(serde_json::to_string(&choices).unwrap(), old);

    choices.set("ubuntu", udp, open(Some(5353)), true);
    assert_eq!(choices.get("ubuntu", 53), Some(closed));
    let text = serde_json::to_string(&choices).unwrap();
    assert!(text.contains(r#""53/udp":"#), "{text}");
    assert_eq!(serde_json::from_str::<Choices>(&text).unwrap(), choices);

    // One server at each, in one row each.
    let server = |udp| Listener {
        udp,
        ..at_localhost("ubuntu", 53)
    };
    let list = shown(vec![server(true), server(false)], &choices, true);
    let list: Vec<_> = (list.iter())
        .map(|it| (it.port, it.udp, it.open, it.host_port))
        .collect();
    assert_eq!(list, [(53, false, false, 53), (53, true, true, 5353)]);

    let chosen = (choices.iter()).map(|(id, port, it)| (Whose::Group(id.into()), port, it));
    let ports = rule(chosen, true).ports;
    let ports: Vec<_> = (ports.iter())
        .map(|it| (it.port, it.udp, it.open, it.host_port))
        .collect();
    assert_eq!(ports, [(53, false, false, 53), (53, true, true, 5353)]);

    let set = SetGuestPort {
        owner: "ubuntu".into(),
        port: 53,
        open: true,
        host_port: 5353,
        udp: true,
    };
    assert_eq!(asked(&set), Ok((udp, open(Some(5353)))));
}

#[test]
fn x_fr7_a_port_is_written_with_its_protocol() {
    let port = |number, udp| Ok(Port { number, udp });
    assert_eq!("3000".parse(), port(3000, false));
    assert_eq!("3000/tcp".parse(), port(3000, false));
    assert_eq!("3000/udp".parse(), port(3000, true));
    for wrong in [
        "",
        "0",
        "0/udp",
        "65536",
        "/udp",
        "3000/",
        "3000/sctp",
        "3000 ",
    ] {
        assert!(wrong.parse::<Port>().is_err(), "{wrong}");
    }
}

#[test]
fn fr28_a_request_with_a_number_that_is_no_port_is_refused() {
    let set = |port, host_port| SetGuestPort {
        owner: NOTES.into(),
        port,
        open: true,
        host_port,
        udp: false,
    };
    assert_eq!(asked(&set(8080, 0)), Ok((8080.into(), open(None))));
    assert_eq!(asked(&set(8080, 8080)), Ok((8080.into(), open(None))));
    assert_eq!(asked(&set(8080, 9090)), Ok((8080.into(), open(Some(9090)))));
    for wrong in [set(0, 0), set(65_536, 0), set(8080, 65_536)] {
        assert!(asked(&wrong).is_err(), "{wrong:?}");
    }
}

#[test]
fn fr28_a_port_is_listed_once_for_each_owner_with_what_was_chosen() {
    let mut choices = Choices::default();
    choices.set(NOTES, 8080, open(Some(9090)), false);
    let taken = Listener {
        taken: true,
        ..at_localhost(NOTES, 8080)
    };
    let elsewhere = Listener {
        at_localhost: false,
        ..at_localhost(NOTES, 7000)
    };
    let nobodys = Listener {
        owner: String::new(),
        name: String::new(),
        ..at_localhost("", 53)
    };
    // IPv4 and IPv6 of one server.
    let list = shown(
        vec![
            nobodys,
            at_localhost(NOTES, 8080),
            taken,
            at_localhost(MAPS, 8080),
            elsewhere,
        ],
        &choices,
        false,
    );
    let row = |port: u32, owner: &str| GuestPort {
        port,
        owner: owner.into(),
        name: format!("The app {owner}"),
        listening: true,
        open: false,
        host_port: port,
        taken: false,
        changeable: true,
        shared: false,
        udp: false,
    };
    let expected = [
        row(8080, MAPS),
        GuestPort {
            changeable: false,
            ..row(7000, NOTES)
        },
        GuestPort {
            open: true,
            host_port: 9090,
            taken: true,
            ..row(8080, NOTES)
        },
        GuestPort {
            name: String::new(),
            changeable: false,
            ..row(53, "")
        },
    ];
    assert_eq!(list, expected);
}

#[test]
fn fr28_a_changed_port_stays_listed_while_its_server_is_off() {
    let mut choices = Choices::default();
    choices.set(NOTES, 8080, open(None), false);
    let list = shown(Vec::new(), &choices, false);
    assert_eq!(list.len(), 1);
    assert!(!list[0].listening);
    assert!(list[0].open && list[0].changeable);
    assert_eq!(list[0].name, format!("The app {NOTES}"));
}

#[test]
fn fr28_the_rule_names_what_was_chosen_and_whose_it_is() {
    let user = Whose::User(10_123);
    let made = rule(
        [
            (user.clone(), 8080, open(Some(9090))),
            // Another app of the same user: the first counts.
            (user, 8080, open(None)),
            (
                Whose::Group("ubuntu".into()),
                3000,
                Choice::default_of(false),
            ),
        ],
        true,
    );
    assert!(made.open_by_default);
    assert_eq!(
        made.ports,
        [
            LocalhostPort {
                uid: 10_123,
                group: String::new(),
                port: 8080,
                open: true,
                host_port: 9090,
                udp: false,
            },
            LocalhostPort {
                uid: 0,
                group: "ubuntu".into(),
                port: 3000,
                open: false,
                host_port: 3000,
                udp: false,
            },
        ]
    );
}
