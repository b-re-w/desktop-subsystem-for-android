//! What only macOS says of the connection: CoreWLAN which Wi-Fi it is and how it is heard, and the
//! Network framework whether it costs (a phone's hotspot) or is to be spared (Low Data Mode).
//!
//! Both say when something changed, on queues of their own; nothing asks them on a timer.
//!
//! From macOS 14 on, CoreWLAN names a network and its access point only to a program that the user
//! gave the location. The service runs for the whole Mac and not in a user's session, where nobody
//! can give it that, and it does not ask. The two are then not told, which Android shows as it
//! shows an app without its own location permission; the signal, the channel and the speed are.
//! CoreWLAN has no speed of what is received.

use super::super::{Link, Wake};
use super::{bars_of, Said};
use block2::RcBlock;
use dsx_base::objc::{class, dispatch_release, ns_string, string_of};
use dsx_kernel::networks::Kind;
use objc2::rc::{autoreleasepool, Retained};
use objc2::runtime::{AnyClass, AnyObject, ClassBuilder, Sel};
use objc2::{msg_send, sel};
use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::{c_char, c_void, CStr};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

#[link(name = "CoreWLAN", kind = "framework")]
extern "C" {}

#[link(name = "Network", kind = "framework")]
extern "C" {
    fn nw_path_monitor_create() -> *mut c_void;
    fn nw_path_monitor_set_queue(monitor: *mut c_void, queue: *mut c_void);
    fn nw_path_monitor_set_update_handler(monitor: *mut c_void, handler: *mut c_void);
    fn nw_path_monitor_start(monitor: *mut c_void);
    fn nw_path_monitor_cancel(monitor: *mut c_void);
    fn nw_path_is_expensive(path: *mut AnyObject) -> bool;
    fn nw_path_is_constrained(path: *mut AnyObject) -> bool;
    fn nw_release(object: *mut c_void);
}

extern "C" {
    fn dispatch_queue_create(label: *const c_char, attributes: *const c_void) -> *mut AnyObject;
}

/// The events of CoreWLAN's this hears (`CWEventType`): the network, its access point and the link
/// are others, and the signal is.
const EVENTS: [isize; 4] = [2, 3, 5, 6];
/// `CWChannelBand`.
const BAND_2: isize = 1;
const BAND_5: isize = 2;
const BAND_6: isize = 3;

pub(super) struct Desktop {
    wake: Wake,
    /// `None` while the Mac is on no Wi-Fi.
    wifi: RefCell<Option<Wifi>>,
    cost: Cost,
}

impl Desktop {
    pub(super) fn new(wake: Wake) -> Self {
        Self {
            cost: Cost::new(wake.clone()),
            wifi: RefCell::default(),
            wake,
        }
    }

    pub(super) fn now(&self, index: u32, kind: Kind) -> Said {
        let mut said = autoreleasepool(|_| self.wifi(index, kind));
        said.metered = self.cost.costs.load(Ordering::Acquire);
        said
    }

    fn wifi(&self, index: u32, kind: Kind) -> Said {
        let mut wifi = self.wifi.borrow_mut();
        if kind != Kind::Wifi {
            *wifi = None;
            return Said::default();
        }
        if wifi.is_none() {
            *wifi = Wifi::new(self.wake.clone())
                .inspect_err(|why| eprintln!("connection: the Wi-Fi is not known: {why}"))
                .ok();
        }
        (wifi.as_ref().zip(name_of(index)))
            .map(|(wifi, name)| wifi.now(&name))
            .unwrap_or_default()
    }
}

fn name_of(index: u32) -> Option<String> {
    let mut room = [0; libc::IF_NAMESIZE];
    // SAFETY: room for the longest name there is.
    if unsafe { libc::if_indextoname(index, room.as_mut_ptr()) }.is_null() {
        return None;
    }
    // SAFETY: the call wrote a terminated name.
    let name = unsafe { CStr::from_ptr(room.as_ptr()) };
    name.to_str().ok().map(str::to_owned)
}

/// Whether the way out costs or is to be spared, as macOS says it now.
struct Cost {
    costs: Arc<AtomicBool>,
    monitor: *mut c_void,
    queue: *mut c_void,
}

impl Cost {
    fn new(wake: Wake) -> Self {
        let costs = Arc::<AtomicBool>::default();
        let told = costs.clone();
        // Told of the way there is once started, and of each change of it.
        let handler = RcBlock::new(move |path: *mut AnyObject| {
            // SAFETY: a path of the framework's, which lives across the call.
            let now = unsafe { nw_path_is_expensive(path) || nw_path_is_constrained(path) };
            if told.swap(now, Ordering::AcqRel) != now {
                wake.wake();
            }
        });
        // SAFETY: a name that ends with a zero; the monitor keeps the queue and a copy of the
        // handler, and this one's drop lets go of both objects.
        unsafe {
            let queue: *mut c_void =
                dispatch_queue_create(c"org.thisisthepy.dsx.cost".as_ptr(), std::ptr::null())
                    .cast();
            let monitor = nw_path_monitor_create();
            nw_path_monitor_set_queue(monitor, queue);
            nw_path_monitor_set_update_handler(monitor, RcBlock::as_ptr(&handler).cast());
            nw_path_monitor_start(monitor);
            Self {
                costs,
                monitor,
                queue,
            }
        }
    }
}

impl Drop for Cost {
    fn drop(&mut self) {
        // SAFETY: made by this one. What the handler uses it holds itself, should it run still.
        unsafe {
            nw_path_monitor_cancel(self.monitor);
            nw_release(self.monitor);
            dispatch_release(self.queue);
        }
    }
}

/// Whom CoreWLAN's word goes to, by its delegate, and the bars that were told last.
type Hearing = HashMap<usize, (Wake, Option<u8>)>;

static HEARING: Mutex<Option<Hearing>> = Mutex::new(None);

fn hearing<T>(with: impl FnOnce(&mut Hearing) -> T) -> T {
    let mut hearing = HEARING.lock().unwrap_or_else(PoisonError::into_inner);
    with(hearing.get_or_insert_default())
}

fn key(delegate: &AnyObject) -> usize {
    std::ptr::from_ref(delegate) as usize
}

unsafe extern "C-unwind" fn another(delegate: &AnyObject, _: Sel, _name: *mut AnyObject) {
    hearing(|all| {
        if let Some((wake, _)) = all.get(&key(delegate)) {
            wake.wake();
        }
    });
}

unsafe extern "C-unwind" fn signal(
    delegate: &AnyObject,
    _: Sel,
    _name: *mut AnyObject,
    dbm: isize,
    _speed: f64,
) {
    hearing(|all| {
        if let Some((wake, bars)) = all.get(&key(delegate)) {
            if strength(dbm).map(bars_of) != *bars {
                wake.wake();
            }
        }
    });
}

fn delegate_class() -> Result<&'static AnyClass, String> {
    static CLASS: OnceLock<Result<&'static AnyClass, String>> = OnceLock::new();
    CLASS
        .get_or_init(|| {
            let mut b = ClassBuilder::new(c"HostWifiDelegate", class(c"NSObject")?)
                .ok_or("the Wi-Fi delegate class is already defined")?;
            // SAFETY: the methods have the types CoreWLAN calls them with.
            unsafe {
                for it in [
                    sel!(ssidDidChangeForWiFiInterfaceWithName:),
                    sel!(bssidDidChangeForWiFiInterfaceWithName:),
                    sel!(linkDidChangeForWiFiInterfaceWithName:),
                ] {
                    b.add_method(it, another as unsafe extern "C-unwind" fn(_, _, _));
                }
                b.add_method(
                    sel!(linkQualityDidChangeForWiFiInterfaceWithName:rssi:transmitRate:),
                    signal as unsafe extern "C-unwind" fn(_, _, _, _, _),
                );
            }
            Ok(b.register())
        })
        .clone()
}

/// CoreWLAN's client, which hears of the Mac's Wi-Fi until this is dropped.
struct Wifi {
    client: Retained<AnyObject>,
    /// The client does not keep it.
    delegate: Retained<AnyObject>,
}

impl Wifi {
    fn new(wake: Wake) -> Result<Self, String> {
        let (client, delegate) = (class(c"CWWiFiClient")?, delegate_class()?);
        // SAFETY: both classes make their objects with `new`.
        let (client, delegate): (Option<_>, Option<_>) =
            unsafe { (msg_send![client, new], msg_send![delegate, new]) };
        let wifi = Self {
            client: client.ok_or("CoreWLAN gives no client")?,
            delegate: delegate.ok_or("no delegate for CoreWLAN")?,
        };
        hearing(|all| all.insert(key(&wifi.delegate), (wake, None)));
        // SAFETY: a live client and its delegate; the error is not asked for.
        unsafe {
            let _: () = msg_send![&*wifi.client, setDelegate: &*wifi.delegate];
            for event in EVENTS {
                let none = std::ptr::null_mut::<*mut AnyObject>();
                let heard: bool =
                    msg_send![&*wifi.client, startMonitoringEventWithType: event, error: none];
                if !heard {
                    eprintln!("connection: CoreWLAN does not tell of its event {event}");
                }
            }
        }
        Ok(wifi)
    }

    /// What CoreWLAN says of the Wi-Fi the Mac's network `name` is on.
    fn now(&self, name: &str) -> Said {
        // SAFETY: CoreWLAN's objects, each asked for being there before it is read.
        let (said, bars) = unsafe {
            let interface: *mut AnyObject =
                msg_send![&*self.client, interfaceWithName: &*ns_string(name)];
            if interface.is_null() {
                return Said::default();
            }
            let ssid = string_of(msg_send![interface, ssid]);
            let bssid = string_of(msg_send![interface, bssid]);
            let dbm = strength(msg_send![interface, rssiValue]);
            let speed: f64 = msg_send![interface, transmitRate];
            let channel: *mut AnyObject = msg_send![interface, wlanChannel];
            let mhz = if channel.is_null() {
                None
            } else {
                let band: isize = msg_send![channel, channelBand];
                let number: isize = msg_send![channel, channelNumber];
                frequency(band, number)
            };
            let bars = dbm.map(bars_of);
            let said = Said {
                ssid: Some(ssid).filter(|it| !it.is_empty()),
                bars,
                link: Link {
                    bssid: address(&bssid),
                    dbm,
                    mhz,
                    tx_mbps: Some(speed as u32).filter(|it| *it > 0),
                    rx_mbps: None,
                },
                metered: false,
            };
            (said, bars)
        };
        hearing(|all| {
            if let Some(told) = all.get_mut(&key(&self.delegate)) {
                told.1 = bars;
            }
        });
        said
    }
}

impl Drop for Wifi {
    fn drop(&mut self) {
        // SAFETY: a live client, which has no delegate and hears nothing after this.
        unsafe {
            let _: () = msg_send![&*self.client, setDelegate: std::ptr::null::<AnyObject>()];
            let none = std::ptr::null_mut::<*mut AnyObject>();
            let _: bool = msg_send![&*self.client, stopMonitoringAllEventsAndReturnError: none];
        }
        hearing(|all| all.remove(&key(&self.delegate)));
    }
}

/// CoreWLAN says 0 for a signal it does not know.
fn strength(dbm: isize) -> Option<i32> {
    i32::try_from(dbm).ok().filter(|it| *it < 0)
}

/// The middle of a channel, in MHz.
fn frequency(band: isize, channel: isize) -> Option<u32> {
    let channel = u32::try_from(channel).ok().filter(|it| *it > 0)?;
    match (band, channel) {
        (BAND_2, 14) => Some(2484),
        (BAND_2, _) => Some(2407 + 5 * channel),
        (BAND_5, _) => Some(5000 + 5 * channel),
        (BAND_6, 2) => Some(5935),
        (BAND_6, _) => Some(5950 + 5 * channel),
        _ => None,
    }
}

/// The address of an access point, which CoreWLAN may write without a leading zero.
fn address(text: &str) -> Option<[u8; 6]> {
    let bytes: Vec<u8> = (text.split(':').map(|it| u8::from_str_radix(it, 16)))
        .collect::<Result<_, _>>()
        .ok()?;
    bytes.try_into().ok()
}

#[cfg(test)]
mod tests {
    use super::super::super::Word;
    use super::*;

    #[test]
    fn fr28_a_channel_has_the_frequency_android_calls_it_by() {
        assert_eq!(frequency(BAND_2, 6), Some(2437));
        assert_eq!(frequency(BAND_2, 14), Some(2484));
        assert_eq!(frequency(BAND_5, 36), Some(5180));
        assert_eq!(frequency(BAND_6, 37), Some(6135));
        assert_eq!(frequency(0, 6), None);
        assert_eq!(frequency(BAND_5, 0), None);
    }

    #[test]
    fn fr28_an_access_point_macos_does_not_name_is_not_made_up() {
        let named = Some([2, 0x1a, 0, 0x3c, 0x4d, 0x5e]);
        assert_eq!(address("2:1a:0:3c:4d:5e"), named);
        assert_eq!(address("02:1a:00:3c:4d:5e"), named);
        assert_eq!(address(""), None);
        assert_eq!(strength(0), None);
        assert_eq!(strength(-57), Some(-57));
    }

    #[test]
    fn fr28_corewlan_wakes_for_another_network_and_for_other_bars() {
        let (words, heard) = std::sync::mpsc::channel();
        // Whether the Mac has a Wi-Fi is its own; the client is there without one too.
        let wifi = Wifi::new(Wake(words)).unwrap();
        hearing(|all| all.get_mut(&key(&wifi.delegate)).unwrap().1 = Some(4));
        let name = ns_string("en0");
        while heard.try_recv().is_ok() {}
        // SAFETY: the delegate has these methods.
        unsafe {
            let _: () = msg_send![
                &*wifi.delegate,
                linkQualityDidChangeForWiFiInterfaceWithName: &*name,
                rssi: -56isize,
                transmitRate: 866.0f64
            ];
            assert!(heard.try_recv().is_err());
            let _: () = msg_send![
                &*wifi.delegate,
                linkQualityDidChangeForWiFiInterfaceWithName: &*name,
                rssi: -75isize,
                transmitRate: 300.0f64
            ];
            assert!(matches!(heard.try_recv(), Ok(Word::Changed)));
            let _: () = msg_send![
                &*wifi.delegate,
                ssidDidChangeForWiFiInterfaceWithName: &*name
            ];
            assert!(matches!(heard.try_recv(), Ok(Word::Changed)));
        }
    }
}
