//! The host's resolver on Linux, which answers the guest's DNS queries ([`crate::dns`]):
//! `getaddrinfo` through the name service switch, and `res_query` from libc (glibc 2.34 and
//! later) or libresolv. What their answers become is [`crate::dns::system`]'s.

use std::ffi::{c_int, CStr};
use std::net::IpAddr;
use std::sync::OnceLock;

use crate::dns::system::{self, Entry, Lookup, ResQuery, SystemCalls};
use crate::dns::wire::{Question, CLASS_IN};
use crate::dns::{HostResolver, Resolution};

/// The names `res_query` goes by in glibc.
const NAMES: [&CStr; 2] = [c"res_query", c"__res_query"];

/// The library that holds `res_query` before glibc 2.34.
const LIBRARIES: [&CStr; 1] = [c"libresolv.so.2"];

/// glibc's code for a name that has addresses, but none of the family asked for. The libc
/// crate does not export it, so its value comes from glibc's `netdb.h`; musl gives no -9.
const EAI_ADDRFAMILY: c_int = -9;

fn res_query_fn() -> Option<ResQuery> {
    static FOUND: OnceLock<Option<usize>> = OnceLock::new();
    let address = *FOUND.get_or_init(|| {
        system::find_symbol(
            &NAMES,
            &LIBRARIES,
            // SAFETY: looks a symbol up among the libraries already loaded.
            |name| unsafe { libc::dlsym(libc::RTLD_DEFAULT, name.as_ptr()) } as usize,
            // SAFETY: loads a system library, which stays loaded for the process's life.
            |library| unsafe { libc::dlopen(library.as_ptr(), libc::RTLD_NOW) } as usize,
            // SAFETY: a symbol of the library just loaded.
            |handle, name| unsafe { libc::dlsym(handle as *mut _, name.as_ptr()) } as usize,
        )
    });
    // SAFETY: the address of res_query, whose signature resolv.h gives and ResQuery repeats.
    address.map(|address| unsafe { std::mem::transmute::<usize, ResQuery>(address) })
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
        res_query_fn().is_some()
    }

    fn res_query(&self, name: &CStr, qtype: u16, answer: &mut [u8]) -> Option<c_int> {
        let query = res_query_fn()?;
        // SAFETY: a NUL-terminated name and a buffer of the length given.
        Some(unsafe {
            query(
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
