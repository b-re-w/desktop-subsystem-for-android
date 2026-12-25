//! The names Android resolves are the ones its host resolves, end to end on the real image: a
//! name that only the host's resolver knows (an entry the check adds to this computer's hosts
//! file, which no DNS server has) resolves in Android to the same address, and a name that does
//! not exist does not resolve.
//!
//! An app may also ask a DNS server of its own choosing. The host's resolver answers that too,
//! so the check asks an address nothing answers on (TEST-NET-1), over UDP and over TCP, from
//! the shell: only the kernel's own way to the host's resolver can bring the host's answer back.
//!
//! The connection Android's apps see is the host's too, whichever part of Android they ask: Wi-Fi
//! is on, and joined to the host's when the host is on one.
//!
//! It needs `sudo` without a password to add the hosts file entry, as CI's runners have.
#![cfg(target_os = "linux")]

mod boot_check;

use std::time::Duration;

use boot_check::adb::Adb;
use boot_check::host::{run_as_admin, Booted};
use dsa_protocol::host_api::types::HostConnectionKind;

/// The name only the runner's hosts file has, and its address (TEST-NET-2, never routed).
const HOST_ONLY: &str = "dsa-host-only.dns-check.test";
const HOST_ONLY_ADDRESS: &str = "198.51.100.7";
/// A name nothing resolves (RFC 6761 keeps `.invalid` from ever existing).
const NOWHERE: &str = "dsa-nowhere.invalid";
/// A DNS server address no server answers on (TEST-NET-1, RFC 5737, never routed): a query sent
/// there is answered only by the host's resolver in its place.
const NO_SERVER: &str = "192.0.2.1";

const BUDGET: Duration = Duration::from_secs(300);

/// The hosts file entry, added for the check and removed when it ends.
struct HostsEntry;

impl HostsEntry {
    fn add() -> Result<HostsEntry, String> {
        let line = format!("{HOST_ONLY_ADDRESS} {HOST_ONLY}");
        run_as_admin(&format!("printf '%s\\n' '{line}' >> /etc/hosts"))?;
        Ok(HostsEntry)
    }
}

impl Drop for HostsEntry {
    fn drop(&mut self) {
        // Written over, not replaced: a program that holds the file open sees the change.
        let _ = run_as_admin(&format!(
            "kept=$(grep -vF ' {HOST_ONLY}' /etc/hosts); printf '%s\\n' \"$kept\" > /etc/hosts"
        ));
    }
}

/// What Android's resolver gives for `name`: the address `ping` names, or `None` when it says
/// the host is unknown. `ping` resolves through netd like any app does.
fn resolve_in_android(adb: &Adb, name: &str) -> Result<Option<String>, String> {
    let output = adb.shell(&format!("ping -c 1 -W 1 {name} 2>&1; true"))?;
    if output.contains("unknown host") {
        return Ok(None);
    }
    let first = output
        .lines()
        .find(|l| l.starts_with("PING "))
        .ok_or_else(|| {
            format!("ping said neither an address nor an unknown host for {name}: {output}")
        })?;
    let address = first
        .split('(')
        .nth(1)
        .and_then(|rest| rest.split(')').next())
        .map(str::to_string);
    Ok(address)
}

/// A DNS query for the IPv4 address of `name`, as it goes on the wire (recursion desired).
fn dns_query(name: &str) -> Vec<u8> {
    // The ID, the flags, one question and no other records.
    let mut query = vec![0x44, 0x53, 0x01, 0x00, 0, 1, 0, 0, 0, 0, 0, 0];
    for label in name.split('.') {
        query.push(label.len() as u8);
        query.extend_from_slice(label.as_bytes());
    }
    // The root, type A, class IN.
    query.extend_from_slice(&[0, 0, 1, 0, 1]);
    query
}

/// `bytes` as `printf` writes them from octal escapes: the shell has no other way to make a
/// binary DNS query.
fn octal_escapes(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("\\{b:03o}")).collect()
}

/// The bytes `od -An -v -tx1` printed.
fn od_bytes(printed: &str) -> Vec<u8> {
    printed
        .split_whitespace()
        .filter_map(|hex| u8::from_str_radix(hex, 16).ok())
        .collect()
}

/// Whether a DNS answer (over TCP, after its two length bytes) answers [`dns_query`]'s ID and
/// carries `address`.
fn answers_with(answer: &[u8], address: &str) -> bool {
    let Ok(address) = address.parse::<std::net::Ipv4Addr>() else {
        return false;
    };
    let id = [0x44, 0x53];
    let carries = answer.windows(4).any(|w| w == address.octets());
    let answered = answer.windows(2).take(3).any(|w| w == id);
    answered && carries
}

/// Asks [`NO_SERVER`] for [`HOST_ONLY`] from the shell, over UDP or TCP, and returns the
/// answer's bytes: none unless the host's resolver answered.
fn ask_no_server(adb: &Adb, tcp: bool) -> Result<Vec<u8>, String> {
    let message = dns_query(HOST_ONLY);
    let query = if tcp {
        // DNS over TCP puts the message's length before it.
        let mut framed = (message.len() as u16).to_be_bytes().to_vec();
        framed.extend_from_slice(&message);
        framed
    } else {
        message
    };
    let udp = if tcp { "" } else { "-u " };
    // -w bounds the connection, -W an idle wait for the answer, -q the wait after the query is
    // sent: where nothing answers, the command ends after 3 s.
    let command = format!(
        "printf '{}' | nc {udp}-w 3 -W 3 -q 3 {NO_SERVER} 53 | od -An -v -tx1; true",
        octal_escapes(&query)
    );
    Ok(od_bytes(&adb.shell(&command)?))
}

#[test]
fn fr28_the_check_reads_the_hosts_answer_from_a_server_nothing_answers_on() {
    let query = dns_query(HOST_ONLY);
    // dsa-host-only.dns-check.test: 13, 9 and 4 letters, each with its length.
    assert_eq!(query.len(), 12 + 1 + 13 + 1 + 9 + 1 + 4 + 1 + 4);
    assert_eq!(&query[..2], &[0x44, 0x53]);
    assert_eq!(octal_escapes(&[0, 0x44, 255]), "\\000\\104\\377");
    // An answer: the header with the query's ID, the question, and an A record.
    let mut answer = vec![0x44, 0x53, 0x81, 0x80, 0, 1, 0, 1, 0, 0, 0, 0];
    answer.extend_from_slice(&query[12..]);
    answer.extend_from_slice(&[0xc0, 0x0c, 0, 1, 0, 1, 0, 0, 0, 60, 0, 4, 198, 51, 100, 7]);
    let printed: String = answer.iter().map(|b| format!(" {b:02x}")).collect();
    assert!(answers_with(&od_bytes(&printed), HOST_ONLY_ADDRESS));
    // Over TCP, after the length.
    let mut tcp = (answer.len() as u16).to_be_bytes().to_vec();
    tcp.extend_from_slice(&answer);
    assert!(answers_with(&tcp, HOST_ONLY_ADDRESS));
    // Nothing came back, or another address did.
    assert!(!answers_with(&[], HOST_ONLY_ADDRESS));
    assert!(!answers_with(&answer, "198.51.100.8"));
}

#[test]
fn fr28_android_resolves_names_through_the_host() {
    let Some(booted) = Booted::attach("dns", BUDGET) else {
        return;
    };
    let adb = &booted.adb;
    let _entry = HostsEntry::add().unwrap_or_else(|why| booted.fail(why));

    let resolved = match resolve_in_android(adb, HOST_ONLY) {
        Ok(Some(address)) => address,
        Ok(None) => booted.fail(format!(
            "{HOST_ONLY}, which only the host's hosts file has, did not resolve in Android"
        )),
        Err(why) => booted.fail(why),
    };
    if resolved != HOST_ONLY_ADDRESS {
        booted.fail(format!(
            "{HOST_ONLY} resolved to {resolved} in Android, not to the host's {HOST_ONLY_ADDRESS}"
        ));
    }
    eprintln!("{HOST_ONLY} resolved in Android to {resolved}, as the host's resolver says");

    match resolve_in_android(adb, NOWHERE) {
        Ok(None) => eprintln!("{NOWHERE} does not resolve in Android either"),
        Ok(Some(address)) => booted.fail(format!(
            "{NOWHERE}, which the host's resolver does not know, resolved in Android to {address}"
        )),
        Err(why) => booted.fail(why),
    }

    for tcp in [false, true] {
        let over = if tcp { "TCP" } else { "UDP" };
        match ask_no_server(adb, tcp) {
            Ok(answer) if answers_with(&answer, HOST_ONLY_ADDRESS) => eprintln!(
                "a DNS query over {over} to {NO_SERVER}, where no server is, got the host's answer"
            ),
            Ok(answer) => booted.fail(format!(
                "a DNS query over {over} to {NO_SERVER}, where no server is, did not come back \
                     with the host's {HOST_ONLY_ADDRESS} for {HOST_ONLY} ({} bytes came back)",
                answer.len()
            )),
            Err(why) => booted.fail(why),
        }
    }
}

/// What `dumpsys connectivity` says of each network Android has: its agents, and not what apps
/// asked for, which names Wi-Fi as well.
fn networks(dumped: &str) -> Vec<&str> {
    (dumped.lines())
        .filter(|line| line.trim_start().starts_with("NetworkAgentInfo{"))
        .collect()
}

/// Why what the Wi-Fi service and the connectivity service say is not one Wi-Fi that is on, and
/// that the host is on when `wifi`.
fn differ(wifi_status: &str, dumped: &str, wifi: bool) -> Option<String> {
    if !wifi_status.contains("Wifi is enabled") {
        return Some(format!("WifiManager says that Wi-Fi is off: {wifi_status}"));
    }
    let networks = networks(dumped);
    let on = |transport: &str| (networks.iter()).any(|it| it.contains(transport));
    if !wifi {
        if !wifi_status.contains("Wifi is not connected") {
            return Some(format!(
                "WifiManager is on a Wi-Fi the host is not: {wifi_status}"
            ));
        }
        return (!on("Transports: ETHERNET"))
            .then(|| format!("no network of Android's is the host's cable: {networks:?}"));
    }
    let name = (wifi_status.lines())
        .find_map(|line| line.trim().strip_prefix("Wifi is connected to "))
        .map(str::to_owned);
    let Some(name) = name else {
        return Some(format!(
            "WifiManager is not on the host's Wi-Fi: {wifi_status}"
        ));
    };
    (!on("Transports: WIFI") || !on(&format!("SSID: {name}")))
        .then(|| format!("WifiManager is on {name}, and the connectivity service on {networks:?}"))
}

#[test]
fn fr28_the_check_tells_one_wifi_from_two_answers() {
    let requests = "  NetworkRequest [ LISTEN id=4, [ Transports: WIFI SSID: \"home\" ] ]\n";
    let ethernet = format!(
        "  NetworkAgentInfo{{network{{100}} nc{{[ Transports: ETHERNET Capabilities: X ]}}}}\n{requests}"
    );
    let wifi = ethernet.replace(
        "ETHERNET Capabilities: X",
        "WIFI Capabilities: X SSID: \"home\"",
    );
    let idle = "Wifi is enabled\nWifi is not connected\n";
    let joined = "Wifi is enabled\nWifi is connected to \"home\"\n";
    assert_eq!(differ(idle, &ethernet, false), None);
    assert_eq!(differ(joined, &wifi, true), None);
    assert!(differ("Wifi is disabled\n", &ethernet, false).is_some());
    assert!(differ(joined, &ethernet, false).is_some());
    assert!(differ(idle, &wifi, true).is_some());
    assert!(differ(joined, &ethernet, true).is_some());
    let other = "Wifi is enabled\nWifi is connected to \"cafe\"\n";
    assert!(differ(other, &wifi, true).is_some());
}

#[test]
fn fr28_wifi_manager_and_the_connectivity_service_tell_of_the_hosts_connection_alike() {
    let Some(booted) = Booted::attach("wifi", BUDGET) else {
        return;
    };
    let adb = &booted.adb;
    let host = (booted
        .client()
        .settings(&dsa_host_core::android_api::SETTINGS_WIRE))
    .unwrap_or_else(|why| booted.fail(format!("the service does not say its network: {why}")))
    .network
    .map(|it| it.connection);
    let wifi = host == Some(HostConnectionKind::Wifi);
    let ask = |command: &str| adb.shell(command).unwrap_or_else(|why| booted.fail(why));
    let status = ask("cmd wifi status 2>&1");
    let dumped = ask("dumpsys connectivity");
    if let Some(why) = differ(&status, &dumped, wifi) {
        booted.fail(format!("the host is on {host:?}, but {why}"));
    }
    // Only the host can turn its Wi-Fi off.
    let after = ask("cmd wifi set-wifi-enabled disabled; cmd wifi status 2>&1");
    if !after.contains("Wifi is enabled") {
        booted.fail(format!("an app turned the host's Wi-Fi off: {after}"));
    }
    // Nothing of a radio runs for it.
    let supplicants = ask("ps -A -o NAME | grep -E 'supplicant|hostapd'; true");
    if !supplicants.trim().is_empty() {
        booted.fail(format!("a supplicant runs: {supplicants}"));
    }
    eprintln!("the host is on {host:?}, and Android says so everywhere:\n{status}");
}
