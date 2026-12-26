//! What Windows says of the connection it reaches the internet by.
//!
//! Windows counts a Wi-Fi's access point (its BSSID) as the user's precise location. From
//! Windows 11 24H2 on, the one query that names it (`wlan_intf_opcode_current_connection`) is
//! refused while the user has not let the program have the location, may have Windows ask the
//! user for it, and shows in the tray that the location is in use. So it is made only where
//! Windows says that the program has the access already, once for each access point joined and
//! never for a mere change of the signal; else the access point is not told, which Android
//! shows as it shows an app without its own location permission. The notifications of the
//! Wi-Fi driver (`WLAN_NOTIFICATION_SOURCE_MSM`) are refused with it: the signal is then looked
//! at when the network's status changes. The network's name, the signal's strength, the channel
//! and the speeds are not among what Windows keeps back.
//! <https://learn.microsoft.com/windows/win32/nativewifi/wi-fi-access-location-changes>

use super::{Address, Carrier, Connection, Link, Wake, MOST_BARS};
use dsx_kernel::networks::Networks;
use std::cell::Cell;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use windows::core::h;
use windows::Foundation::TypedEventHandler;
use windows::Networking::Connectivity::{
    ConnectionProfile, NetworkConnectivityLevel, NetworkCostType, NetworkInformation,
    NetworkStatusChangedEventHandler,
};
use windows::Security::Authorization::AppCapabilityAccess::{
    AppCapability, AppCapabilityAccessStatus,
};
use windows_sys::core::GUID;
use windows_sys::Win32::Foundation::{ERROR_SUCCESS, HANDLE};
use windows_sys::Win32::NetworkManagement::IpHelper::{
    ConvertInterfaceGuidToLuid, ConvertInterfaceLuidToIndex,
};
use windows_sys::Win32::NetworkManagement::WiFi::{
    wlan_intf_opcode_current_connection, wlan_intf_opcode_rssi, wlan_notification_msm_connected,
    wlan_notification_msm_roaming_end, wlan_notification_msm_signal_quality_change,
    WlanCloseHandle, WlanFreeMemory, WlanOpenHandle, WlanQueryInterface, WlanRegisterNotification,
    L2_NOTIFICATION_DATA, WLAN_CONNECTION_ATTRIBUTES, WLAN_INTF_OPCODE,
    WLAN_NOTIFICATION_SOURCE_MSM,
};

// What an adapter is, by the numbers IANA gives the kinds of interfaces.
const ETHERNET: u32 = 6;
const WIFI: u32 = 71;
const MOBILE_GSM: u32 = 243;
const MOBILE_CDMA: u32 = 244;

/// Has Windows call when a network comes, goes or costs something else, when an address does, and
/// when the Wi-Fi's signal changes.
pub(super) struct Watch {
    /// `None` when Windows does not tell.
    status: Option<i64>,
    networks: Networks,
    /// `None` on a computer without Wi-Fi.
    wlan: Option<Wlan>,
    proxied: dsx_proxy::host::Proxied,
    dns: crate::dns_servers::DnsServers,
}

impl Watch {
    pub(super) fn new(wake: Wake, user: &str) -> Self {
        let joined = Arc::new(AtomicBool::new(true));
        let status =
            NetworkInformation::NetworkStatusChanged(&NetworkStatusChangedEventHandler::new({
                let (wake, joined) = (wake.clone(), joined.clone());
                move |_| {
                    joined.store(true, Ordering::Relaxed);
                    wake.wake();
                    Ok(())
                }
            }));
        Self {
            status: status
                .inspect_err(|error| {
                    eprintln!("connection: Windows tells of no change of a network: {error}");
                })
                .ok(),
            networks: Networks::new({
                let wake = wake.clone();
                move || wake.wake()
            }),
            wlan: Wlan::new(Heard {
                wake: wake.clone(),
                joined,
            }),
            proxied: dsx_proxy::host::Proxied::new(user, {
                let wake = wake.clone();
                move || wake.wake()
            }),
            dns: crate::dns_servers::DnsServers::new(move || wake.wake()),
        }
    }

    pub(super) fn now(&self) -> Option<Connection> {
        let internet = NetworkInformation::GetInternetConnectionProfile().ok();
        if let Some(found) = internet.as_ref().and_then(|it| self.describe(it)) {
            return Some(found);
        }
        // Through a VPN, or on a network that does not reach the internet: what carries it.
        let all = NetworkInformation::GetConnectionProfiles().ok()?;
        let up: Vec<ConnectionProfile> = all.into_iter().filter(is_up).collect();
        up.iter()
            .filter(|it| reaches_internet(it))
            .chain(up.iter())
            .find_map(|it| self.describe(it))
    }

    fn describe(&self, profile: &ConnectionProfile) -> Option<Connection> {
        let mut found = describe(profile)?;
        let adapter = adapter(profile)?;
        if let Some(wlan) = self
            .wlan
            .as_ref()
            .filter(|_| found.carrier == Carrier::Wifi)
        {
            found.link = wlan.link(&adapter);
        }
        let index = index(&adapter)?;
        for (network, _) in self.networks.now() {
            if network.index == index {
                found.mtu = Some(network.mtu);
                found.addresses.push(Address {
                    address: network.address,
                    prefix: network.prefix,
                    gateway: network.gateway,
                });
            }
        }
        let addresses: Vec<_> = found.addresses.iter().map(|it| it.address).collect();
        found.proxied = self.proxied.now(&addresses);
        found.dns = self.dns.now();
        Some(found)
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        if let Some(status) = self.status {
            let _ = NetworkInformation::RemoveNetworkStatusChanged(status);
        }
    }
}

/// What Windows tells of the Wi-Fi goes here.
#[derive(Clone)]
struct Heard {
    wake: Wake,
    /// Another access point may have been joined since it was asked for last.
    joined: Arc<AtomicBool>,
}

/// What only the query that names the access point tells.
#[derive(Clone, Copy, Default)]
struct Joined {
    bssid: Option<[u8; 6]>,
    rx_kbps: u32,
    tx_kbps: u32,
}

/// Windows' Wi-Fi service.
struct Wlan {
    handle: HANDLE,
    /// What Windows calls with. It is there until Windows calls no more.
    heard: *mut Heard,
    /// `None` where Windows does not say whether this program may know the access point.
    access: Option<Access>,
    joined: Cell<Joined>,
}

unsafe extern "system" fn wlan_changed(what: *mut L2_NOTIFICATION_DATA, heard: *mut c_void) {
    // SAFETY: Windows gives a notification, and what it was registered with outlives it.
    let (code, heard) = unsafe { ((*what).NotificationCode as i32, &*heard.cast::<Heard>()) };
    if code == wlan_notification_msm_connected || code == wlan_notification_msm_roaming_end {
        heard.joined.store(true, Ordering::Relaxed);
        heard.wake.wake();
    } else if code == wlan_notification_msm_signal_quality_change {
        heard.wake.wake();
    }
}

impl Wlan {
    fn new(heard: Heard) -> Option<Self> {
        let mut version = 0;
        let mut handle: HANDLE = std::ptr::null_mut();
        // SAFETY: the host writes a number and a handle.
        if unsafe { WlanOpenHandle(2, std::ptr::null(), &mut version, &mut handle) }
            != ERROR_SUCCESS
        {
            return None;
        }
        let this = Self {
            handle,
            access: Access::new(heard.clone()),
            heard: Box::into_raw(Box::new(heard)),
            joined: Cell::default(),
        };
        // Where Windows refuses these, the network's status is what tells of a change.
        // SAFETY: the handle is open, and `heard` is there until it is closed.
        unsafe {
            WlanRegisterNotification(
                handle,
                WLAN_NOTIFICATION_SOURCE_MSM,
                1,
                Some(wlan_changed),
                this.heard.cast(),
                std::ptr::null(),
                std::ptr::null_mut(),
            )
        };
        Some(this)
    }

    /// What Windows tells of the Wi-Fi `adapter` is on.
    fn link(&self, adapter: &GUID) -> Link {
        // SAFETY: made by `new`, and there until this is dropped.
        if unsafe { &*self.heard }
            .joined
            .swap(false, Ordering::Relaxed)
        {
            let allowed = self.access.as_ref().is_some_and(Access::is_allowed);
            let joined = allowed.then(|| self.joined(adapter));
            self.joined.set(joined.unwrap_or_default());
        }
        let joined = self.joined.get();
        let mut link = (self.query(adapter, REALTIME_CONNECTION_QUALITY))
            .and_then(|it| it.quality())
            .unwrap_or_else(|| Link {
                // Before Windows 11 24H2. It names the channel only by a number, which means
                // one frequency at 2.4 or 5 GHz and another at 6 GHz.
                dbm: (self.query(adapter, wlan_intf_opcode_rssi))
                    .and_then(|it| it.read::<i32>())
                    .filter(|it| *it < 0),
                tx_mbps: mbps(joined.tx_kbps),
                rx_mbps: mbps(joined.rx_kbps),
                ..Link::default()
            });
        link.bssid = joined.bssid;
        link
    }

    fn joined(&self, adapter: &GUID) -> Joined {
        let Some(found) = (self.query(adapter, wlan_intf_opcode_current_connection))
            .and_then(|it| it.read::<WLAN_CONNECTION_ATTRIBUTES>())
        else {
            return Joined::default();
        };
        let found = found.wlanAssociationAttributes;
        Joined {
            bssid: (found.dot11Bssid != [0; 6]).then_some(found.dot11Bssid),
            rx_kbps: found.ulRxRate,
            tx_kbps: found.ulTxRate,
        }
    }

    fn query(&self, adapter: &GUID, what: WLAN_INTF_OPCODE) -> Option<Answer> {
        let mut size = 0;
        let mut data = std::ptr::null_mut();
        // SAFETY: the handle is open; Windows writes the size of what it made, and where it is.
        let error = unsafe {
            WlanQueryInterface(
                self.handle,
                adapter,
                what,
                std::ptr::null(),
                &mut size,
                &mut data,
                std::ptr::null_mut(),
            )
        };
        (error == ERROR_SUCCESS && !data.is_null()).then_some(Answer {
            data,
            size: size as usize,
        })
    }
}

impl Drop for Wlan {
    fn drop(&mut self) {
        // SAFETY: a handle of this one's. The call waits for a notification under way.
        unsafe { WlanCloseHandle(self.handle, std::ptr::null()) };
        // SAFETY: made by `new`, and nobody calls with it any more.
        drop(unsafe { Box::from_raw(self.heard) });
    }
}

/// Whether this program may know the access point, by Windows' settings for the location. It
/// is only asked what they are; Windows is never had to ask the user.
struct Access {
    capability: AppCapability,
    changed: Option<i64>,
}

impl Access {
    fn new(heard: Heard) -> Option<Self> {
        let capability = AppCapability::Create(h!("wiFiControl")).ok()?;
        let changed = capability
            .AccessChanged(&TypedEventHandler::new(move |_, _| {
                heard.joined.store(true, Ordering::Relaxed);
                heard.wake.wake();
                Ok(())
            }))
            .ok();
        Some(Self {
            capability,
            changed,
        })
    }

    fn is_allowed(&self) -> bool {
        (self.capability.CheckAccess()).is_ok_and(|it| it == AppCapabilityAccessStatus::Allowed)
    }
}

impl Drop for Access {
    fn drop(&mut self) {
        if let Some(changed) = self.changed {
            let _ = self.capability.RemoveAccessChanged(changed);
        }
    }
}

/// `wlan_intf_opcode_realtime_connection_quality`, which `wlanapi.h` of the Windows SDK
/// 10.0.26100 declares and `windows-sys` does not have yet, and what it answers with.
const REALTIME_CONNECTION_QUALITY: WLAN_INTF_OPCODE = 19;

#[repr(C)]
#[derive(Clone, Copy)]
struct Quality {
    phy_type: i32,
    link_quality: u32,
    rx_rate: u32,
    tx_rate: u32,
    is_multi_link: i32,
    links: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct QualityOfLink {
    id: u8,
    center: u32,
    bandwidth: u32,
    rssi: i32,
    rates: u32,
    rate: [u16; 126],
}

/// Memory Windows answered a query with.
struct Answer {
    data: *mut c_void,
    size: usize,
}

impl Answer {
    /// The answer's beginning as a `T`, which is a plain structure of numbers.
    fn read<T: Copy>(&self) -> Option<T> {
        self.read_at(0)
    }

    fn read_at<T: Copy>(&self, at: usize) -> Option<T> {
        // SAFETY: within what Windows wrote, and any bytes are a structure of numbers.
        (at + size_of::<T>() <= self.size)
            .then(|| unsafe { self.data.byte_add(at).cast::<T>().read_unaligned() })
    }

    fn quality(&self) -> Option<Link> {
        let all: Quality = self.read()?;
        let links = (0..all.links as usize)
            .map_while(|n| self.read_at(size_of::<Quality>() + n * size_of::<QualityOfLink>()));
        Some(link_of(&all, links))
    }
}

impl Drop for Answer {
    fn drop(&mut self) {
        // SAFETY: Windows made it for this one.
        unsafe { WlanFreeMemory(self.data) };
    }
}

fn mbps(kbps: u32) -> Option<u32> {
    (kbps >= 1000).then_some(kbps / 1000)
}

/// Wi-Fi 7 may hold several links to one access point: the best heard one speaks for it.
fn link_of(all: &Quality, links: impl Iterator<Item = QualityOfLink>) -> Link {
    let best = links.max_by_key(|it| it.rssi);
    Link {
        bssid: None,
        dbm: best.map(|it| it.rssi).filter(|it| *it < 0),
        // The field is named for MHz, and its description says kHz.
        mhz: (best.map(|it| it.center))
            .map(|it| if it >= 100_000 { it / 1000 } else { it })
            .filter(|it| *it > 0),
        tx_mbps: mbps(all.tx_rate),
        rx_mbps: mbps(all.rx_rate),
    }
}

fn carrier(profile: &ConnectionProfile) -> Option<Carrier> {
    match profile.NetworkAdapter().ok()?.IanaInterfaceType().ok()? {
        ETHERNET => Some(Carrier::Wired),
        WIFI => Some(Carrier::Wifi),
        MOBILE_GSM | MOBILE_CDMA => Some(Carrier::Cellular),
        // A VPN's, which is carried by one of the others.
        _ => None,
    }
}

fn is_up(profile: &ConnectionProfile) -> bool {
    profile
        .GetNetworkConnectivityLevel()
        .is_ok_and(|it| it != NetworkConnectivityLevel::None)
}

fn reaches_internet(profile: &ConnectionProfile) -> bool {
    profile
        .GetNetworkConnectivityLevel()
        .is_ok_and(|it| it == NetworkConnectivityLevel::InternetAccess)
}

fn adapter(profile: &ConnectionProfile) -> Option<GUID> {
    let id = profile.NetworkAdapter().ok()?.NetworkAdapterId().ok()?;
    Some(GUID::from_u128(id.to_u128()))
}

/// The number the host has for an adapter.
fn index(adapter: &GUID) -> Option<u32> {
    let mut index = 0;
    // SAFETY: zeros are no adapter, and the host writes one it knows, then its number.
    let error = unsafe {
        let mut luid = std::mem::zeroed();
        match ConvertInterfaceGuidToLuid(adapter, &mut luid) {
            ERROR_SUCCESS => ConvertInterfaceLuidToIndex(&luid, &mut index),
            error => error,
        }
    };
    (error == ERROR_SUCCESS).then_some(index)
}

fn describe(profile: &ConnectionProfile) -> Option<Connection> {
    let carrier = carrier(profile)?;
    let cost = profile.GetConnectionCost().ok();
    let ssid = || {
        let name = profile
            .WlanConnectionProfileDetails()
            .and_then(|it| it.GetConnectedSsid())
            // Windows keeps it from programs while the user's location is switched off. The
            // profile has the network's name unless the user gave it another.
            .or_else(|_| profile.ProfileName())
            .ok()?
            .to_string();
        (!name.is_empty()).then_some(name)
    };
    Some(Connection {
        carrier,
        ssid: if carrier == Carrier::Wifi {
            ssid()
        } else {
            None
        },
        bars: match carrier {
            Carrier::Wired => None,
            _ => profile.GetSignalBars().and_then(|it| it.Value()).ok(),
        }
        .map(|it| it.min(MOST_BARS)),
        link: Link::default(),
        metered: cost
            .as_ref()
            .and_then(|it| it.NetworkCostType().ok())
            .is_some_and(|it| it == NetworkCostType::Fixed || it == NetworkCostType::Variable),
        roaming: cost.is_some_and(|it| it.Roaming().unwrap_or(false)),
        addresses: Vec::new(),
        mtu: None,
        proxied: false,
        dns: Vec::new(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fr28_windows_says_by_what_this_computer_is_connected() {
        // What it is depends on the computer; that it is asked and watched without an error does
        // not.
        let (words, _heard) = std::sync::mpsc::channel();
        let watch = Watch::new(Wake(words), "S-1-5-18");
        assert!(watch.status.is_some());
        if let Some(found) = watch.now() {
            assert!(found.ssid.is_none() || found.carrier == Carrier::Wifi);
            assert!(found.bars.is_none_or(|it| it <= MOST_BARS));
            assert!(!found.addresses.is_empty());
            assert!(found.link == Link::default() || found.carrier == Carrier::Wifi);
            assert!(found.link.dbm.is_none_or(|it| it < 0));
        }
    }

    #[test]
    fn fr28_the_best_heard_of_a_wifis_links_speaks_for_it() {
        // As `wlanapi.h` lays them out.
        assert_eq!(size_of::<Quality>(), 24);
        assert_eq!(size_of::<QualityOfLink>(), 272);
        let all = Quality {
            phy_type: 11,
            link_quality: 86,
            rx_rate: 780_000,
            tx_rate: 866_700,
            is_multi_link: 1,
            links: 2,
        };
        let heard = |rssi, center| QualityOfLink {
            id: 0,
            center,
            bandwidth: 80,
            rssi,
            rates: 0,
            rate: [0; 126],
        };
        let found = link_of(
            &all,
            [heard(-70, 2_437_000), heard(-57, 5_180_000)].into_iter(),
        );
        assert_eq!((found.dbm, found.mhz), (Some(-57), Some(5180)));
        assert_eq!((found.tx_mbps, found.rx_mbps), (Some(866), Some(780)));
        assert_eq!(
            link_of(&all, [heard(-57, 5180)].into_iter()).mhz,
            Some(5180)
        );
        assert_eq!(link_of(&all, std::iter::empty()).dbm, None);
    }
}
