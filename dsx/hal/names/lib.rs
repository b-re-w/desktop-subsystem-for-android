//! Names that the host's resolver answers for the guest.
//!
//! A program of the guest asks for a name in the words of DNS ([`wire`]), and the host's
//! operating system answers it ([`host`]: `DnsQueryRaw` or `DnsQueryEx` on Windows, the system's
//! `getaddrinfo` and `res_query` on Linux and macOS). So the host's hosts file, its name
//! resolution policy (the NRPT on Windows), a VPN's split DNS and a DNS filter apply to the
//! guest's programs as they do to the host's own.
//!
//! Nothing here knows who asks or how the question came: it may be a service that answers for a
//! whole guest, or the host process of the one program that asks.

pub mod system;
pub mod wire;

// Each host's `HostResolver`: the operating system's own resolver.
#[cfg(windows)]
#[path = "host.mingw.rs"]
pub mod host;
#[cfg(target_os = "linux")]
#[path = "host.linux.rs"]
pub mod host;
#[cfg(target_os = "macos")]
#[path = "host.macos.rs"]
pub mod host;

use wire::{Message, Question, Rcode, Record};

/// What the host's resolver gave for one question.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Resolution {
    /// A whole DNS response, as a resolver that speaks the wire gives it (`DnsQueryRaw`,
    /// `res_query`). Its ID and flags do not matter; its question must be the one asked.
    Message(Vec<u8>),
    /// The records a resolver that does not speak the wire gave, with the response code.
    Records {
        rcode: Rcode,
        answers: Vec<Record>,
        authority: Vec<Record>,
    },
    /// The resolver could not answer, and why. The program gets `SERVFAIL`.
    Failed(String),
}

impl Resolution {
    /// The name does not exist.
    pub fn nxdomain() -> Resolution {
        Resolution::Records {
            rcode: Rcode::NxDomain,
            answers: Vec::new(),
            authority: Vec::new(),
        }
    }

    /// The name exists but has no records of the type asked.
    pub fn no_data() -> Resolution {
        Resolution::Records {
            rcode: Rcode::NoError,
            answers: Vec::new(),
            authority: Vec::new(),
        }
    }

    /// The records answer the question.
    pub fn answers(answers: Vec<Record>) -> Resolution {
        Resolution::Records {
            rcode: Rcode::NoError,
            answers,
            authority: Vec::new(),
        }
    }
}

/// The host operating system's resolver.
pub trait HostResolver: Send + Sync {
    /// Answers `question`, which a program asked in `query` (the whole message, for a
    /// resolver that takes one). Called on a thread of its own; it may block.
    fn resolve(&self, question: &Question, query: &[u8]) -> Resolution;
}

/// The answer to `query`, a DNS message a program sent; `tcp` says whether it came over TCP,
/// where an answer of any size fits. `ask` finds the response to its one question, or says why
/// there is none, and the program hears `SERVFAIL` then. `None` only for bytes that no answer can
/// be addressed to.
pub fn answer(
    query: &[u8],
    tcp: bool,
    ask: impl FnOnce(&Message, &Question) -> Result<Message, String>,
) -> Option<Vec<u8>> {
    let message = match wire::parse(query) {
        Ok(message) => message,
        Err(_) => return format_error(query),
    };
    if message.is_response() {
        return None;
    }
    if message.opcode() != 0 {
        return Some(wire::error_answer(&message, Rcode::NotImp));
    }
    let [question] = message.questions.as_slice() else {
        return Some(wire::error_answer(&message, Rcode::FormErr));
    };
    let limit = if tcp {
        wire::MAX_MESSAGE_LEN
    } else {
        wire::udp_limit(&message)
    };
    let response = match ask(&message, question) {
        Ok(response) => response,
        Err(why) => {
            eprintln!(
                "dns: {} (type {}) is answered SERVFAIL: {why}",
                question.name, question.qtype
            );
            return Some(wire::error_answer(&message, Rcode::ServFail));
        }
    };
    Some(wire::answer_for(&message, &response, limit))
}

/// The response `resolved` makes for `question`, or why it makes none.
pub fn response_of(question: &Question, resolved: Resolution) -> Result<Message, String> {
    match resolved {
        Resolution::Message(bytes) => {
            let response = wire::parse(&bytes)
                .map_err(|e| format!("the host's resolver gave an unreadable answer ({e})"))?;
            match response.questions.as_slice() {
                [] => {}
                [asked]
                    if asked.name.same(&question.name)
                        && asked.qtype == question.qtype
                        && asked.qclass == question.qclass => {}
                _ => return Err("the host's resolver answered another question".into()),
            }
            if response.rcode == Rcode::ServFail {
                return Err("the host's resolver answered SERVFAIL".into());
            }
            Ok(response)
        }
        Resolution::Records {
            rcode,
            answers,
            authority,
        } => {
            if rcode == Rcode::ServFail {
                return Err("the host's resolver failed".into());
            }
            Ok(wire::response_with(rcode, answers, authority))
        }
        Resolution::Failed(why) => Err(why),
    }
}

/// `FORMERR` for a query that has a header but cannot be read further; `None` without one.
fn format_error(query: &[u8]) -> Option<Vec<u8>> {
    if query.len() < wire::HEADER_LEN || query[2] & 0x80 != 0 {
        return None;
    }
    let mut answer = query[..wire::HEADER_LEN].to_vec();
    // QR set, the opcode and RD kept, everything else cleared; FORMERR; no sections.
    answer[2] = 0x80 | (query[2] & 0x79);
    answer[3] = 0x80 | Rcode::FormErr.code();
    answer[4..].fill(0);
    Some(answer)
}
