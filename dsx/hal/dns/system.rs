//! The resolver of a host whose system answers names through `getaddrinfo` and `res_query`
//! (Linux and macOS), with each host's own calls behind [`SystemCalls`].
//!
//! An address question (`A`, `AAAA`) is answered by `getaddrinfo`, the call every program on
//! the computer resolves names with: on Linux through the name service switch (the hosts file,
//! systemd-resolved with its per-link DNS, which is how a VPN's split DNS and DNS-over-TLS
//! reach it), on macOS through mDNSResponder (the hosts file, the scoped resolvers a VPN or a
//! configuration profile adds, encrypted DNS). It decides whether the name exists and which
//! addresses it has. `res_query` asks the same question on the wire; when its answer holds the
//! same addresses, that answer goes to the guest, with its TTLs and `CNAME` chain. Otherwise
//! (a hosts file entry, a name only a scoped resolver knows) the answer is built from what
//! `getaddrinfo` gave: its canonical name as a `CNAME`, and the addresses with a short TTL, so
//! a change on the host reaches the guest soon.
//!
//! Every other question (`MX`, `TXT`, `SRV`, `PTR`, ...) goes to `res_query`, which answers
//! from the system's DNS servers, retrying over TCP when a UDP answer comes truncated.
//!
//! `res_query` is found at run time ([`find_symbol`]: in libc on glibc 2.34 and later, in
//! libresolv before and on macOS), so the service needs no link to libresolv; without it,
//! address questions are still answered.

use std::collections::BTreeSet;
use std::ffi::{c_char, c_int, CStr, CString};
use std::net::IpAddr;

use super::wire::{self, Name, Question, Rcode, Record, CLASS_IN, TYPE_A, TYPE_AAAA, TYPE_CNAME};
use super::Resolution;

/// The TTL of records built from `getaddrinfo`, which gives none.
pub const ADDRESS_TTL: u32 = 30;

/// `res_query`'s signature, as resolv.h gives it.
pub type ResQuery = unsafe extern "C" fn(*const c_char, c_int, c_int, *mut u8, c_int) -> c_int;

/// What `getaddrinfo` said about a name in one family.
pub enum Lookup {
    Addresses {
        addresses: BTreeSet<IpAddr>,
        canonical: Option<String>,
    },
    /// The name does not exist.
    NoName,
    /// The name exists without addresses of the family.
    NoData,
    Failed(String),
}

/// A host's own calls to its resolver.
pub trait SystemCalls {
    /// Whether the system has `res_query`.
    fn has_res_query(&self) -> bool;

    /// Asks `res_query` for `name` and `qtype` into `answer`: what it returned, or `None` when
    /// the system has no `res_query`.
    fn res_query(&self, name: &CStr, qtype: u16, answer: &mut [u8]) -> Option<c_int>;

    /// What `getaddrinfo` says about `name` in IPv6 (`ipv6`) or IPv4.
    fn lookup(&self, name: &CStr, ipv6: bool) -> Lookup;
}

/// The address of the first of `names` that is already loaded (`loaded`), or else that one of
/// `libraries` holds (`open` loads a library, `symbol` looks a name up in it). The calls are
/// the host's `dlsym` and `dlopen`; an address or a handle of 0 is none.
pub fn find_symbol(
    names: &[&CStr],
    libraries: &[&CStr],
    loaded: impl Fn(&CStr) -> usize,
    open: impl Fn(&CStr) -> usize,
    symbol: impl Fn(usize, &CStr) -> usize,
) -> Option<usize> {
    for name in names {
        let address = loaded(name);
        if address != 0 {
            return Some(address);
        }
    }
    for library in libraries {
        let handle = open(library);
        if handle == 0 {
            continue;
        }
        for name in names {
            let address = symbol(handle, name);
            if address != 0 {
                return Some(address);
            }
        }
    }
    None
}

/// Asks `res_query`; the response, or `None` when it gave none.
fn res_query(calls: &impl SystemCalls, name: &CStr, qtype: u16) -> Option<Vec<u8>> {
    let mut answer = vec![0u8; wire::MAX_MESSAGE_LEN];
    let len = calls.res_query(name, qtype, &mut answer)?;
    if len > 0 {
        answer.truncate((len as usize).min(answer.len()));
        return Some(answer);
    }
    // On NXDOMAIN or an empty answer res_query fails, but the response is in the buffer.
    let response = wire::parse(&answer).ok()?;
    (response.is_response() && !response.questions.is_empty()).then(|| wire::encode(&response))
}

/// The addresses of a `res_query` answer of type `qtype`.
fn wire_addresses(response: &wire::Message, qtype: u16) -> BTreeSet<IpAddr> {
    response
        .answers
        .iter()
        .filter(|r| r.rtype == qtype)
        .filter_map(|r| match &r.data {
            wire::Rdata::Raw(bytes) if bytes.len() == 4 => {
                Some(IpAddr::from(<[u8; 4]>::try_from(bytes.as_slice()).ok()?))
            }
            wire::Rdata::Raw(bytes) if bytes.len() == 16 => {
                Some(IpAddr::from(<[u8; 16]>::try_from(bytes.as_slice()).ok()?))
            }
            _ => None,
        })
        .collect()
}

/// The answer built from `getaddrinfo`'s addresses for `question`.
fn built_answer(
    question: &Question,
    addresses: &BTreeSet<IpAddr>,
    canonical: Option<&str>,
) -> Resolution {
    let mut answers = Vec::new();
    let mut owner = question.name.clone();
    if let Some(canonical) = canonical.and_then(Name::from_dotted) {
        if !canonical.same(&question.name) {
            answers.push(Record::with_name(
                &question.name,
                TYPE_CNAME,
                ADDRESS_TTL,
                canonical.clone(),
            ));
            owner = canonical;
        }
    }
    for address in addresses {
        answers.push(match address {
            IpAddr::V4(v4) => Record::a(&owner, ADDRESS_TTL, *v4),
            IpAddr::V6(v6) => Record::aaaa(&owner, ADDRESS_TTL, *v6),
        });
    }
    Resolution::answers(answers)
}

/// The text of `name` getaddrinfo and res_query take; `None` for a name with a label they
/// cannot be given (a dot or a NUL inside it).
fn plain_text(name: &Name) -> Option<CString> {
    let labels = name.labels();
    if labels.iter().any(|l| l.contains(&b'.') || l.contains(&0)) {
        return None;
    }
    let text: Vec<u8> = labels.join(&b'.');
    CString::new(if text.is_empty() { b".".to_vec() } else { text }).ok()
}

/// What one entry of `getaddrinfo`'s list holds.
pub struct Entry {
    /// The canonical name, which the first entry carries.
    pub canonical: Option<String>,
    /// The address, when it is IPv4 or IPv6.
    pub address: Option<IpAddr>,
}

/// What `getaddrinfo`'s list of `entries` says about a name.
pub fn addresses_of(entries: impl IntoIterator<Item = Entry>) -> Lookup {
    let mut addresses = BTreeSet::new();
    let mut canonical = None;
    for entry in entries {
        if canonical.is_none() {
            canonical = entry.canonical;
        }
        if let Some(address) = entry.address {
            addresses.insert(address);
        }
    }
    if addresses.is_empty() {
        return Lookup::NoData;
    }
    Lookup::Addresses {
        addresses,
        canonical,
    }
}

fn address(calls: &impl SystemCalls, question: &Question, name: &CStr) -> Resolution {
    let ipv6 = question.qtype != TYPE_A;
    let wire_answer = res_query(calls, name, question.qtype);
    let parsed = wire_answer
        .as_deref()
        .and_then(|bytes| wire::parse(bytes).ok());
    match calls.lookup(name, ipv6) {
        Lookup::Addresses {
            addresses,
            canonical,
        } => match (&wire_answer, &parsed) {
            (Some(bytes), Some(response))
                if response.rcode == Rcode::NoError
                    && wire_addresses(response, question.qtype) == addresses =>
            {
                Resolution::Message(bytes.clone())
            }
            _ => built_answer(question, &addresses, canonical.as_deref()),
        },
        // macOS says "no name" for a name without addresses of the family too.
        Lookup::NoName | Lookup::NoData => {
            let exists = matches!(calls.lookup(name, !ipv6), Lookup::Addresses { .. });
            let rcode = if exists {
                Rcode::NoError
            } else {
                Rcode::NxDomain
            };
            match (&wire_answer, &parsed) {
                // The wire answer agrees, and carries the SOA's negative TTL.
                (Some(bytes), Some(response))
                    if response.rcode == rcode
                        && wire_addresses(response, question.qtype).is_empty() =>
                {
                    Resolution::Message(bytes.clone())
                }
                _ if exists => Resolution::no_data(),
                _ => Resolution::nxdomain(),
            }
        }
        Lookup::Failed(why) => Resolution::Failed(format!("getaddrinfo failed: {why}")),
    }
}

/// Answers `question` through the host's `calls`: what the host's
/// [`HostResolver`](super::HostResolver) does.
pub fn resolve(calls: &impl SystemCalls, question: &Question) -> Resolution {
    let Some(name) = plain_text(&question.name) else {
        return Resolution::nxdomain();
    };
    if question.qclass == CLASS_IN && (question.qtype == TYPE_A || question.qtype == TYPE_AAAA) {
        return address(calls, question, &name);
    }
    if !calls.has_res_query() {
        return Resolution::Failed("this system has no res_query".into());
    }
    match res_query(calls, &name, question.qtype) {
        Some(bytes) => Resolution::Message(bytes),
        None => Resolution::Failed("res_query gave no answer".into()),
    }
}
