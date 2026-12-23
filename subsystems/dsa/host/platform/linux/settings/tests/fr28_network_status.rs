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
        "dns_servers": ["192.168.0.1", "2001:db8::53"], "listening_ports": [8080, 9090]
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
fn fr28_the_network_page_shows_the_ports_apps_listen_on() {
    let network = on("ethernet").unwrap();
    assert_eq!(view::list_or_none(&network.listening_ports), "8080, 9090");
    let none = self::network(json!({ "mode": "host", "connection": "wifi" })).unwrap();
    assert_eq!(view::list_or_none(&none.listening_ports), "None");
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
