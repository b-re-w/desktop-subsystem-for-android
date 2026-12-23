//! The session's report of whether the host's resolver answers the guest's DNS queries, with a
//! fake resolver in place of the operating system's.

use std::sync::Arc;
use std::time::{Duration, Instant};

use dsa_host_core::dns::wire;
use dsa_host_core::dns::{HostResolver, Resolution};
use dsa_protocol::control::{self, envelope::Body, Envelope};
use dsa_transport::memory;
use dsa_transport::Connector;

/// A resolver that knows no name.
struct FakeResolver;

impl HostResolver for FakeResolver {
    fn resolve(&self, _question: &wire::Question, _query: &[u8]) -> Resolution {
        Resolution::nxdomain()
    }
}

/// A guest that only records the secret each boot was given.
#[derive(Clone, Default)]
struct SecretLauncher(
    Arc<dsa_host_core::android_api::conformance::Waited<Option<dsa_protocol::auth::BootSecret>>>,
);

impl SecretLauncher {
    /// The secret of the boot, once the session has started the guest.
    fn secret(&self) -> dsa_protocol::auth::BootSecret {
        self.0
            .wait_for(Duration::from_secs(10), |secret| secret.clone())
            .expect("the guest never started")
    }
}

impl dsa_host_core::session::GuestLauncher for SecretLauncher {
    fn watch_disk_volume(&mut self, _changed: dsa_host_core::host_volume::VolumeChanged) {}
    fn start(&mut self, secret: &dsa_protocol::auth::BootSecret) -> Result<(), String> {
        self.0.set(Some(secret.clone()));
        Ok(())
    }
    fn stop(&mut self, _timeout: Duration) -> Result<(), String> {
        self.0.set(None);
        Ok(())
    }
}

/// Waits until `done`, looking again each time `bell` rings; fails with `what` after 10 s.
fn wait_until(bell: &dsa_host_core::queue::Bell, what: &str, done: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    // A ring counted after the look makes the wait return at once, so nothing is missed.
    let mut seen = 0;
    while !done() {
        assert!(Instant::now() < deadline, "{what} did not happen");
        bell.wait_until(&mut seen, Some(deadline));
    }
}

#[test]
fn fr28_the_session_says_whether_the_hosts_resolver_answers_the_guest() {
    use dsa_host_core::handshake::ControlHandshake;
    use dsa_host_core::session::{Session, SessionConfig, SessionState};
    use dsa_protocol::control::Role;
    use dsa_protocol::handshake::{guest_connect, local_hello};

    let wait = Duration::from_secs(10);
    let launcher = SecretLauncher::default();
    let (listener, mut connector) = memory::pair();
    let config = SessionConfig {
        connect_timeout: wait,
        stop_timeout: wait,
        ..SessionConfig::default()
    };
    let session = Session::new(
        launcher.clone(),
        Box::new(listener),
        ControlHandshake::new("dsa-host dns test", wait),
        config,
    );
    // A host that does not serve the DNS port cannot say who answers.
    assert_eq!(session.dns_answered_by_host(), None);
    let (dns_listener, mut dns_connector) = memory::pair();
    session.serve_dns_port(
        Box::new(dns_listener),
        Arc::new(FakeResolver),
        "dsa-host dns test",
    );
    // Android is not running.
    assert_eq!(session.dns_answered_by_host(), None);
    let dns_changed = dsa_host_core::queue::Bell::new();
    session.ring_when_dns_changed(&dns_changed);

    session.start();
    let secret = launcher.secret();
    let mut agent = connector.connect(wait).expect("the agent connects");
    guest_connect(
        agent.as_mut(),
        &local_hello(Role::Guest, "dsa-guestd dns test"),
        &secret,
        wait,
    )
    .expect("the host accepts the agent");
    agent
        .send(&dsa_protocol::encode(&Envelope {
            body: Some(Body::GuestBoot(control::GuestBoot {
                boot_completed: true,
                agent_connected: true,
            })),
        }))
        .expect("the agent sends");
    assert!(session.wait_for(SessionState::Active, wait));
    // Android runs but its control daemon has not reached the DNS port: it asks its network's
    // DNS servers.
    assert_eq!(session.dns_answered_by_host(), Some(false));

    let mut daemon = dns_connector.connect(wait).expect("the daemon connects");
    guest_connect(
        daemon.as_mut(),
        &local_hello(Role::Guest, "dsa-channeld dns test"),
        &secret,
        wait,
    )
    .expect("the host accepts the daemon");
    wait_until(&dns_changed, "the host counting the DNS connection", || {
        session.dns_answered_by_host() == Some(true)
    });

    // The connection ends (the host is away for the guest): its names go to the network again.
    daemon.close();
    drop(daemon);
    wait_until(
        &dns_changed,
        "the host noticing the DNS connection ended",
        || session.dns_answered_by_host() == Some(false),
    );
    // The guest's programs are processes of the host, which ask its resolver themselves: no
    // connection says so.
    session.names_are_the_processes();
    assert_eq!(session.dns_answered_by_host(), Some(true));
    drop(agent);
    session.stop();
    assert!(session.wait_for(SessionState::Stopped, wait));
    assert_eq!(session.dns_answered_by_host(), None);
}
