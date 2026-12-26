//! The host's resolver on Linux, which answers the guest's DNS queries ([`crate`]):
//! `getaddrinfo` through the name service switch, and `res_query` from libc. What their answers
//! become is [`crate::system`]'s.

use std::ffi::{c_int, CStr};
use std::net::IpAddr;

use crate::system::{self, Entry, Lookup, SystemCalls};
use crate::wire::{Question, CLASS_IN};
use crate::{HostResolver, Resolution};

/// glibc's code for a name that has addresses, but none of the family asked for. The libc
/// crate does not export it, so its value comes from glibc's `netdb.h`; musl gives no -9.
const EAI_ADDRFAMILY: c_int = -9;

extern "C" {
    /// libc's own, linked as any other of its functions: glibc has it since 2.34, and so has musl.
    ///
    /// It is never looked up in a library of the host while this runs. The program of a guest's
    /// process is linked statically, and such a library brings a second glibc that made none of its
    /// threads. That one keeps nothing apart for them: of two that ask at once each takes the other's
    /// answer from the one socket they share, and one that reads the host's settings first finds no
    /// table of characters and ends the program.
    fn res_query(
        name: *const libc::c_char,
        class: c_int,
        kind: c_int,
        answer: *mut u8,
        room: c_int,
    ) -> c_int;
}

/// One entry of `getaddrinfo`'s list.
fn entry_of(entry: &libc::addrinfo) -> Entry {
    let canonical = (!entry.ai_canonname.is_null()).then(|| {
        // SAFETY: getaddrinfo's NUL-terminated canonical name.
        unsafe { CStr::from_ptr(entry.ai_canonname) }
            .to_string_lossy()
            .into_owned()
    });
    let address = match entry.ai_family {
        _ if entry.ai_addr.is_null() => None,
        libc::AF_INET => {
            // SAFETY: an AF_INET entry's address is a sockaddr_in.
            let address = unsafe { &*(entry.ai_addr as *const libc::sockaddr_in) };
            Some(IpAddr::from(address.sin_addr.s_addr.to_ne_bytes()))
        }
        libc::AF_INET6 => {
            // SAFETY: an AF_INET6 entry's address is a sockaddr_in6.
            let address = unsafe { &*(entry.ai_addr as *const libc::sockaddr_in6) };
            Some(IpAddr::from(address.sin6_addr.s6_addr))
        }
        _ => None,
    };
    Entry { canonical, address }
}

/// The system's resolver.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemResolver;

impl SystemCalls for SystemResolver {
    fn has_res_query(&self) -> bool {
        true
    }

    fn res_query(&self, name: &CStr, qtype: u16, answer: &mut [u8]) -> Option<c_int> {
        // SAFETY: a NUL-terminated name and a buffer of the length given.
        Some(unsafe {
            res_query(
                name.as_ptr(),
                CLASS_IN as c_int,
                qtype as c_int,
                answer.as_mut_ptr(),
                answer.len() as c_int,
            )
        })
    }

    fn lookup(&self, name: &CStr, ipv6: bool) -> Lookup {
        // SAFETY: an all-zero addrinfo is a valid set of hints.
        let mut hints: libc::addrinfo = unsafe { std::mem::zeroed() };
        hints.ai_family = if ipv6 { libc::AF_INET6 } else { libc::AF_INET };
        hints.ai_socktype = libc::SOCK_DGRAM;
        hints.ai_flags = libc::AI_CANONNAME;
        let mut list: *mut libc::addrinfo = std::ptr::null_mut();
        // SAFETY: a NUL-terminated name, the hints above and a pointer the call fills.
        let code = unsafe { libc::getaddrinfo(name.as_ptr(), std::ptr::null(), &hints, &mut list) };
        match code {
            0 => {}
            libc::EAI_NONAME => return Lookup::NoName,
            libc::EAI_NODATA | EAI_ADDRFAMILY => return Lookup::NoData,
            other => {
                // SAFETY: gai_strerror gives a static string for any code.
                let why = unsafe { CStr::from_ptr(libc::gai_strerror(other)) };
                return Lookup::Failed(why.to_string_lossy().into_owned());
            }
        }
        let mut entries = Vec::new();
        let mut at = list;
        while !at.is_null() {
            // SAFETY: an entry of the list getaddrinfo gave, freed only below.
            let entry = unsafe { &*at };
            entries.push(entry_of(entry));
            at = entry.ai_next;
        }
        // SAFETY: the list getaddrinfo gave, freed once.
        unsafe { libc::freeaddrinfo(list) };
        system::addresses_of(entries)
    }
}

impl HostResolver for SystemResolver {
    fn resolve(&self, question: &Question, _query: &[u8]) -> Resolution {
        system::resolve(self, question)
    }
}
