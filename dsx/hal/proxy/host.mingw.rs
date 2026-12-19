//! What Windows says of the way to a destination.
//!
//! WinHTTP takes the user's settings, and those of the network or the administrator, as the
//! programs of Windows do. It has a script fetched and run by a service of its own, which keeps
//! what it fetched, so asking costs about a millisecond.

use super::Way;
use std::collections::BTreeMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::time::Duration;
use windows_sys::Win32::Foundation::ERROR_IO_PENDING;
use windows_sys::Win32::Networking::WinHttp::{
    WinHttpCloseHandle, WinHttpCreateProxyResolver, WinHttpFreeProxyResult,
    WinHttpGetProxyForUrlEx, WinHttpGetProxyResult, WinHttpOpen, WinHttpSetStatusCallback,
    WINHTTP_ACCESS_TYPE_NO_PROXY, WINHTTP_AUTOPROXY_ALLOW_AUTOCONFIG, WINHTTP_AUTOPROXY_ALLOW_CM,
    WINHTTP_AUTOPROXY_ALLOW_STATIC, WINHTTP_AUTOPROXY_OPTIONS,
    WINHTTP_CALLBACK_FLAG_GETPROXYFORURL_COMPLETE, WINHTTP_CALLBACK_FLAG_REQUEST_ERROR,
    WINHTTP_CALLBACK_STATUS_GETPROXYFORURL_COMPLETE, WINHTTP_CALLBACK_STATUS_REQUEST_ERROR,
    WINHTTP_FLAG_ASYNC, WINHTTP_PROXY_RESULT, WINHTTP_PROXY_RESULT_ENTRY,
};

/// How long a script may take to be found and fetched the first time.
const PATIENCE: Duration = Duration::from_secs(30);

// How a proxy is spoken to, as `winhttp.h` numbers it.
const INTERNET_SCHEME_HTTP: i32 = 1;
const INTERNET_SCHEME_SOCKS: i32 = 4;

/// What is on the way to `url`, the first choice first. Nothing is, when Windows cannot say: its
/// own programs go there directly then.
pub fn ways(url: &str) -> Vec<Way> {
    let found = ask(url).unwrap_or_default();
    if found.is_empty() {
        vec![Way::Direct]
    } else {
        found
    }
}

fn session() -> Option<*mut c_void> {
    static SESSION: OnceLock<usize> = OnceLock::new();
    let session = *SESSION.get_or_init(|| {
        // SAFETY: no name, and no proxy for what nobody sends over it.
        unsafe {
            WinHttpOpen(
                std::ptr::null(),
                WINHTTP_ACCESS_TYPE_NO_PROXY,
                std::ptr::null(),
                std::ptr::null(),
                WINHTTP_FLAG_ASYNC,
            ) as usize
        }
    });
    (session != 0).then_some(session as *mut c_void)
}

/// Those that wait for an answer, by the number Windows is given for each. Windows may call with a
/// number again after its answer, also of a question that it did not take.
static ASKING: Mutex<BTreeMap<usize, Sender<Option<Vec<Way>>>>> = Mutex::new(BTreeMap::new());

fn asking() -> MutexGuard<'static, BTreeMap<usize, Sender<Option<Vec<Way>>>>> {
    ASKING.lock().unwrap_or_else(|held| held.into_inner())
}

fn ask(url: &str) -> Option<Vec<Way>> {
    static ASKED: AtomicUsize = AtomicUsize::new(1);
    let url: Vec<u16> = url.encode_utf16().chain(std::iter::once(0)).collect();
    let mut resolver = std::ptr::null_mut();
    // SAFETY: the session is open, and the call writes a handle, which is closed below.
    if unsafe { WinHttpCreateProxyResolver(session()?, &mut resolver) } != 0 {
        return None;
    }
    let (tell, told) = mpsc::channel();
    let number = ASKED.fetch_add(1, Ordering::Relaxed);
    asking().insert(number, tell);
    let events =
        WINHTTP_CALLBACK_FLAG_GETPROXYFORURL_COMPLETE | WINHTTP_CALLBACK_FLAG_REQUEST_ERROR;
    let options = WINHTTP_AUTOPROXY_OPTIONS {
        dwFlags: WINHTTP_AUTOPROXY_ALLOW_AUTOCONFIG
            | WINHTTP_AUTOPROXY_ALLOW_STATIC
            | WINHTTP_AUTOPROXY_ALLOW_CM,
        fAutoLogonIfChallenged: 1,
        ..Default::default()
    };
    // SAFETY: the handle is open until the last call here, and the address ends with a zero.
    // Without a callback no answer is heard, which the time limit is for.
    let found = unsafe {
        WinHttpSetStatusCallback(resolver, Some(came), events, 0);
        let begun = WinHttpGetProxyForUrlEx(resolver, url.as_ptr(), &options, number);
        let found = (begun == ERROR_IO_PENDING)
            .then(|| told.recv_timeout(PATIENCE).ok().flatten())
            .flatten();
        WinHttpCloseHandle(resolver);
        found
    };
    asking().remove(&number);
    found
}

unsafe extern "system" fn came(
    resolver: *mut c_void,
    number: usize,
    what: u32,
    _: *mut c_void,
    _: u32,
) {
    let Some(tell) = asking().get(&number).cloned() else {
        return;
    };
    let _ = match what {
        // SAFETY: Windows says so.
        WINHTTP_CALLBACK_STATUS_GETPROXYFORURL_COMPLETE => tell.send(unsafe { result(resolver) }),
        WINHTTP_CALLBACK_STATUS_REQUEST_ERROR => tell.send(None),
        _ => return,
    };
}

/// # Safety
///
/// Windows said that `resolver` has a result.
unsafe fn result(resolver: *mut c_void) -> Option<Vec<Way>> {
    let mut found = WINHTTP_PROXY_RESULT::default();
    // SAFETY: the caller's contract. The entries are there until they are freed.
    unsafe {
        if WinHttpGetProxyResult(resolver, &mut found) != 0 {
            return None;
        }
        let ways = if found.cEntries == 0 {
            Vec::new()
        } else {
            std::slice::from_raw_parts(found.pEntries, found.cEntries as usize)
                .iter()
                .filter_map(|entry| way(entry))
                .collect()
        };
        WinHttpFreeProxyResult(&mut found);
        Some(ways)
    }
}

/// `None` for a proxy that this cannot speak to.
///
/// # Safety
///
/// `entry` is one Windows filled.
unsafe fn way(entry: &WINHTTP_PROXY_RESULT_ENTRY) -> Option<Way> {
    if entry.fProxy == 0 {
        return Some(Way::Direct);
    }
    if entry.pwszProxy.is_null() {
        return None;
    }
    // SAFETY: the caller's contract: the name ends with a zero.
    let name = unsafe {
        let length = (0..)
            .take_while(|&at| *entry.pwszProxy.add(at) != 0)
            .count();
        String::from_utf16(std::slice::from_raw_parts(entry.pwszProxy, length)).ok()?
    };
    match entry.ProxyScheme {
        INTERNET_SCHEME_HTTP => Some(Way::Http(name, entry.ProxyPort)),
        INTERNET_SCHEME_SOCKS => Some(Way::Socks(name, entry.ProxyPort)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fr28_windows_says_what_is_on_the_way_to_a_destination() {
        // What it is depends on the computer; that there is a way does not.
        assert!(!ways("https://example.com:443/").is_empty());
        assert!(!ways("http://localhost:80/").is_empty());
        assert_eq!(ways("no address"), [Way::Direct]);
    }
}
