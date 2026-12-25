//! The network rows of the network page in DSA Settings for Linux, without a display: what
//! connects this computer, its DNS servers, and the ports Android's apps listen on.

use dsa_settings_linux::model::{Network, Settings};
use dsa_settings_linux::view;
use serde_json::json;

fn network(network: serde_json::Value) -> Option<Network> {
    Settings::read(&json!({ "render_gpu": "display", "network": network })).network
}

fn on(connection: &str) -> Option<Network> {
    network(json!({
        "mode": "host", "connection": connection,
        "dns_servers": ["192.168.0.1", "2001:db8::53"]
    }))
}

#[test]
fn fr28_the_network_page_shows_what_connects_this_computer() {
    for (connection, text) in [
        ("ethernet", "Ethernet"),
        ("wifi", "Wi-Fi"),
        ("cellular", "Mobile data"),
        ("none", "Not connected"),
    ] {
        let network = on(connection);
        assert_eq!(view::network_connection_text(network.as_ref()), text);
        assert!(view::has_network_details(network.as_ref()));
    }
}

#[test]
fn fr28_the_network_page_shows_the_dns_servers() {
    let network = on("wifi").unwrap();
    assert_eq!(
        view::list_or_none(&network.dns_servers),
        "192.168.0.1, 2001:db8::53"
    );
    let none = self::network(json!({ "mode": "host", "connection": "none" })).unwrap();
    assert_eq!(view::list_or_none(&none.dns_servers), "None");
}

#[test]
fn fr28_the_network_page_lists_each_port_with_its_app_and_says_where_it_is_reached() {
    let port = |port: u32, changes: serde_json::Value| {
        let mut json = json!({
            "port": port, "owner": "com.example.notes", "name": "Notes", "listening": true,
            "open": false, "host_port": port, "taken": false, "changeable": true
        });
        for (key, value) in changes.as_object().unwrap() {
            json[key] = value.clone();
        }
        json
    };
    let ports = [
        port(8080, json!({})),
        port(8081, json!({ "open": true, "host_port": 9090 })),
        port(8082, json!({ "open": true, "taken": true })),
        port(8083, json!({ "open": true, "listening": false })),
        port(8084, json!({ "changeable": false })),
        port(
            8085,
            json!({ "changeable": false, "owner": "", "name": "" }),
        ),
        port(8086, json!({ "name": "One, Two", "shared": true })),
        port(5353, json!({ "udp": true })),
    ];
    let shown = network(json!({ "mode": "host", "connection": "wifi", "ports": ports }));
    assert!(view::shows_ports(shown.as_ref()));
    let shown = shown.unwrap();
    let states: Vec<String> = shown.ports.iter().map(view::port_state).collect();
    assert_eq!(
        states,
        [
            "Closed",
            "Open at localhost:9090",
            "Not open: something else uses localhost:8082. Choose another port.",
            "Opens at localhost:8083 when the app listens again",
            "The app does not listen at localhost, so this port cannot be opened.",
            "It is not known which app this is, so its port cannot be opened.",
            "Closed\nThe switch is for all of these apps, as they share one Android user.",
            "Closed",
        ]
    );
    assert_eq!(view::port_title(&shown.ports[0]), "Notes, port 8080 (TCP)");
    assert_eq!(view::port_title(&shown.ports[7]), "Notes, port 5353 (UDP)");
    assert_eq!(
        view::port_title(&shown.ports[5]),
        "Unknown Android program, port 8085 (TCP)"
    );

    // Android does not run: only what the user changed is listed.
    let off = |ports: serde_json::Value| network(json!({ "mode": "off", "ports": ports }));
    assert!(!view::shows_ports(off(json!([])).as_ref()));
    assert!(view::shows_ports(
        off(json!([port(
            8080,
            json!({ "open": true, "listening": false })
        )]))
        .as_ref()
    ));
}

#[test]
fn fr28_only_a_port_number_is_taken_from_the_ports_field() {
    assert_eq!(view::typed_port(" 9090 "), Some(9090));
    for typed in ["", "0", "65536", "+80", "http", "99999999999999999999999"] {
        assert_eq!(view::typed_port(typed), None, "{typed}");
    }
}

#[test]
fn fr28_without_a_network_the_page_says_why_and_shows_no_empty_rows() {
    let off = network(json!({ "mode": "off" }));
    assert_eq!(
        view::network_connection_text(off.as_ref()),
        "Android is not running, so it has no network yet."
    );
    assert!(!view::has_network_details(off.as_ref()));
    assert!(!view::has_network_details(None));
    assert_eq!(
        view::network_connection_text(None),
        "The DSA service does not report the network. Update DSA to see it."
    );
}

#[test]
fn fr28_the_network_texts_are_translated() {
    for language in [
        "ko", "ja", "zh_CN", "zh_TW", "es", "fr", "de", "pt_BR", "ru", "it", "vi", "id", "tr",
    ] {
        let path = format!("{}/po/{language}.po", env!("CARGO_MANIFEST_DIR"));
        let po = std::fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("{path}: {e}"))
            .replace("\r\n", "\n");
        for text in [
            "Connection",
            "DNS",
            "Ports apps are listening on",
            "Programs outside Android reach an open port at localhost. Each port is closed until you open it, and your choice is kept until the app is uninstalled. Closing a port refuses new connections; connections that are already open go on.",
            "No app listens on a port now.",
            "{0}, port {1}",
            "Unknown Android program",
            "Open at {0}",
            "Closed",
            "Not open: something else uses {0}. Choose another port.",
            "Opens at {0} when the app listens again",
            "The app does not listen at localhost, so this port cannot be opened.",
            "It is not known which app this is, so its port cannot be opened.",
            "The switch is for all of these apps, as they share one Android user.",
            "Port at localhost",
            "Ethernet",
            "Wi-Fi",
            "Mobile data",
            "Not connected",
        ] {
            let id = format!("msgid \"{text}\"\nmsgstr \"");
            let at = po
                .find(&id)
                .unwrap_or_else(|| panic!("{language}.po lacks {text}"));
            assert!(
                !po[at + id.len()..].starts_with('"'),
                "{language}.po leaves {text} untranslated"
            );
        }
    }
}
