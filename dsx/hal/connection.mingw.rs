//! What Windows says of the connection it reaches the internet by.

use super::{Address, Back, Carrier, Connection, Wake, MOST_BARS};
use dsx_kernel::networks::Networks;
use std::ffi::c_void;
use windows::Networking::Connectivity::{
    ConnectionProfile, NetworkConnectivityLevel, NetworkCostType, NetworkInformation,
    NetworkStatusChangedEventHandler,
};
use windows_sys::Win32::Foundation::{ERROR_SUCCESS, HANDLE};
use windows_sys::Win32::NetworkManagement::IpHelper::{
    ConvertInterfaceGuidToLuid, ConvertInterfaceLuidToIndex,
};
use windows_sys::Win32::NetworkManagement::WiFi::{
    wlan_notification_msm_signal_quality_change, WlanCloseHandle, WlanOpenHandle,
    WlanRegisterNotification, L2_NOTIFICATION_DATA, WLAN_NOTIFICATION_SOURCE_MSM,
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
    _signal: Option<Signal>,
    proxied: dsx_proxy::host::Proxied,
}

impl Watch {
    pub(super) fn new(wake: Wake, user: &str) -> Self {
        let status =
            NetworkInformation::NetworkStatusChanged(&NetworkStatusChangedEventHandler::new({
                let wake = wake.clone();
                move |_| {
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
            _signal: Signal::new(wake.clone()),
            proxied: dsx_proxy::host::Proxied::new(user, move || wake.wake()),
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
        let index = index(profile)?;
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

/// Has Windows call when the internet is reached, which it finds out by asking for it. A network
/// that stayed while what is behind it was away changes nothing else.
pub(super) struct Internet(Option<i64>);

impl Internet {
    pub(super) fn new(back: Back) -> Self {
        let status = NetworkInformation::NetworkStatusChanged(
            &NetworkStatusChangedEventHandler::new(move |_| {
                let reached = NetworkInformation::GetInternetConnectionProfile();
                if reached.is_ok_and(|it| reaches_internet(&it)) {
                    back();
                }
                Ok(())
            }),
        );
        Self(
            status
                .inspect_err(|error| {
                    eprintln!("connection: Windows tells of no return of the internet: {error}");
                })
                .ok(),
        )
    }
}

impl Drop for Internet {
    fn drop(&mut self) {
        if let Some(status) = self.0 {
            let _ = NetworkInformation::RemoveNetworkStatusChanged(status);
        }
    }
}

struct Signal {
    wlan: HANDLE,
    /// What Windows calls with. It is there until Windows calls no more.
    wake: *mut Wake,
}

unsafe extern "system" fn signal_changed(what: *mut L2_NOTIFICATION_DATA, wake: *mut c_void) {
    // SAFETY: Windows gives a notification, and what it was registered with outlives it.
    let (code, wake) = unsafe { ((*what).NotificationCode, &*wake.cast::<Wake>()) };
    if code == wlan_notification_msm_signal_quality_change as u32 {
        wake.wake();
    }
}

impl Signal {
    fn new(wake: Wake) -> Option<Self> {
        let mut version = 0;
        let mut wlan: HANDLE = std::ptr::null_mut();
        // SAFETY: the host writes a number and a handle.
        if unsafe { WlanOpenHandle(2, std::ptr::null(), &mut version, &mut wlan) } != ERROR_SUCCESS
        {
            return None;
        }
        let this = Self {
            wlan,
            wake: Box::into_raw(Box::new(wake)),
        };
        // SAFETY: the handle is open, and `wake` is there until it is closed.
        let error = unsafe {
            WlanRegisterNotification(
                wlan,
                WLAN_NOTIFICATION_SOURCE_MSM,
                1,
                Some(signal_changed),
                this.wake.cast(),
                std::ptr::null(),
                std::ptr::null_mut(),
            )
        };
        (error == ERROR_SUCCESS).then_some(this)
    }
}

impl Drop for Signal {
    fn drop(&mut self) {
        // SAFETY: a handle of this one's. The call waits for a notification under way.
        unsafe { WlanCloseHandle(self.wlan, std::ptr::null()) };
        // SAFETY: made by `new`, and nobody calls with it any more.
        drop(unsafe { Box::from_raw(self.wake) });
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

/// The number the host has for the profile's adapter.
fn index(profile: &ConnectionProfile) -> Option<u32> {
    let id = profile.NetworkAdapter().ok()?.NetworkAdapterId().ok()?;
    let id = windows_sys::core::GUID::from_u128(id.to_u128());
    let mut index = 0;
    // SAFETY: zeros are no adapter, and the host writes one it knows, then its number.
    let error = unsafe {
        let mut luid = std::mem::zeroed();
        match ConvertInterfaceGuidToLuid(&id, &mut luid) {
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
        metered: cost
            .as_ref()
            .and_then(|it| it.NetworkCostType().ok())
            .is_some_and(|it| it == NetworkCostType::Fixed || it == NetworkCostType::Variable),
        roaming: cost.is_some_and(|it| it.Roaming().unwrap_or(false)),
        addresses: Vec::new(),
        mtu: None,
        proxied: false,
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
        }
    }
}
