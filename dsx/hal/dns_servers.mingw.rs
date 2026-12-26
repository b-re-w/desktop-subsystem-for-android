//! The DNS servers Windows' resolver asks.
//!
//! Windows has them for each adapter, given by hand or by the network (`GetAdaptersAddresses`),
//! and asks those of the adapter with the lowest metric first. It keeps both kinds in the
//! registry, under each adapter's key of the TCP/IP services, and says when a key there changed.

use std::io::{Error, Result};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_BUFFER_OVERFLOW, ERROR_NO_DATA, ERROR_SUCCESS, HANDLE, WAIT_OBJECT_0,
};
use windows_sys::Win32::NetworkManagement::IpHelper::{
    GetAdaptersAddresses, GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_FRIENDLY_NAME,
    GAA_FLAG_SKIP_MULTICAST, GAA_FLAG_SKIP_UNICAST, IP_ADAPTER_ADDRESSES_LH,
};
use windows_sys::Win32::NetworkManagement::Ndis::IfOperStatusUp;
use windows_sys::Win32::Networking::WinSock::{
    AF_INET, AF_INET6, AF_UNSPEC, SOCKADDR_IN, SOCKADDR_IN6, SOCKET_ADDRESS,
};
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegNotifyChangeKeyValue, RegOpenKeyExW, HKEY, HKEY_LOCAL_MACHINE, KEY_NOTIFY,
    REG_NOTIFY_CHANGE_LAST_SET, REG_NOTIFY_CHANGE_NAME,
};
use windows_sys::Win32::System::Threading::{
    CreateEventW, SetEvent, WaitForMultipleObjects, INFINITE,
};

/// Where Windows keeps each adapter's servers.
const KEYS: [&str; 2] = [
    r"SYSTEM\CurrentControlSet\Services\Tcpip\Parameters\Interfaces",
    r"SYSTEM\CurrentControlSet\Services\Tcpip6\Parameters\Interfaces",
];

/// The addresses Windows gives an adapter that has no IPv6 server, where none answers.
fn is_made_up(address: IpAddr) -> bool {
    matches!(address, IpAddr::V6(it) if it.segments()[..7] == [0xfec0, 0, 0, 0xffff, 0, 0, 0])
}

/// # Safety
///
/// `address` is one the host wrote in a list that is still there.
unsafe fn of_socket(address: &SOCKET_ADDRESS) -> Option<IpAddr> {
    if address.lpSockaddr.is_null() {
        return None;
    }
    // SAFETY: an address begins with its family, and is as long as its family's.
    unsafe {
        match (*address.lpSockaddr).sa_family {
            AF_INET => {
                let it = &*address.lpSockaddr.cast::<SOCKADDR_IN>();
                Some(Ipv4Addr::from(it.sin_addr.S_un.S_addr.to_ne_bytes()).into())
            }
            AF_INET6 => {
                let it = &*address.lpSockaddr.cast::<SOCKADDR_IN6>();
                Some(Ipv6Addr::from(it.sin6_addr.u.Byte).into())
            }
            _ => None,
        }
    }
}

pub(super) fn now() -> Result<Vec<IpAddr>> {
    let flags = GAA_FLAG_SKIP_UNICAST
        | GAA_FLAG_SKIP_ANYCAST
        | GAA_FLAG_SKIP_MULTICAST
        | GAA_FLAG_SKIP_FRIENDLY_NAME;
    // As long as Windows says it is enough for most computers.
    let mut bytes = 16u32 << 10;
    let list = loop {
        // In eights, for the records' alignment.
        let mut list = vec![0u64; bytes.div_ceil(8) as usize];
        // SAFETY: the buffer has as many bytes as is said.
        let error = unsafe {
            GetAdaptersAddresses(
                AF_UNSPEC.into(),
                flags,
                std::ptr::null(),
                list.as_mut_ptr().cast(),
                &mut bytes,
            )
        };
        match error {
            ERROR_SUCCESS => break list,
            ERROR_NO_DATA => return Ok(Vec::new()),
            ERROR_BUFFER_OVERFLOW => {}
            error => return Err(Error::from_raw_os_error(error as i32)),
        }
    };
    let mut found: Vec<(u32, IpAddr)> = Vec::new();
    let mut adapter: *const IP_ADAPTER_ADDRESSES_LH = list.as_ptr().cast();
    // SAFETY: the list is Windows' own, each record and what it names inside `list`.
    while let Some(it) = unsafe { adapter.as_ref() } {
        adapter = it.Next;
        if it.OperStatus != IfOperStatusUp {
            continue;
        }
        let mut server = it.FirstDnsServerAddress;
        // SAFETY: as above.
        while let Some(one) = unsafe { server.as_ref() } {
            server = one.Next;
            // SAFETY: as above.
            if let Some(address) = unsafe { of_socket(&one.Address) } {
                let metric = match address {
                    IpAddr::V4(_) => it.Ipv4Metric,
                    IpAddr::V6(_) => it.Ipv6Metric,
                };
                found.push((metric, address));
            }
        }
    }
    found.retain(|(_, address)| !is_made_up(*address));
    // Those of one adapter keep their order.
    found.sort_by_key(|(metric, _)| *metric);
    Ok(found.into_iter().map(|(_, address)| address).collect())
}

/// An open key and the event Windows sets when it changes, closed when dropped.
struct Key(HKEY, Event);

impl Drop for Key {
    fn drop(&mut self) {
        // SAFETY: a key of this one's.
        unsafe { RegCloseKey(self.0) };
    }
}

struct Event(HANDLE);

impl Drop for Event {
    fn drop(&mut self) {
        // SAFETY: an event of this one's.
        unsafe { CloseHandle(self.0) };
    }
}

impl Event {
    fn new() -> Result<Self> {
        // SAFETY: an unnamed event that is reset when a wait ends.
        let event = unsafe { CreateEventW(std::ptr::null(), 0, 0, std::ptr::null()) };
        if event.is_null() {
            return Err(Error::last_os_error());
        }
        Ok(Self(event))
    }
}

// SAFETY: the handles of a key and an event may be used from any thread.
unsafe impl Send for Key {}
// SAFETY: as above.
unsafe impl Send for Event {}

impl Key {
    fn open(path: &str) -> Result<Self> {
        let path: Vec<u16> = path.encode_utf16().chain([0]).collect();
        let mut key = std::ptr::null_mut();
        // SAFETY: a name that ends with a zero, and a handle to write.
        let error =
            unsafe { RegOpenKeyExW(HKEY_LOCAL_MACHINE, path.as_ptr(), 0, KEY_NOTIFY, &mut key) };
        if error != ERROR_SUCCESS {
            return Err(Error::from_raw_os_error(error as i32));
        }
        Ok(Self(key, Event::new()?))
    }

    /// Has Windows set the event at the next change, once.
    fn arm(&self) -> Result<()> {
        // SAFETY: an open key and an event that outlive the watch.
        let error = unsafe {
            RegNotifyChangeKeyValue(
                self.0,
                1,
                REG_NOTIFY_CHANGE_NAME | REG_NOTIFY_CHANGE_LAST_SET,
                self.1 .0,
                1,
            )
        };
        if error != ERROR_SUCCESS {
            return Err(Error::from_raw_os_error(error as i32));
        }
        Ok(())
    }
}

/// Has Windows say when a server changes, on a thread that waits for nothing else.
pub(super) struct Watch {
    stop: HANDLE,
    thread: Option<std::thread::JoinHandle<()>>,
}

// SAFETY: the event's handle may be used from any thread.
unsafe impl Send for Watch {}

impl Watch {
    pub(super) fn new(changed: Box<dyn Fn() + Send + Sync>) -> Result<Self> {
        let stop = Event::new()?;
        let stop_handle = stop.0;
        let keys = KEYS
            .iter()
            .map(|it| Key::open(it))
            .collect::<Result<Vec<_>>>()?;
        let (tell, told) = std::sync::mpsc::channel();
        let thread = std::thread::Builder::new()
            .name("dns servers".into())
            .stack_size(64 << 10)
            .spawn(move || {
                let stop = stop;
                // On the thread that waits, for Windows ends a watch with the thread that asked, and
                // before `new` returns, so that a change after it is heard.
                let armed = keys.iter().try_for_each(Key::arm);
                let failed = armed.is_err();
                let _ = tell.send(armed);
                if failed {
                    return;
                }
                let mut waits: Vec<HANDLE> = keys.iter().map(|key| key.1 .0).collect();
                waits.push(stop.0);
                loop {
                    // SAFETY: events that are open until this thread ends.
                    let woken = unsafe {
                        WaitForMultipleObjects(waits.len() as u32, waits.as_ptr(), 0, INFINITE)
                    };
                    let Some(key) = keys.get(woken.wrapping_sub(WAIT_OBJECT_0) as usize) else {
                        return;
                    };
                    if let Err(why) = key.arm() {
                        eprintln!("connection: the DNS servers are not followed any more: {why}");
                        return;
                    }
                    changed();
                }
            })?;
        let watch = Self {
            stop: stop_handle,
            thread: Some(thread),
        };
        match told.recv() {
            Ok(Ok(())) => Ok(watch),
            Ok(Err(why)) => {
                watch.ended();
                Err(why)
            }
            Err(_) => {
                watch.ended();
                Err(Error::other("the watch ended at once"))
            }
        }
    }

    /// For a thread that ended by itself, whose event is closed.
    fn ended(mut self) {
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        let Some(thread) = self.thread.take() else {
            return;
        };
        if !thread.is_finished() {
            // SAFETY: the thread's event, which is open until it ends.
            unsafe { SetEvent(self.stop) };
        }
        let _ = thread.join();
    }
}

#[cfg(test)]
mod tests {
    use super::is_made_up;

    #[test]
    fn fr28_the_ipv6_servers_windows_makes_up_are_not_told() {
        assert!(is_made_up("fec0:0:0:ffff::1".parse().unwrap()));
        assert!(!is_made_up("2001:4860:4860::8888".parse().unwrap()));
        assert!(!is_made_up("192.168.0.1".parse().unwrap()));
    }
}
