//! What Windows says of its networks.

use super::{Kind, Network};
use crate::links::sockets::address;
use std::ffi::c_void;
use std::io;
use std::net::IpAddr;
use windows_sys::Win32::Foundation::{ERROR_BUFFER_OVERFLOW, ERROR_NO_DATA, HANDLE, NO_ERROR};
use windows_sys::Win32::NetworkManagement::IpHelper::{
    CancelMibChangeNotify2, GetAdaptersAddresses, NotifyIpInterfaceChange,
    NotifyUnicastIpAddressChange, GAA_FLAG_INCLUDE_GATEWAYS, GAA_FLAG_SKIP_ANYCAST,
    GAA_FLAG_SKIP_DNS_SERVER, GAA_FLAG_SKIP_FRIENDLY_NAME, GAA_FLAG_SKIP_MULTICAST,
    IF_TYPE_IEEE80211, IF_TYPE_SOFTWARE_LOOPBACK, IF_TYPE_WWANPP, IF_TYPE_WWANPP2,
    IP_ADAPTER_ADDRESSES_LH, IP_ADAPTER_UNICAST_ADDRESS_LH, MIB_IPINTERFACE_ROW,
    MIB_NOTIFICATION_TYPE, MIB_UNICASTIPADDRESS_ROW,
};
use windows_sys::Win32::NetworkManagement::Ndis::IfOperStatusUp;
use windows_sys::Win32::Networking::WinSock::{
    IpDadStateDeprecated, IpDadStatePreferred, IpSuffixOriginRandom, AF_UNSPEC, SOCKADDR_STORAGE,
    SOCKET_ADDRESS,
};

type Changed = Box<dyn Fn() + Send + Sync>;

/// Has the host call when an address or a network changes.
pub(super) struct Watch {
    handles: Vec<HANDLE>,
    /// What the host calls with. It is there until the host calls no more.
    changed: *mut Changed,
}

// SAFETY: the handles and the function may be used on any thread.
unsafe impl Send for Watch {}
// SAFETY: nothing is changed but by dropping it.
unsafe impl Sync for Watch {}

unsafe extern "system" fn address_changed(
    changed: *const c_void,
    _: *const MIB_UNICASTIPADDRESS_ROW,
    _: MIB_NOTIFICATION_TYPE,
) {
    // SAFETY: the function outlives the notification.
    unsafe { (*changed.cast::<Changed>())() }
}

unsafe extern "system" fn network_changed(
    changed: *const c_void,
    _: *const MIB_IPINTERFACE_ROW,
    _: MIB_NOTIFICATION_TYPE,
) {
    // SAFETY: the function outlives the notification.
    unsafe { (*changed.cast::<Changed>())() }
}

impl Watch {
    pub(super) fn new(changed: Changed) -> io::Result<Self> {
        let mut this = Self {
            handles: Vec::new(),
            changed: Box::into_raw(Box::new(changed)),
        };
        let mut handle: HANDLE = std::ptr::null_mut();
        // SAFETY: the host writes a handle, and calls with what `this` keeps until it is dropped.
        let error = unsafe {
            NotifyUnicastIpAddressChange(
                AF_UNSPEC,
                Some(address_changed),
                this.changed.cast(),
                false,
                &mut handle,
            )
        };
        this.keep(error, handle)?;
        // SAFETY: as above.
        let error = unsafe {
            NotifyIpInterfaceChange(
                AF_UNSPEC,
                Some(network_changed),
                this.changed.cast(),
                false,
                &mut handle,
            )
        };
        this.keep(error, handle)?;
        Ok(this)
    }

    fn keep(&mut self, error: u32, handle: HANDLE) -> io::Result<()> {
        if error != NO_ERROR {
            return Err(io::Error::from_raw_os_error(error as i32));
        }
        self.handles.push(handle);
        Ok(())
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        for handle in &self.handles {
            // SAFETY: a handle of this one's. The call waits for a notification under way.
            unsafe { CancelMibChangeNotify2(*handle) };
        }
        // SAFETY: made by `new`, and nobody calls it any more.
        drop(unsafe { Box::from_raw(self.changed) });
    }
}

/// The host's list, in room of its own, which is aligned for it.
fn adapters() -> io::Result<Vec<u64>> {
    let mut length = 16 * 1024;
    loop {
        let mut room = vec![0u64; (length as usize).div_ceil(size_of::<u64>())];
        // SAFETY: room as long as is said, and the host writes how much it wants.
        let error = unsafe {
            GetAdaptersAddresses(
                AF_UNSPEC.into(),
                GAA_FLAG_INCLUDE_GATEWAYS
                    | GAA_FLAG_SKIP_ANYCAST
                    | GAA_FLAG_SKIP_MULTICAST
                    | GAA_FLAG_SKIP_DNS_SERVER
                    | GAA_FLAG_SKIP_FRIENDLY_NAME,
                std::ptr::null(),
                room.as_mut_ptr().cast(),
                &mut length,
            )
        };
        match error {
            NO_ERROR => return Ok(room),
            // What it wants may have grown again by the next call.
            ERROR_BUFFER_OVERFLOW => {}
            ERROR_NO_DATA => return Ok(Vec::new()),
            error => return Err(io::Error::from_raw_os_error(error as i32)),
        }
    }
}

fn kind(adapter: &IP_ADAPTER_ADDRESSES_LH) -> Kind {
    match adapter.IfType {
        IF_TYPE_IEEE80211 => Kind::Wifi,
        IF_TYPE_WWANPP | IF_TYPE_WWANPP2 => Kind::Cellular,
        _ => Kind::Wired,
    }
}

/// The address the host keeps at `at`.
unsafe fn read(at: &SOCKET_ADDRESS) -> Option<IpAddr> {
    // SAFETY: zeros are no address.
    let mut place: SOCKADDR_STORAGE = unsafe { std::mem::zeroed() };
    let length = (at.iSockaddrLength as usize).min(size_of_val(&place));
    // SAFETY: the host's list has an address so long there, and the room is not shorter.
    unsafe {
        std::ptr::copy_nonoverlapping(
            at.lpSockaddr.cast::<u8>(),
            (&raw mut place).cast::<u8>(),
            length,
        );
    }
    Some(address(&place)?.ip())
}

/// The gateway of the addresses of the same kind as `of`.
unsafe fn gateway(adapter: &IP_ADAPTER_ADDRESSES_LH, of: IpAddr) -> Option<IpAddr> {
    let mut next = adapter.FirstGatewayAddress.cast_const();
    // SAFETY: the host's list ends with no address.
    while let Some(at) = unsafe { next.as_ref() } {
        next = at.Next;
        // SAFETY: an address of the list's.
        let found = unsafe { read(&at.Address) };
        if found.is_some_and(|it| it.is_ipv4() == of.is_ipv4()) {
            return found;
        }
    }
    None
}

/// The address at `at` with what is known of it, when programs can use it.
unsafe fn network(
    adapter: &IP_ADAPTER_ADDRESSES_LH,
    at: &IP_ADAPTER_UNICAST_ADDRESS_LH,
) -> Option<Network> {
    if at.DadState != IpDadStatePreferred && at.DadState != IpDadStateDeprecated {
        return None;
    }
    // SAFETY: an address of the list's.
    let address = unsafe { read(&at.Address) }?;
    Some(Network {
        address,
        prefix: at.OnLinkPrefixLength,
        index: match address {
            // SAFETY: either half of the union is numbers.
            IpAddr::V4(_) => unsafe { adapter.Anonymous1.Anonymous.IfIndex },
            IpAddr::V6(_) => adapter.Ipv6IfIndex,
        },
        mtu: adapter.Mtu,
        kind: kind(adapter),
        // SAFETY: the adapter is the list's.
        gateway: unsafe { gateway(adapter, address) },
        temporary: address.is_ipv6() && at.SuffixOrigin == IpSuffixOriginRandom,
        deprecated: at.DadState == IpDadStateDeprecated,
    })
}

/// The adapters of the host's list in `room`.
fn each_adapter(room: &[u64]) -> impl Iterator<Item = &IP_ADAPTER_ADDRESSES_LH> {
    let first = if room.is_empty() {
        std::ptr::null()
    } else {
        room.as_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>()
    };
    // SAFETY: the host's list ends with no address, and all of it is in `room`.
    let first = unsafe { first.as_ref() };
    // SAFETY: as above.
    std::iter::successors(first, |it| unsafe { it.Next.as_ref() })
}

/// The addresses of an adapter of the host's list.
fn each_address(
    adapter: &IP_ADAPTER_ADDRESSES_LH,
) -> impl Iterator<Item = &IP_ADAPTER_UNICAST_ADDRESS_LH> {
    // SAFETY: the adapter's own list ends with no address, and is there as long as the adapter.
    let first = unsafe { adapter.FirstUnicastAddress.as_ref() };
    // SAFETY: as above.
    std::iter::successors(first, |it| unsafe { it.Next.as_ref() })
}

pub(super) fn own_addresses() -> io::Result<Vec<IpAddr>> {
    Ok(each_adapter(&adapters()?)
        .flat_map(each_address)
        // SAFETY: an address of the list's.
        .filter_map(|it| unsafe { read(&it.Address) })
        .collect())
}

pub(super) fn now() -> io::Result<Vec<Network>> {
    let room = adapters()?;
    let mut found = Vec::new();
    for adapter in each_adapter(&room) {
        if adapter.OperStatus != IfOperStatusUp || adapter.IfType == IF_TYPE_SOFTWARE_LOOPBACK {
            continue;
        }
        // The internet is behind a gateway, and the host takes the way that costs less.
        let order = (
            adapter.FirstGatewayAddress.is_null(),
            adapter.Ipv4Metric.min(adapter.Ipv6Metric),
            adapter.Ipv6IfIndex,
        );
        for address in each_address(adapter) {
            // SAFETY: both are the list's.
            if let Some(network) = unsafe { network(adapter, address) } {
                found.push((order, network));
            }
        }
    }
    found.sort_by_key(|it| it.0);
    Ok(found.into_iter().map(|it| it.1).collect())
}
