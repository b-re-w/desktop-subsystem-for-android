//! The guest's DNS, answered by the host's resolver.
//!
//! Every DNS query a program in the guest makes goes to the guest's control daemon, which
//! hands it to the host on [`DNS_PORT`] as a [`control::DnsQuery`]. The host answers it with
//! its operating system's resolver ([`HostResolver`]: `DnsQueryRaw` or `DnsQueryEx` on
//! Windows, the system's `getaddrinfo` and `res_query` on Linux and macOS), so the host's
//! hosts file, its name resolution policy (the NRPT on Windows), a VPN's split DNS and a DNS
//! filter apply to the guest's apps as they do to the host's own programs. The guest never asks
//! the NAT gateway or a public DNS server itself while the host answers.
//!
//! [`DnsService`] turns one query into its answer:
//!
//! - It reads the query, and answers one it cannot take (no question, another opcode) with
//!   the matching error rather than dropping it.
//! - It asks the resolver on a thread of its own and waits [`RESOLVE_TIMEOUT`] at most; a
//!   resolver that fails or takes longer gets the program `SERVFAIL`, so a program in the guest
//!   never waits for an answer that does not come. At most [`MAX_IN_FLIGHT`] questions wait on
//!   the resolver at once; past that the answer is `SERVFAIL` at once.
//! - What the resolver gives (a whole response, or records) becomes the answer under the
//!   query's ID and question: TTLs, `NXDOMAIN`, an empty answer, `CNAME` chains and `AAAA`
//!   records as the resolver gave them. An answer too large for the program's UDP buffer goes
//!   out truncated, and the program asks again over TCP, where it gets all of it.
//! - A small cache ([`cache`]) keeps answers for their TTL (an empty answer or `NXDOMAIN` for
//!   its SOA's negative TTL), at most [`cache::MAX_TTL`], and counts their TTLs down. A failure
//!   is never kept.
//!
//! [`serve_connection`] serves one connection on the port, past the handshake: each query is
//! answered on a thread of its own, so a slow name holds back no other.

pub mod cache;

#[cfg(any(windows, target_os = "linux", target_os = "macos"))]
pub use dsx_names::host;
pub use dsx_names::{wire, HostResolver, Resolution};

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use dsx_protocol::control::{self, envelope::Body, Envelope};
use dsx_transport::{Connection, FrameSender, TransportError};

use cache::{Cache, CacheKey};
use wire::{Message, Question};

/// The vsock port the guest's control daemon hands DNS queries to the host on.
pub const DNS_PORT: u32 = 5605;

/// How long a question may wait for the host's resolver. The guest's resolver waits five
/// seconds for a server before it tries the next, so the answer comes before that.
pub const RESOLVE_TIMEOUT: Duration = Duration::from_secs(4);

/// How many questions may wait on the resolver at once.
pub const MAX_IN_FLIGHT: usize = 64;

/// How long the port waits for the handshake.
pub const HANDSHAKE_WAIT: Duration = Duration::from_secs(10);

/// Answers the guest's queries with a [`HostResolver`], through a cache.
pub struct DnsService {
    resolver: Arc<dyn HostResolver>,
    cache: Arc<Mutex<Cache>>,
    timeout: Duration,
    in_flight: Arc<AtomicUsize>,
}

impl DnsService {
    pub fn new(resolver: Arc<dyn HostResolver>) -> DnsService {
        DnsService {
            resolver,
            cache: Arc::new(Mutex::new(Cache::default())),
            timeout: RESOLVE_TIMEOUT,
            in_flight: Arc::new(AtomicUsize::new(0)),
        }
    }

    /// The same service, waiting `timeout` for the resolver.
    pub fn with_timeout(mut self, timeout: Duration) -> DnsService {
        self.timeout = timeout;
        self
    }

    /// The answer to `query`, a DNS message a program in the guest sent; `tcp` says whether
    /// it came over TCP, where an answer of any size fits. `None` only for bytes too short to
    /// carry a DNS header, which no answer can be addressed to.
    pub fn answer(&self, query: &[u8], tcp: bool) -> Option<Vec<u8>> {
        dsx_names::answer(query, tcp, |message, question| {
            let key = CacheKey::of(question, message);
            if let Some(cached) = self.lock_cache().get(&key) {
                return Ok(cached);
            }
            self.ask(question, query, key)
        })
    }

    fn lock_cache(&self) -> std::sync::MutexGuard<'_, Cache> {
        self.cache.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Asks the resolver, waiting [`DnsService::timeout`] at most.
    fn ask(&self, question: &Question, query: &[u8], key: CacheKey) -> Result<Message, String> {
        if self.in_flight.fetch_add(1, Ordering::SeqCst) >= MAX_IN_FLIGHT {
            self.in_flight.fetch_sub(1, Ordering::SeqCst);
            return Err(format!(
                "{MAX_IN_FLIGHT} questions already wait on the host's resolver"
            ));
        }
        let (done, wait) = mpsc::channel();
        let (resolver, cache, in_flight) = (
            Arc::clone(&self.resolver),
            Arc::clone(&self.cache),
            Arc::clone(&self.in_flight),
        );
        let (question, query) = (question.clone(), query.to_vec());
        let spawned = thread::Builder::new()
            .name("dns-resolve".into())
            .spawn(move || {
                let resolved = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    resolver.resolve(&question, &query)
                }))
                .unwrap_or_else(|_| Resolution::Failed("the host's resolver failed".into()));
                let response = dsx_names::response_of(&question, resolved);
                if let Ok(response) = &response {
                    cache
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .put(key, response);
                }
                in_flight.fetch_sub(1, Ordering::SeqCst);
                let _ = done.send(response);
            });
        if let Err(why) = spawned {
            self.in_flight.fetch_sub(1, Ordering::SeqCst);
            return Err(format!("no thread could ask the host's resolver: {why}"));
        }
        match wait.recv_timeout(self.timeout) {
            Ok(response) => response,
            Err(_) => Err(format!(
                "the host's resolver did not answer within {} ms",
                self.timeout.as_millis()
            )),
        }
    }
}

/// Serves one connection on the DNS port, after the handshake, until it closes or `stop` is
/// set: answers every [`control::DnsQuery`] with a [`control::DnsAnswer`] of the same id.
/// Each query is answered on a thread of its own when the connection can send from another
/// thread, in turn otherwise.
pub fn serve_connection(
    connection: &mut dyn Connection,
    service: &Arc<DnsService>,
    stop: &AtomicBool,
) -> TransportError {
    let sender: Option<Arc<Mutex<Box<dyn FrameSender>>>> = connection
        .try_clone_sender()
        .map(|sender| Arc::new(Mutex::new(sender)));
    loop {
        if stop.load(Ordering::Relaxed) {
            connection.close();
            return TransportError::Closed;
        }
        let frame = match connection.recv(Some(Duration::from_millis(200))) {
            Ok(frame) => frame,
            Err(TransportError::Timeout) => continue,
            Err(error) => return error,
        };
        let query = match dsx_protocol::decode(&frame) {
            Ok(Envelope {
                body: Some(Body::DnsQuery(query)),
            }) => query,
            Ok(_) => {
                eprintln!("dns: dropping a message other than a DNS query on the DNS port");
                continue;
            }
            Err(error) => {
                eprintln!("dns: dropping an unreadable frame on the DNS port ({error})");
                continue;
            }
        };
        match &sender {
            Some(sender) => {
                let (service, sender) = (Arc::clone(service), Arc::clone(sender));
                let spawned = thread::Builder::new()
                    .name("dns-query".into())
                    .spawn(move || {
                        if let Some(frame) = answer_frame(&service, &query) {
                            // A lost connection shows up on the reading side.
                            let _ = sender
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .send(&frame);
                        }
                    });
                if let Err(why) = spawned {
                    eprintln!("dns: a query is left unanswered, no thread could take it: {why}");
                }
            }
            None => {
                if let Some(frame) = answer_frame(service, &query) {
                    if let Err(error) = connection.send(&frame) {
                        return error;
                    }
                }
            }
        }
    }
}

fn answer_frame(service: &DnsService, query: &control::DnsQuery) -> Option<Vec<u8>> {
    let message = service.answer(&query.message, query.tcp)?;
    Some(dsx_protocol::encode(&Envelope {
        body: Some(Body::DnsAnswer(control::DnsAnswer {
            id: query.id,
            message,
        })),
    }))
}
