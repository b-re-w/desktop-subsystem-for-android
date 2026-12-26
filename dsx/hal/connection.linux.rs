//! What only Linux says of the connection: the kernel says which Wi-Fi it is and how it is heard
//! ([`dsx_kernel::networks::wireless`]), and NetworkManager, where it runs, whether the user pays
//! by how much is sent, and each change of the signal.
//!
//! Both say when something changed (NetworkManager over the system bus); nothing asks them on a
//! timer. Without NetworkManager, no other part of the system knows what a connection costs, and
//! it is taken as free; the signal is then as it was when the kernel told of the network last.

use super::super::{Link, Wake};
use super::{bars_of, Said};
use dsx_kernel::networks::{wireless::Wireless, Kind};
use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::CStr;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::Duration;
use zbus::blocking::{connection::Builder, Connection, MessageIterator};
use zbus::message::Type;
use zbus::zvariant::{OwnedObjectPath, OwnedValue};
use zbus::Message;

const BUS: &str = "org.freedesktop.DBus";
const BUS_PATH: &str = "/org/freedesktop/DBus";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";
const SERVICE: &str = "org.freedesktop.NetworkManager";
const PATH: &str = "/org/freedesktop/NetworkManager";
const DEVICE: &str = "org.freedesktop.NetworkManager.Device";
const WIRELESS: &str = "org.freedesktop.NetworkManager.Device.Wireless";
const ACCESS_POINT: &str = "org.freedesktop.NetworkManager.AccessPoint";

/// How long NetworkManager has to answer: one that hangs is not waited for.
const PATIENCE: Duration = Duration::from_secs(5);

pub(super) struct Desktop {
    wake: Wake,
    /// `None` while the host is on no Wi-Fi.
    wireless: RefCell<Option<Wireless>>,
    manager: Option<Manager>,
}

impl Desktop {
    pub(super) fn new(wake: Wake) -> Self {
        Self {
            manager: Manager::new(wake.clone())
                .inspect_err(|why| eprintln!("connection: NetworkManager is not heard: {why}"))
                .ok(),
            wireless: RefCell::default(),
            wake,
        }
    }

    pub(super) fn now(&self, index: u32, kind: Kind) -> Said {
        let mut said = self.wifi(index, kind);
        if let (Some(manager), Some(name)) = (&self.manager, name_of(index)) {
            let (metered, strength) = manager.now(&name, kind == Kind::Wifi);
            said.metered = metered;
            // The one whose changes are heard says how many bars there are.
            said.bars = strength.map(bars_of_strength).or(said.bars);
        }
        said
    }

    fn wifi(&self, index: u32, kind: Kind) -> Said {
        let mut wireless = self.wireless.borrow_mut();
        if kind != Kind::Wifi {
            *wireless = None;
            return Said::default();
        }
        if wireless.is_none() {
            let wake = self.wake.clone();
            *wireless = Wireless::new(move || wake.wake())
                .inspect_err(|why| eprintln!("connection: the Wi-Fi is not known: {why}"))
                .ok();
        }
        // One it is just leaving has no more to say.
        let Some(joined) = wireless.as_ref().and_then(|it| it.joined(index).ok()) else {
            return Said::default();
        };
        Said {
            ssid: joined.ssid,
            bars: joined.dbm.map(bars_of),
            link: Link {
                bssid: joined.bssid,
                dbm: joined.dbm,
                mhz: joined.mhz,
                tx_mbps: joined.tx_mbps,
                rx_mbps: joined.rx_mbps,
            },
            metered: false,
        }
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

/// NetworkManager's strength is a percentage: from -100 dBm to -40.
fn bars_of_strength(percent: u8) -> u8 {
    bars_of(i32::from(percent.min(100)) * 60 / 100 - 100)
}

/// Whether `NMMetered` says that the user pays by how much is sent: it knows so, or guesses it.
fn is_metered(said: u32) -> bool {
    matches!(said, 1 | 3)
}

/// What the thread that hears NetworkManager compares a word of it with.
#[derive(Debug, Default)]
struct Told {
    /// The access point in use, and the bars it had.
    access_point: Option<String>,
    bars: Option<u8>,
}

/// NetworkManager, whether it runs now or not.
struct Manager {
    bus: Connection,
    told: Arc<Mutex<Told>>,
    /// The words of the objects in use, which are others when another network or access point is.
    rules: RefCell<Vec<String>>,
    thread: Option<JoinHandle<()>>,
}

fn locked(told: &Mutex<Told>) -> MutexGuard<'_, Told> {
    told.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The rule by which the bus passes on that a property of the object at `path` changed.
fn changes_of(path: &str) -> String {
    format!(
        "type='signal',sender='{SERVICE}',path='{path}',interface='{PROPERTIES}',\
         member='PropertiesChanged'"
    )
}

impl Manager {
    fn new(wake: Wake) -> zbus::Result<Self> {
        let bus = Builder::system()?.method_timeout(PATIENCE).build()?;
        let told = Arc::<Mutex<Told>>::default();
        let messages = MessageIterator::from(&bus);
        let thread = thread::Builder::new()
            .name("network manager".into())
            .stack_size(256 << 10)
            .spawn({
                let told = told.clone();
                move || {
                    for message in messages.flatten() {
                        if is_news(&message, &told) {
                            wake.wake();
                        }
                    }
                }
            })?;
        let manager = Self {
            bus,
            told,
            rules: RefCell::default(),
            thread: Some(thread),
        };
        // It may start later than this, and start anew.
        manager.bus_call(
            "AddMatch",
            &format!(
                "type='signal',sender='{BUS}',path='{BUS_PATH}',interface='{BUS}',\
                 member='NameOwnerChanged',arg0='{SERVICE}'"
            ),
        )?;
        manager.bus_call("AddMatch", &changes_of(PATH))?;
        Ok(manager)
    }

    fn bus_call(&self, method: &str, argument: &str) -> zbus::Result<Message> {
        self.bus
            .call_method(Some(BUS), BUS_PATH, Some(BUS), method, &argument)
    }

    fn get<T: TryFrom<OwnedValue>>(&self, path: &str, interface: &str, name: &str) -> Option<T> {
        let answer = (self.bus)
            .call_method(
                Some(SERVICE),
                path,
                Some(PROPERTIES),
                "Get",
                &(interface, name),
            )
            .ok()?;
        let value: OwnedValue = answer.body().deserialize().ok()?;
        value.try_into().ok()
    }

    /// Has the bus pass on the changes of the objects at `paths`, and of no other but the
    /// manager itself.
    fn hear(&self, paths: &[&str]) {
        let wanted: Vec<String> = paths.iter().map(|path| changes_of(path)).collect();
        let mut rules = self.rules.borrow_mut();
        for rule in wanted.iter().filter(|it| !rules.contains(it)) {
            let _ = self.bus_call("AddMatch", rule);
        }
        for rule in rules.iter().filter(|it| !wanted.contains(it)) {
            let _ = self.bus_call("RemoveMatch", rule);
        }
        *rules = wanted;
    }

    /// Whether the user pays by how much is sent on the network `name`, and how strong the
    /// signal is, in percent, when it is a Wi-Fi.
    fn now(&self, name: &str, wifi: bool) -> (bool, Option<u8>) {
        let device = self.device(name);
        let Some(device) = device.as_ref().map(|it| it.as_str()) else {
            self.hear(&[]);
            *locked(&self.told) = Told::default();
            return (false, None);
        };
        // Each is heard before it is asked, so that no change is missed.
        self.hear(&[device]);
        let access_point = (wifi.then(|| self.get(device, WIRELESS, "ActiveAccessPoint")))
            .flatten()
            .filter(|it: &OwnedObjectPath| it.as_str() != "/");
        let mut strength = None;
        if let Some(access_point) = &access_point {
            self.hear(&[device, access_point.as_str()]);
            strength = self.get(access_point.as_str(), ACCESS_POINT, "Strength");
        }
        *locked(&self.told) = Told {
            access_point: access_point.map(|it| it.as_str().to_owned()),
            bars: strength.map(bars_of_strength),
        };
        let metered = self.get(device, DEVICE, "Metered").is_some_and(is_metered);
        (metered, strength)
    }

    /// NetworkManager's object for the network `name`. It is not started for this.
    fn device(&self, name: &str) -> Option<OwnedObjectPath> {
        let runs = self.bus_call("NameHasOwner", SERVICE).ok()?;
        if !runs.body().deserialize::<bool>().ok()? {
            return None;
        }
        (self.bus)
            .call_method(
                Some(SERVICE),
                PATH,
                Some(SERVICE),
                "GetDeviceByIpIface",
                &name,
            )
            .ok()?
            .body()
            .deserialize()
            .ok()
    }
}

/// Whether a message of the bus's says that the connection may be another than was told.
fn is_news(message: &Message, told: &Mutex<Told>) -> bool {
    let header = message.header();
    if header.message_type() != Type::Signal {
        return false;
    }
    match header.member().map(|it| it.as_str()) {
        Some("NameOwnerChanged") => true,
        Some("PropertiesChanged") => {
            type Change = (String, HashMap<String, OwnedValue>, Vec<String>);
            let Ok((interface, changed, _)) = message.body().deserialize::<Change>() else {
                return false;
            };
            let path = header.path().map(|it| it.as_str()).unwrap_or_default();
            changes_it(path, &interface, &changed, &locked(told))
        }
        _ => false,
    }
}

/// Whether what `changed` of the object at `path` changes what was told.
fn changes_it(
    path: &str,
    interface: &str,
    changed: &HashMap<String, OwnedValue>,
    told: &Told,
) -> bool {
    match interface {
        SERVICE => changed.contains_key("PrimaryConnection") || changed.contains_key("Metered"),
        DEVICE => changed.contains_key("Metered"),
        WIRELESS => changed.contains_key("ActiveAccessPoint"),
        ACCESS_POINT => {
            told.access_point.as_deref() == Some(path)
                && (changed.get("Strength"))
                    .and_then(|it| u8::try_from(it).ok())
                    .is_some_and(|it| told.bars != Some(bars_of_strength(it)))
        }
        _ => false,
    }
}

impl Drop for Manager {
    fn drop(&mut self) {
        // Its end ends the messages, and with them the thread.
        let _ = self.bus.clone().close();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn change(name: &str, value: impl Into<OwnedValue>) -> HashMap<String, OwnedValue> {
        HashMap::from([(name.to_owned(), value.into())])
    }

    #[test]
    fn fr28_networkmanager_wakes_for_what_it_changes_and_for_no_other_word() {
        let told = Told {
            access_point: Some("/ap/3".into()),
            bars: Some(bars_of_strength(72)),
        };
        let wakes = |path, interface, changed| changes_it(path, interface, &changed, &told);
        assert!(wakes(PATH, SERVICE, change("PrimaryConnection", 1u32)));
        assert!(wakes("/device/2", DEVICE, change("Metered", 1u32)));
        assert!(wakes(
            "/device/2",
            WIRELESS,
            change("ActiveAccessPoint", 1u32)
        ));
        // The speed is another value all the time.
        assert!(!wakes("/device/2", WIRELESS, change("Bitrate", 866_000u32)));
        // The signal wakes when the bars change, and that of a neighbour's network never.
        assert!(!wakes("/ap/3", ACCESS_POINT, change("Strength", 70u8)));
        assert!(wakes("/ap/3", ACCESS_POINT, change("Strength", 40u8)));
        assert!(!wakes("/ap/4", ACCESS_POINT, change("Strength", 40u8)));
        assert!(!wakes("/ap/3", ACCESS_POINT, change("LastSeen", 40i32)));
    }

    #[test]
    fn fr28_a_connection_networkmanager_knows_or_guesses_to_cost_is_metered() {
        let said: Vec<_> = (0..5).map(is_metered).collect();
        assert_eq!(said, [false, true, false, true, false]);
    }

    #[test]
    fn fr28_networkmanagers_percentage_has_the_bars_of_its_strength() {
        let bars: Vec<_> = [0, 16, 17, 50, 72, 84, 100].map(bars_of_strength).into();
        assert_eq!(bars, [0, 0, 1, 3, 4, 5, 5]);
    }
}
