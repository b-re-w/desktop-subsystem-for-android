//! The settings a user changes from the settings app, kept by the service.
//!
//! Some of them are the user's own: the GPU their window manager renders on, whether their
//! guest may be frozen when idle, the most memory it may have, whether their clipboard is
//! shared with it, file sharing (which of their host folders their guest shows), whether the
//! host's own touch gestures are off while one of their task windows is in front, whether
//! their guest restarts by itself into a guest image the service downloaded, whether it trusts
//! the root certificates added to the computer, where apps that ask to fill the screen show,
//! and the Vulkan driver. The others are the machine's, shared by every user: whether the
//! service updates the program itself, whether it takes pre-releases as well as stable
//! releases, whether it downloads new guest images, and whether the program's processes write
//! the input trace and the per-stage resize trace to their logs.
//!
//! A guest adds settings of its own to the same files ([`GuestLayout`]): each key it declares
//! is written at the place it names among the shared keys, and kept typed by the guest
//! ([`GuestValues`]). The store knows the keys only as names and plain values.
//!
//! Clients read and change them through the local API only. The service keeps them in its
//! own folder, which users cannot write to, so the values a client sees are the values the
//! service acts on.
//!
//! ```text
//! <dir>/machine.json          {"program_updates": true, "prerelease_updates": false,
//!                              "image_updates": true, "input_trace": false,
//!                              "resize_trace": false, <the guest's machine keys>}
//! <dir>/users/<user>.json     {"render_gpu": "display", "freeze": false,
//!                              "memory_limit_mb": 0, "clipboard": true,
//!                              "stop_without_asking": false,
//!                              "file_sharing": true,
//!                              "shared_folders": ["Documents", "Pictures"],
//!                              "touch_gestures_off": true,
//!                              "image_auto_restart": true,
//!                              "start_at_sign_in": true,
//!                              "host_certificates": true,
//!                              "app_full_screen": {"fullscreen": "screen",
//!                                                    "immersive": "window",
//!                                                    "top_edge_reveal": false},
//!                              "vulkan_driver": "auto",
//!                              <the guest's user keys, each at its place>}
//! <dir>/users/<user>.app-windows.json
//!                             the user's window settings for each app
//! <dir>/users/<user>.<name>.json
//!                             a section a guest keeps for the user ([`Section::User`])
//! <dir>/<name>.json           a section a guest keeps for the machine ([`Section::Machine`])
//! ```
//!
//! A guest keeps the larger parts of the settings only it has in sections of its own, which
//! the store keeps as text without knowing what they hold ([`Section`], [`Sections`]).
//!
//! A missing file means the defaults. A user who has never saved settings starts from what
//! the platform finds for them (on Windows, the render GPU in the window manager's own
//! `compositor.json`), so a choice made before the settings app existed is kept.
//!
//! Whether pre-releases are taken starts from the installer that put the program on the
//! computer ([`FileSettings::with_first_channel`]): a pre-release installer takes pre-releases,
//! a stable one does not. The service records that first value when it starts
//! ([`FileSettings::keep_first_channel`]), so an upgrade, whichever installer it comes from,
//! keeps what the computer had.

use dsx_window::compositor::{overlay_windows, window_monitor};
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::de::{self, DeserializeSeed, MapAccess, SeqAccess, Visitor};
use serde::ser::SerializeStruct;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use dsx_files::{file_share, file_write};
use dsx_window::app_windows::{AppWindowSettings, FullScreenDefaults};

use crate::update::program::ReleaseChannel;

/// The longest render GPU value accepted, in characters.
const MAX_RENDER_GPU: usize = 128;

/// The settings as a client sees them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settings {
    /// `display` (the default), `integrated`, `discrete`, or part of a GPU's name.
    pub render_gpu: String,
    /// Whether the user's guest may be frozen when idle. Off by default.
    pub freeze: bool,
    /// The most memory the user's guest may have, in MiB. 0 (the default) is automatic:
    /// the service's default size.
    pub memory_limit_mb: u32,
    /// Whether text copied on the host can be pasted in the user's guest, and the reverse.
    /// On by default.
    pub clipboard: bool,
    /// Whether stopping an app that runs in the background skips the question that confirms
    /// it. Off by default, so the first stop asks.
    pub stop_without_asking: bool,
    /// Whether the service updates the program itself.
    pub program_updates: bool,
    /// Whether the program is updated to pre-releases as well as stable releases (the
    /// pre-release channel). The machine's; it starts from the installer that was used.
    pub prerelease_updates: bool,
    /// Whether the service downloads new guest images.
    pub image_updates: bool,
    /// Whether every process of the program writes the input trace to its log. The machine's;
    /// off by default.
    pub input_trace: bool,
    /// Whether every process of the program writes each stage of each resize to its log. The
    /// machine's; off by default.
    pub resize_trace: bool,
    /// Whether the user's host folders show in their guest. On by default.
    pub file_sharing: bool,
    /// The host folders shared while file sharing is on, by name, in the order of
    /// [`file_share::FOLDERS`]. All of them by default.
    pub shared_folders: Vec<String>,
    /// Whether the host's three- and four-finger touch gestures are off while one of the
    /// user's task windows is in front, so apps get every finger. On by default; the user's
    /// window manager applies it.
    pub touch_gestures_off: bool,
    /// Whether the user's guest restarts by itself into a guest image the service downloaded:
    /// at once while no app window is open, else after asking, or once every window is
    /// closed. On by default; off, a downloaded image waits for the next start.
    pub image_auto_restart: bool,
    /// Whether the user's window manager starts the guest when the user signs in. On by
    /// default; off, the guest starts when an app opens, from Start or from the start command.
    pub start_at_sign_in: bool,
    /// Whether the user's guest trusts, as system certificates, the root certificates a user
    /// or an administrator added to the computer. On by default; it applies at once.
    pub host_certificates: bool,
    /// Where the windows of every app without its own choice show a clear full screen
    /// request and an app hiding both its bars alone: the whole screen and inside the window
    /// by default. The user's own; it applies at once.
    pub app_full_screen: FullScreenDefaults,
    /// Which Vulkan implementation the user's graphics renderer uses: `auto` (the default),
    /// `native` or `dozen` ([`normalise_vulkan_driver`]). The user's own; the window manager
    /// reads it when it starts.
    pub vulkan_driver: String,
    /// The guest's own settings, the user's and the machine's ([`GuestLayout`]).
    pub guest: GuestSettings,
}

impl Default for Settings {
    fn default() -> Settings {
        Settings {
            vulkan_driver: auto(),
            render_gpu: "display".into(),
            freeze: false,
            memory_limit_mb: 0,
            clipboard: true,
            stop_without_asking: false,
            program_updates: true,
            prerelease_updates: false,
            image_updates: true,
            input_trace: false,
            resize_trace: false,
            file_sharing: true,
            shared_folders: file_share::all_folders(),
            touch_gestures_off: true,
            image_auto_restart: true,
            start_at_sign_in: true,
            host_certificates: true,
            app_full_screen: FullScreenDefaults::default(),
            guest: GuestSettings::default(),
        }
    }
}

/// A value of one of the guest's own settings, as the store keeps it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GuestValue {
    /// A switch.
    Bool(bool),
    /// A number from 0 to 65535, such as a port.
    U16(u16),
}

impl Serialize for GuestValue {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match *self {
            GuestValue::Bool(on) => serializer.serialize_bool(on),
            GuestValue::U16(number) => serializer.serialize_u16(number),
        }
    }
}

/// Reads a value of the kind `default` has, so a value of another kind is refused as the
/// field of a struct would refuse it.
struct GuestValueSeed(GuestValue);

impl<'de> DeserializeSeed<'de> for GuestValueSeed {
    type Value = GuestValue;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<GuestValue, D::Error> {
        Ok(match self.0 {
            GuestValue::Bool(_) => GuestValue::Bool(bool::deserialize(deserializer)?),
            GuestValue::U16(_) => GuestValue::U16(u16::deserialize(deserializer)?),
        })
    }
}

/// One of the guest's own settings in the settings files: its key, the shared key it is
/// written after (an empty name puts it first; a name the file does not have, last), its value
/// while the user or the machine has not changed it, and how a value is kept (a port of 0
/// kept as the default port, say); [`GuestKey::as_given`] keeps it as it is.
#[derive(Debug, Clone, Copy)]
pub struct GuestKey {
    pub name: &'static str,
    pub after: &'static str,
    pub default: GuestValue,
    pub keep: fn(GuestValue) -> GuestValue,
}

impl GuestKey {
    /// Keeps a value as it is given.
    pub fn as_given(value: GuestValue) -> GuestValue {
        value
    }
}

/// The guest's own settings in the shared files: the keys in each user's file and in the
/// machine's, in the order they are written. A guest declares it once, as a `static`, and the
/// service's store is made with it ([`FileSettings::new`]). It names the subsystem too, for
/// what the store says where it means the program itself.
#[derive(Debug, Clone, Copy)]
pub struct GuestLayout {
    pub user: &'static [GuestKey],
    pub machine: &'static [GuestKey],
    /// The subsystem's short name ([`dsx_base::identity::Identity::short`]).
    pub subsystem: &'static str,
}

impl GuestLayout {
    /// A guest with no settings of its own in the shared files.
    pub const NONE: GuestLayout = GuestLayout {
        user: &[],
        machine: &[],
        subsystem: UNNAMED,
    };
}

/// What the store says of the program where no subsystem named itself: a store kept in memory,
/// and a layout with no keys of a guest.
const UNNAMED: &str = "the program";

/// The guest's own values of one file, by key, holding only those that differ from the
/// key's default, so two values that mean the same compare equal.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GuestValues(Vec<(&'static str, GuestValue)>);

impl GuestValues {
    /// The value of `key`: its own, or its default.
    pub fn get(&self, key: &GuestKey) -> GuestValue {
        match self.0.binary_search_by(|(name, _)| name.cmp(&key.name)) {
            Ok(at) => self.0[at].1,
            Err(_) => key.default,
        }
    }

    /// Sets `key` to `value` as the key keeps it; its default forgets it.
    pub fn set(&mut self, key: &GuestKey, value: GuestValue) {
        let value = (key.keep)(value);
        match self.0.binary_search_by(|(name, _)| name.cmp(&key.name)) {
            Ok(at) if value == key.default => {
                self.0.remove(at);
            }
            Ok(at) => self.0[at].1 = value,
            Err(_) if value == key.default => {}
            Err(at) => self.0.insert(at, (key.name, value)),
        }
    }

    /// The keys whose values differ between these and `other`, by name in order.
    pub fn changed(&self, other: &GuestValues) -> Vec<&'static str> {
        let mut names: Vec<&'static str> = self
            .0
            .iter()
            .chain(&other.0)
            .map(|(name, _)| *name)
            .collect();
        names.sort_unstable();
        names.dedup();
        let value = |values: &GuestValues, name: &str| {
            values
                .0
                .iter()
                .find(|(each, _)| *each == name)
                .map(|(_, value)| *value)
        };
        names
            .into_iter()
            .filter(|name| value(self, name) != value(other, name))
            .collect()
    }
}

/// The guest's own settings as a client sees them: the user's and the machine's.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GuestSettings {
    pub user: GuestValues,
    pub machine: GuestValues,
}

/// The machine's share of the settings, which the update loops read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MachineSettings {
    pub program_updates: bool,
    /// The release channel: true takes pre-releases too. A file without it reads as the
    /// channel of the installer that was used ([`FileSettings::with_first_channel`]).
    pub prerelease_updates: bool,
    pub image_updates: bool,
    pub input_trace: bool,
    pub resize_trace: bool,
    /// The guest's own settings of the machine ([`GuestLayout::machine`]).
    pub guest: GuestValues,
}

impl MachineSettings {
    /// The release channel the program follows.
    pub fn release_channel(&self) -> ReleaseChannel {
        ReleaseChannel::from_prereleases(self.prerelease_updates)
    }
}

impl Default for MachineSettings {
    fn default() -> MachineSettings {
        MachineSettings {
            program_updates: true,
            prerelease_updates: false,
            image_updates: true,
            input_trace: false,
            resize_trace: false,
            guest: GuestValues::default(),
        }
    }
}

fn display() -> String {
    "display".into()
}

fn auto() -> String {
    VULKAN_DRIVERS[0].into()
}

/// The values of the Vulkan driver setting: `auto` (a native Vulkan driver, and Dozen,
/// Vulkan on Direct3D 12, only when no native driver works), `native` (never Dozen) and
/// `dozen` (only Dozen, to test and compare). The first is the default.
pub const VULKAN_DRIVERS: [&str; 3] = ["auto", "native", "dozen"];

/// Checks a Vulkan driver value and writes it the way it is kept, in lower case. Anything but
/// [`VULKAN_DRIVERS`] is refused, with the values to choose from; the refusal names the
/// program as `subsystem`, its short name.
pub fn normalise_vulkan_driver(value: &str, subsystem: &str) -> Result<String, String> {
    let lower = value.trim().to_ascii_lowercase();
    if VULKAN_DRIVERS.contains(&lower.as_str()) {
        return Ok(lower);
    }
    Err(format!(
        "the Vulkan driver {:?} is not one {subsystem} knows; use auto (a native Vulkan driver, \
         and Dozen only when none works), native (never Dozen) or dozen (only Dozen)",
        value.trim()
    ))
}

/// One user's share of the settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserSettings {
    pub render_gpu: String,
    pub freeze: bool,
    pub memory_limit_mb: u32,
    pub clipboard: bool,
    pub stop_without_asking: bool,
    pub file_sharing: bool,
    pub shared_folders: Vec<String>,
    pub touch_gestures_off: bool,
    pub image_auto_restart: bool,
    pub start_at_sign_in: bool,
    pub host_certificates: bool,
    pub app_full_screen: FullScreenDefaults,
    pub vulkan_driver: String,
    /// The guest's own settings of the user ([`GuestLayout::user`]).
    pub guest: GuestValues,
}

impl Default for UserSettings {
    fn default() -> UserSettings {
        UserSettings {
            vulkan_driver: auto(),
            render_gpu: display(),
            freeze: false,
            memory_limit_mb: 0,
            clipboard: true,
            stop_without_asking: false,
            file_sharing: true,
            shared_folders: file_share::all_folders(),
            touch_gestures_off: true,
            image_auto_restart: true,
            start_at_sign_in: true,
            host_certificates: true,
            app_full_screen: FullScreenDefaults::default(),
            guest: GuestValues::default(),
        }
    }
}

impl UserSettings {
    /// The user's share of `settings`, as kept, with `render_gpu` and `shared_folders`
    /// already checked.
    fn from_settings(
        settings: &Settings,
        render_gpu: String,
        shared_folders: Vec<String>,
    ) -> UserSettings {
        UserSettings {
            render_gpu,
            freeze: settings.freeze,
            memory_limit_mb: settings.memory_limit_mb,
            clipboard: settings.clipboard,
            stop_without_asking: settings.stop_without_asking,
            file_sharing: settings.file_sharing,
            shared_folders,
            touch_gestures_off: settings.touch_gestures_off,
            image_auto_restart: settings.image_auto_restart,
            start_at_sign_in: settings.start_at_sign_in,
            host_certificates: settings.host_certificates,
            app_full_screen: settings.app_full_screen.resolved(),
            // Checked by the caller; a value that does not check is kept as the default.
            vulkan_driver: normalise_vulkan_driver(&settings.vulkan_driver, UNNAMED)
                .unwrap_or_else(|_| auto()),
            guest: settings.guest.user.clone(),
        }
    }
}

/// A part of the settings kept as one JSON object: its shared fields, by key, and the guest's
/// own values of it, written among them where the guest's layout puts them.
trait SharedFields: Sized {
    /// The name of the object in messages about a file that does not read.
    const NAME: &'static str;
    /// The shared keys, in the order they are written.
    const KEYS: &'static [&'static str];

    /// Writes the shared field `key`.
    fn write_field<S: SerializeStruct>(
        &self,
        key: &'static str,
        out: &mut S,
    ) -> Result<(), S::Error>;

    /// Reads the shared field `key` from `value`. A key that is not one of [`Self::KEYS`] is
    /// not passed here.
    fn read_field<'de, D: Deserializer<'de>>(
        &mut self,
        key: &str,
        value: D,
    ) -> Result<(), D::Error>;

    fn guest(&self) -> &GuestValues;
    fn guest_mut(&mut self) -> &mut GuestValues;
}

/// A key of a part as it is written: shared, or the guest's.
#[derive(Clone, Copy)]
enum Field<'a> {
    Shared(&'static str),
    Guest(&'a GuestKey),
}

/// The keys of a part with shared keys `shared` and the guest's `layout`, in the order they
/// are written: the guest's keys that come first, then each shared key followed by the guest's
/// keys written after it, then the guest's keys that name no shared key.
fn written_order<'a>(shared: &'static [&'static str], layout: &'a [GuestKey]) -> Vec<Field<'a>> {
    let mut order = Vec::with_capacity(shared.len() + layout.len());
    order.extend(
        layout
            .iter()
            .filter(|key| key.after.is_empty())
            .map(Field::Guest),
    );
    for &name in shared {
        order.push(Field::Shared(name));
        order.extend(
            layout
                .iter()
                .filter(|key| key.after == name)
                .map(Field::Guest),
        );
    }
    order.extend(
        layout
            .iter()
            .filter(|key| !key.after.is_empty() && !shared.contains(&key.after))
            .map(Field::Guest),
    );
    order
}

/// A part as its file keeps it: every key, in the written order, the guest's included.
struct Kept<'a, T> {
    part: &'a T,
    layout: &'a [GuestKey],
}

impl<T: SharedFields> Serialize for Kept<'_, T> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut out = serializer.serialize_struct(T::NAME, T::KEYS.len() + self.layout.len())?;
        for field in written_order(T::KEYS, self.layout) {
            match field {
                Field::Shared(key) => self.part.write_field(key, &mut out)?,
                Field::Guest(key) => out.serialize_field(key.name, &self.part.guest().get(key))?,
            }
        }
        out.end()
    }
}

/// Reads a part from its file: each shared key as its field reads, each of the guest's keys
/// as its default's kind reads, anything else skipped; a key that is missing keeps its
/// default, and a key given twice is refused.
struct Reading<'a, T> {
    layout: &'a [GuestKey],
    start: T,
}

impl<'de, T: SharedFields> DeserializeSeed<'de> for Reading<'_, T> {
    type Value = T;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<T, D::Error> {
        deserializer.deserialize_struct(T::NAME, T::KEYS, self)
    }
}

/// Reads one shared field into the part.
struct SharedSeed<'a, T> {
    key: &'static str,
    part: &'a mut T,
}

impl<'de, T: SharedFields> DeserializeSeed<'de> for SharedSeed<'_, T> {
    type Value = ();

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<(), D::Error> {
        self.part.read_field(self.key, deserializer)
    }
}

impl<'de, T: SharedFields> Visitor<'de> for Reading<'_, T> {
    type Value = T;

    fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
        write!(formatter, "struct {}", T::NAME)
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<T, A::Error> {
        let mut part = self.start;
        let mut seen = vec![false; T::KEYS.len() + self.layout.len()];
        while let Some(key) = map.next_key::<String>()? {
            if let Some(at) = T::KEYS.iter().position(|shared| *shared == key) {
                if std::mem::replace(&mut seen[at], true) {
                    return Err(de::Error::duplicate_field(T::KEYS[at]));
                }
                map.next_value_seed(SharedSeed {
                    key: T::KEYS[at],
                    part: &mut part,
                })?;
            } else if let Some(at) = self.layout.iter().position(|guest| guest.name == key) {
                let guest = &self.layout[at];
                if std::mem::replace(&mut seen[T::KEYS.len() + at], true) {
                    return Err(de::Error::duplicate_field(guest.name));
                }
                let value = map.next_value_seed(GuestValueSeed(guest.default))?;
                part.guest_mut().set(guest, value);
            } else {
                map.next_value::<de::IgnoredAny>()?;
            }
        }
        Ok(part)
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<T, A::Error> {
        let mut part = self.start;
        for field in written_order(T::KEYS, self.layout) {
            match field {
                Field::Shared(key) => {
                    let seed = SharedSeed {
                        key,
                        part: &mut part,
                    };
                    if seq.next_element_seed(seed)?.is_none() {
                        break;
                    }
                }
                Field::Guest(guest) => {
                    match seq.next_element_seed(GuestValueSeed(guest.default))? {
                        Some(value) => part.guest_mut().set(guest, value),
                        None => break,
                    }
                }
            }
        }
        Ok(part)
    }
}

impl SharedFields for UserSettings {
    const NAME: &'static str = "UserSettings";
    const KEYS: &'static [&'static str] = &[
        "render_gpu",
        "freeze",
        "memory_limit_mb",
        "clipboard",
        "stop_without_asking",
        "file_sharing",
        "shared_folders",
        "touch_gestures_off",
        "image_auto_restart",
        "start_at_sign_in",
        "host_certificates",
        "app_full_screen",
        "vulkan_driver",
    ];

    fn write_field<S: SerializeStruct>(
        &self,
        key: &'static str,
        out: &mut S,
    ) -> Result<(), S::Error> {
        match key {
            "render_gpu" => out.serialize_field(key, &self.render_gpu),
            "freeze" => out.serialize_field(key, &self.freeze),
            "memory_limit_mb" => out.serialize_field(key, &self.memory_limit_mb),
            "clipboard" => out.serialize_field(key, &self.clipboard),
            "stop_without_asking" => out.serialize_field(key, &self.stop_without_asking),
            "file_sharing" => out.serialize_field(key, &self.file_sharing),
            "shared_folders" => out.serialize_field(key, &self.shared_folders),
            "touch_gestures_off" => out.serialize_field(key, &self.touch_gestures_off),
            "image_auto_restart" => out.serialize_field(key, &self.image_auto_restart),
            "start_at_sign_in" => out.serialize_field(key, &self.start_at_sign_in),
            "host_certificates" => out.serialize_field(key, &self.host_certificates),
            "app_full_screen" => out.serialize_field(key, &self.app_full_screen),
            "vulkan_driver" => out.serialize_field(key, &self.vulkan_driver),
            _ => Ok(()),
        }
    }

    fn read_field<'de, D: Deserializer<'de>>(
        &mut self,
        key: &str,
        value: D,
    ) -> Result<(), D::Error> {
        match key {
            "render_gpu" => self.render_gpu = Deserialize::deserialize(value)?,
            "freeze" => self.freeze = Deserialize::deserialize(value)?,
            "memory_limit_mb" => self.memory_limit_mb = Deserialize::deserialize(value)?,
            "clipboard" => self.clipboard = Deserialize::deserialize(value)?,
            "stop_without_asking" => self.stop_without_asking = Deserialize::deserialize(value)?,
            "file_sharing" => self.file_sharing = Deserialize::deserialize(value)?,
            "shared_folders" => self.shared_folders = Deserialize::deserialize(value)?,
            "touch_gestures_off" => self.touch_gestures_off = Deserialize::deserialize(value)?,
            "image_auto_restart" => self.image_auto_restart = Deserialize::deserialize(value)?,
            "start_at_sign_in" => self.start_at_sign_in = Deserialize::deserialize(value)?,
            "host_certificates" => self.host_certificates = Deserialize::deserialize(value)?,
            "app_full_screen" => self.app_full_screen = Deserialize::deserialize(value)?,
            "vulkan_driver" => self.vulkan_driver = Deserialize::deserialize(value)?,
            _ => {
                de::IgnoredAny::deserialize(value)?;
            }
        }
        Ok(())
    }

    fn guest(&self) -> &GuestValues {
        &self.guest
    }

    fn guest_mut(&mut self) -> &mut GuestValues {
        &mut self.guest
    }
}

impl SharedFields for MachineSettings {
    const NAME: &'static str = "MachineSettings";
    const KEYS: &'static [&'static str] = &[
        "program_updates",
        "prerelease_updates",
        "image_updates",
        "input_trace",
        "resize_trace",
    ];

    fn write_field<S: SerializeStruct>(
        &self,
        key: &'static str,
        out: &mut S,
    ) -> Result<(), S::Error> {
        match key {
            "program_updates" => out.serialize_field(key, &self.program_updates),
            "prerelease_updates" => out.serialize_field(key, &self.prerelease_updates),
            "image_updates" => out.serialize_field(key, &self.image_updates),
            "input_trace" => out.serialize_field(key, &self.input_trace),
            "resize_trace" => out.serialize_field(key, &self.resize_trace),
            _ => Ok(()),
        }
    }

    fn read_field<'de, D: Deserializer<'de>>(
        &mut self,
        key: &str,
        value: D,
    ) -> Result<(), D::Error> {
        match key {
            "program_updates" => self.program_updates = Deserialize::deserialize(value)?,
            "prerelease_updates" => self.prerelease_updates = Deserialize::deserialize(value)?,
            "image_updates" => self.image_updates = Deserialize::deserialize(value)?,
            "input_trace" => self.input_trace = Deserialize::deserialize(value)?,
            "resize_trace" => self.resize_trace = Deserialize::deserialize(value)?,
            _ => {
                de::IgnoredAny::deserialize(value)?;
            }
        }
        Ok(())
    }

    fn guest(&self) -> &GuestValues {
        &self.guest
    }

    fn guest_mut(&mut self) -> &mut GuestValues {
        &mut self.guest
    }
}

/// Checks a render GPU value and writes it the way it is kept: the three keywords in lower
/// case, a GPU name as given without the spaces around it.
pub fn normalise_render_gpu(value: &str) -> Result<String, String> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Err(
            "the render GPU is empty; use display, integrated, discrete or part of a GPU's name"
                .into(),
        );
    }
    if trimmed.chars().count() > MAX_RENDER_GPU {
        return Err(format!(
            "the render GPU is longer than {MAX_RENDER_GPU} characters; use part of the GPU's name"
        ));
    }
    if trimmed.chars().any(char::is_control) {
        return Err("the render GPU contains a control character".into());
    }
    let lower = trimmed.to_ascii_lowercase();
    Ok(match lower.as_str() {
        "display" | "integrated" | "discrete" => lower,
        _ => trimmed.to_string(),
    })
}

/// Checks a render GPU value a user asks for against the GPUs of this computer, the names
/// the subsystem's command lists, and writes it the way it is kept. A keyword (`display`, the automatic
/// choice, `integrated` or `discrete`) is always taken. A name must be part of one of `gpus`,
/// ignoring case, as the renderer matches it: a value no GPU has would leave the renderer to
/// rank the GPUs itself while the settings still showed the value as chosen. An empty `gpus`
/// means the platform cannot list its GPUs, so a name is kept as given.
pub fn check_render_gpu_choice<S: AsRef<str>>(value: &str, gpus: &[S]) -> Result<String, String> {
    let kept = normalise_render_gpu(value)?;
    if matches!(kept.as_str(), "display" | "integrated" | "discrete") || gpus.is_empty() {
        return Ok(kept);
    }
    let wanted = kept.to_lowercase();
    if gpus
        .iter()
        .any(|gpu| gpu.as_ref().to_lowercase().contains(&wanted))
    {
        return Ok(kept);
    }
    let names = gpus
        .iter()
        .map(|gpu| format!("\"{}\"", gpu.as_ref()))
        .collect::<Vec<_>>()
        .join(", ");
    Err(format!(
        "no GPU of this computer has \"{kept}\" in its name; use display (the GPU that drives \
         the primary monitor), integrated, discrete or part of one of these names: {names}"
    ))
}

/// The name a user's files in the service's folder start with. The identity becomes a file
/// name, so only the characters SIDs and Unix user IDs use are accepted.
pub fn user_file_stem(user: &str) -> Result<String, String> {
    if user.is_empty()
        || user.len() > 200
        || !user
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == ':' || c == '_')
    {
        return Err(format!(
            "{user:?} is not a user identity the service keeps settings for"
        ));
    }
    Ok(user.replace(':', "_"))
}

/// A value something above the store decides over what the users choose (an organization's
/// policy), as the parts of the settings that follow it read it ([`SettingsStore::decided`]).
/// The store does not know what decides it or which values there are.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decided {
    Flag(bool),
    /// Text as the one who declared the value keeps it, such as `no-sideload`.
    Text(String),
    List(Vec<String>),
}

/// Where the service keeps the settings.
pub trait SettingsStore: Send + Sync {
    /// The settings of `user`, an identity as the transport reports it.
    fn get(&self, user: &str) -> Result<Settings, String>;
    /// Replaces the settings of `user` and the machine's with `settings`, and returns them as
    /// they are now. An invalid value changes nothing.
    fn set(&self, user: &str, settings: &Settings) -> Result<Settings, String>;
    /// The machine's settings, for the update loops. The defaults when they cannot be read.
    fn machine(&self) -> MachineSettings;
    /// Replaces the machine's settings alone, as the service does itself (bringing over a
    /// choice an earlier release kept elsewhere), with no user to act for.
    fn set_machine(&self, machine: MachineSettings) -> Result<(), String>;
    /// Rings `bell` each time the machine's settings may have changed, for the service's own
    /// work that follows them. A closed bell is let go.
    fn ring_on_machine_change(&self, bell: &dsx_protocol::queue::Bell);
    /// The window settings of `user` for every app that has any, by package name.
    fn app_windows(&self, user: &str) -> Result<Vec<AppWindowSettings>, String> {
        let _ = user;
        Ok(Vec::new())
    }
    /// Replaces the window settings of `user` for every app.
    fn set_app_windows(&self, user: &str, apps: &[AppWindowSettings]) -> Result<(), String> {
        let _ = (user, apps);
        Err("this service keeps no window settings for apps".into())
    }
    /// The installed apps of `user`'s guest as it last listed them, as the guest's side wrote
    /// them, kept so they can be shown and set up while it is stopped, even after the host
    /// restarted. The store keeps the bytes without knowing what they hold. `None` when none
    /// were kept.
    fn last_apps_bytes(&self, user: &str) -> Result<Option<StoredBytes>, String> {
        let _ = user;
        Ok(None)
    }
    /// Keeps `bytes` as the installed apps of `user`'s guest, as the guest's side writes them.
    fn set_last_apps_bytes(&self, user: &str, bytes: &[u8]) -> Result<(), String> {
        let _ = (user, bytes);
        Err("this service keeps no list of apps".into())
    }
    /// What `section` holds as the store keeps it; `None` when it holds nothing.
    fn section(&self, section: Section<'_>) -> Result<Option<Stored>, String>;
    /// Replaces what `section` holds with `text`, or forgets it with `None`.
    fn put_section(&self, section: Section<'_>, text: Option<&str>) -> Result<(), String>;
    /// Replaces what `section` holds with what `change` makes of it, with no other change of
    /// the section in between. `None` from `change` forgets it; an error changes nothing.
    fn change_section(
        &self,
        section: Section<'_>,
        change: &mut dyn FnMut(Option<Stored>) -> Result<Option<String>, String>,
    ) -> Result<(), String>;
    /// What something above the store (an organization's policy) decides for the value
    /// `name`; `None` leaves it to the user. A store with nothing above it decides nothing.
    fn decided(&self, name: &str) -> Option<Decided> {
        let _ = name;
        None
    }
}

/// A part of the settings kept beside the shared ones, in a section of its own: one user's, or
/// the machine's. A guest names its sections; the store keeps each as text and knows nothing of
/// what it holds. [`FileSettings`] keeps a user's section in `users/<user>.<name>.json` and the
/// machine's in `<name>.json`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Section<'a> {
    /// The section `name` of the user `user`, an identity as the transport reports it.
    User(&'a str, &'static str),
    /// The machine's section `name`, shared by every user.
    Machine(&'static str),
}

impl Section<'_> {
    fn name(&self) -> &'static str {
        match self {
            Section::User(_, name) | Section::Machine(name) => name,
        }
    }
}

/// A section as the store keeps it: its text, and where it is kept, for a message that says
/// which one does not read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stored {
    pub text: String,
    pub place: String,
}

impl Stored {
    /// The section's value, or why it does not read.
    pub fn parse<T: for<'de> Deserialize<'de>>(&self) -> Result<T, String> {
        serde_json::from_str(&self.text)
            .map_err(|e| format!("the settings in {} are not usable: {e}", self.place))
    }
}

/// Bytes the store keeps for a guest ([`SettingsStore::last_apps_bytes`]), and where they are
/// kept, for a message that says which ones do not read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredBytes {
    pub bytes: Vec<u8>,
    pub place: String,
}

/// `value` as a section keeps it.
pub fn section_text<T: Serialize + ?Sized>(value: &T) -> String {
    serde_json::to_string_pretty(value).expect("settings serialise")
}

/// A section's value read and written as JSON, on any store.
pub trait Sections: SettingsStore {
    /// The value `section` holds; `None` when it holds nothing.
    fn read_section<T: for<'de> Deserialize<'de>>(
        &self,
        section: Section<'_>,
    ) -> Result<Option<T>, String> {
        self.section(section)?
            .map(|stored| stored.parse())
            .transpose()
    }

    /// Keeps `value` in `section`, or forgets what it holds with `None`.
    fn write_section<T: Serialize + ?Sized>(
        &self,
        section: Section<'_>,
        value: Option<&T>,
    ) -> Result<(), String> {
        let text = value.map(section_text);
        self.put_section(section, text.as_deref())
    }
}

impl<S: SettingsStore + ?Sized> Sections for S {}

/// Finds the render GPU a user chose before they first saved settings, if any.
pub type PreviousRenderGpu = Box<dyn Fn(&str) -> Option<String> + Send + Sync>;

/// The settings in JSON files in the service's own folder.
pub struct FileSettings {
    dir: PathBuf,
    layout: &'static GuestLayout,
    previous_render_gpu: Option<PreviousRenderGpu>,
    first_channel: ReleaseChannel,
    lock: Mutex<()>,
    /// Rung when the machine's settings were written.
    machine_changed: dsx_protocol::queue::Bells,
}

/// The settings of a service, in its own folder `dir`, with the guest's own keys in `layout`: with `first_channel`, the channel of
/// the installer that put the program on the computer, for a computer whose settings record none yet,
/// and `previous_render_gpu`, how a user who has never saved settings finds the render GPU
/// they chose before settings existed. Each is left out with `None`.
pub fn service_settings(
    dir: PathBuf,
    layout: &'static GuestLayout,
    first_channel: Option<ReleaseChannel>,
    previous_render_gpu: Option<PreviousRenderGpu>,
) -> FileSettings {
    let mut store = FileSettings::new(dir, layout);
    if let Some(previous) = previous_render_gpu {
        store = store.with_previous_render_gpu(previous);
    }
    if let Some(channel) = first_channel {
        store = store.with_first_channel(channel);
    }
    store
}

/// Records the release channel in `store` when it records none yet
/// ([`FileSettings::keep_first_channel`]) and writes what happened to the service's log, so
/// that every later upgrade keeps the channel and the log says which one it is.
pub fn keep_first_channel_logged(store: &FileSettings, build: &str) {
    match store.keep_first_channel() {
        Ok(channel) => eprintln!(
            "{build}: {} follows the {channel} release channel",
            store.layout.subsystem
        ),
        Err(why) => eprintln!("{build}: recording the release channel failed: {why}"),
    }
}

/// The key of [`MachineSettings::prerelease_updates`] in `machine.json`.
const PRERELEASE_KEY: &str = "prerelease_updates";

impl FileSettings {
    /// The settings in the folder `dir`, with the guest's own keys in `layout`
    /// ([`GuestLayout::NONE`] for a guest with none).
    pub fn new(dir: impl Into<PathBuf>, layout: &'static GuestLayout) -> FileSettings {
        FileSettings {
            dir: dir.into(),
            layout,
            previous_render_gpu: None,
            first_channel: ReleaseChannel::Stable,
            lock: Mutex::new(()),
            machine_changed: dsx_protocol::queue::Bells::default(),
        }
    }

    /// Starts a computer whose settings record no release channel yet on `channel`, the
    /// channel of the installer that put the program here. Stable unless this is called.
    pub fn with_first_channel(mut self, channel: ReleaseChannel) -> FileSettings {
        self.first_channel = channel;
        self
    }

    /// Records the release channel in `machine.json` when it records none yet: the first
    /// value, from [`with_first_channel`](Self::with_first_channel). From then on the file
    /// keeps the channel through every upgrade, until a user changes it. Returns the channel
    /// the computer follows.
    pub fn keep_first_channel(&self) -> Result<ReleaseChannel, String> {
        let _held = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        let path = self.machine_file();
        let recorded = read_json::<serde_json::Value>(&path)?
            .is_some_and(|value| value.get(PRERELEASE_KEY).is_some());
        let machine = self.read_machine()?;
        if !recorded {
            write_json(&path, &self.kept_machine(&machine))?;
        }
        Ok(machine.release_channel())
    }

    /// Starts a user who has never saved settings from the render GPU `previous` finds.
    pub fn with_previous_render_gpu(mut self, previous: PreviousRenderGpu) -> FileSettings {
        self.previous_render_gpu = Some(previous);
        self
    }

    /// `machine` as its file keeps it, with the guest's keys.
    fn kept_machine<'a>(&self, machine: &'a MachineSettings) -> Kept<'a, MachineSettings> {
        Kept {
            part: machine,
            layout: self.layout.machine,
        }
    }

    fn machine_file(&self) -> PathBuf {
        self.dir.join("machine.json")
    }

    fn user_file(&self, user: &str) -> Result<PathBuf, String> {
        Ok(self
            .dir
            .join("users")
            .join(format!("{}.json", user_file_stem(user)?)))
    }

    fn last_apps_file(&self, user: &str) -> Result<PathBuf, String> {
        Ok(self
            .dir
            .join("users")
            .join(format!("{}.apps.bin", user_file_stem(user)?)))
    }

    fn app_windows_file(&self, user: &str) -> Result<PathBuf, String> {
        Ok(self
            .dir
            .join("users")
            .join(format!("{}.app-windows.json", user_file_stem(user)?)))
    }

    /// Where `section` is kept: `users/<user>.<name>.json` for a user's, `<name>.json` for the
    /// machine's.
    fn section_file(&self, section: Section<'_>) -> Result<PathBuf, String> {
        let valid = |name: &str| {
            !name.is_empty()
                && name
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        };
        match section {
            Section::User(user, name) => {
                let stem = user_file_stem(user)?;
                if !valid(name) {
                    return Err(format!(
                        "{name:?} is not a name a settings section can have"
                    ));
                }
                Ok(self.dir.join("users").join(format!("{stem}.{name}.json")))
            }
            Section::Machine(name) => {
                if !valid(name) || name == "machine" {
                    return Err(format!(
                        "{name:?} is not a name a settings section can have"
                    ));
                }
                Ok(self.dir.join(format!("{name}.json")))
            }
        }
    }

    fn read_machine(&self) -> Result<MachineSettings, String> {
        let path = self.machine_file();
        let first = MachineSettings {
            prerelease_updates: self.first_channel.takes_prereleases(),
            ..MachineSettings::default()
        };
        let Some(value) = read_json::<serde_json::Value>(&path)? else {
            return Ok(first);
        };
        let recorded = value.get(PRERELEASE_KEY).is_some();
        let reading = Reading {
            layout: self.layout.machine,
            start: MachineSettings::default(),
        };
        let mut machine = reading
            .deserialize(value)
            .map_err(|e| format!("the settings in {} are not usable: {e}", path.display()))?;
        if !recorded {
            // Saved before the channel existed: the installer's channel, as on a new install.
            machine.prerelease_updates = first.prerelease_updates;
        }
        Ok(machine)
    }

    fn read_user(&self, user: &str) -> Result<UserSettings, String> {
        let reading = Reading {
            layout: self.layout.user,
            start: UserSettings::default(),
        };
        match read_json_with(&self.user_file(user)?, reading)? {
            Some(settings) => Ok(settings),
            None => Ok(UserSettings {
                render_gpu: self
                    .previous_render_gpu
                    .as_ref()
                    .and_then(|previous| previous(user))
                    .and_then(|value| normalise_render_gpu(&value).ok())
                    .unwrap_or_else(display),
                ..UserSettings::default()
            }),
        }
    }
}

pub fn read_json<T: for<'de> Deserialize<'de>>(path: &Path) -> Result<Option<T>, String> {
    read_json_with(path, std::marker::PhantomData::<T>)
}

/// What `path` holds, read with `seed`, as [`serde_json::from_str`] reads it; `None` when there
/// is no file.
fn read_json_with<T>(
    path: &Path,
    seed: impl for<'de> DeserializeSeed<'de, Value = T>,
) -> Result<Option<T>, String> {
    match std::fs::read_to_string(path) {
        Ok(text) => {
            let mut json = serde_json::Deserializer::from_str(&text);
            seed.deserialize(&mut json)
                .and_then(|value| json.end().map(|()| value))
                .map(Some)
                .map_err(|e| format!("the settings in {} are not usable: {e}", path.display()))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("reading the settings {}: {e}", path.display())),
    }
}

/// A user's settings as their file `text` reads with the guest's keys in `layout`, for a
/// guest's tests of its own keys.
pub fn user_from_text(text: &str, layout: &GuestLayout) -> Result<UserSettings, String> {
    let mut json = serde_json::Deserializer::from_str(text);
    Reading {
        layout: layout.user,
        start: UserSettings::default(),
    }
    .deserialize(&mut json)
    .and_then(|value| json.end().map(|()| value))
    .map_err(|e| e.to_string())
}

/// The shared core window layer's records of an app, as files named after each record in a
/// folder (`.0`). They are written as windows close and move, and are made again the next time one
/// does, so they do not wait for the disk as the settings files do.
pub struct RecordsIn<'a>(pub &'a Path);

impl dsx_window::records::RecordStore for RecordsIn<'_> {
    fn read<T: serde::de::DeserializeOwned>(&self, name: &str) -> Result<Option<T>, String> {
        read_json(&self.0.join(name))
    }

    fn write<T: Serialize>(&self, name: &str, value: &T) -> Result<(), String> {
        let path = self.0.join(name);
        let text = serde_json::to_string_pretty(value).expect("a record serialises");
        file_write::replace_in_new_folder(&path, text.as_bytes(), "json.partial")
            .map_err(|e| format!("writing {}: {e}", path.display()))
    }
}

/// What a window program remembers of its app's windows, as files in `dir` (a folder of the
/// user's folder of the subsystem), for every host's window code.
pub struct PlacesIn {
    pub dir: PathBuf,
    /// What the guest says about its apps: its rule for their names.
    pub apps: &'static dsx_window::guest_model::AppModel,
}

impl dsx_window::records::AppPlaces for PlacesIn {
    fn closed_size(&self, package: &str) -> Option<window_monitor::ClosedSize> {
        window_monitor::remembered_closed_size(&RecordsIn(&self.dir), self.apps, package)
    }

    fn remember_closed_size(
        &self,
        package: &str,
        closed: window_monitor::ClosedSize,
    ) -> Result<(), String> {
        window_monitor::remember_closed_size(&RecordsIn(&self.dir), self.apps, package, closed)
    }

    fn monitor(&self, package: &str) -> Option<String> {
        window_monitor::remembered_monitor(&RecordsIn(&self.dir), self.apps, package)
    }

    fn remember_monitor(&self, package: &str, id: &str) -> Result<(), String> {
        window_monitor::remember_monitor(&RecordsIn(&self.dir), self.apps, package, id)
    }

    fn overlay_plane(&self, package: &str) -> Option<overlay_windows::Anchor> {
        overlay_windows::remembered(&RecordsIn(&self.dir), self.apps, package)
    }

    fn remember_overlay_plane(
        &self,
        package: &str,
        anchor: overlay_windows::Anchor,
    ) -> Result<(), String> {
        overlay_windows::remember(&RecordsIn(&self.dir), self.apps, package, anchor)
    }
}

/// Writes `value` to `path` for what a user chose: a reader never sees half a file, and it is on
/// the disk when this returns, so a computer that loses its power has the old choice or the new
/// one.
pub fn write_json<T: Serialize>(path: &Path, value: &T) -> Result<(), String> {
    write_text(
        path,
        &serde_json::to_string_pretty(value).expect("settings serialise"),
    )
}

/// Writes `text` to `path` as [`write_json`] does.
fn write_text(path: &Path, text: &str) -> Result<(), String> {
    file_write::replace_on_disk(path, text.as_bytes(), "json.partial")
        .map_err(|e| format!("writing {}: {e}", path.display()))
}

/// A user's settings and the machine's, as a client sees them together.
fn combine(mine: UserSettings, machine: MachineSettings) -> Settings {
    Settings {
        render_gpu: mine.render_gpu,
        freeze: mine.freeze,
        memory_limit_mb: mine.memory_limit_mb,
        clipboard: mine.clipboard,
        stop_without_asking: mine.stop_without_asking,
        program_updates: machine.program_updates,
        prerelease_updates: machine.prerelease_updates,
        image_updates: machine.image_updates,
        input_trace: machine.input_trace,
        resize_trace: machine.resize_trace,
        file_sharing: mine.file_sharing,
        // A folder name a later release no longer knows is dropped rather than refused, so
        // a file kept by another release still reads.
        shared_folders: file_share::normalise_folders(&mine.shared_folders)
            .unwrap_or_else(|_| file_share::known_folders(&mine.shared_folders)),
        touch_gestures_off: mine.touch_gestures_off,
        image_auto_restart: mine.image_auto_restart,
        start_at_sign_in: mine.start_at_sign_in,
        host_certificates: mine.host_certificates,
        app_full_screen: mine.app_full_screen.resolved(),
        // A value a later release no longer knows reads as the default.
        vulkan_driver: normalise_vulkan_driver(&mine.vulkan_driver, UNNAMED)
            .unwrap_or_else(|_| auto()),
        guest: GuestSettings {
            user: mine.guest,
            machine: machine.guest,
        },
    }
}

/// The machine's share of `settings`.
fn machine_part(settings: &Settings) -> MachineSettings {
    MachineSettings {
        program_updates: settings.program_updates,
        prerelease_updates: settings.prerelease_updates,
        image_updates: settings.image_updates,
        input_trace: settings.input_trace,
        resize_trace: settings.resize_trace,
        guest: settings.guest.machine.clone(),
    }
}

impl SettingsStore for FileSettings {
    fn get(&self, user: &str) -> Result<Settings, String> {
        let _held = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        let mine = self.read_user(user)?;
        let machine = self.read_machine()?;
        Ok(combine(mine, machine))
    }

    fn set(&self, user: &str, settings: &Settings) -> Result<Settings, String> {
        let render_gpu = normalise_render_gpu(&settings.render_gpu)?;
        let vulkan_driver =
            normalise_vulkan_driver(&settings.vulkan_driver, self.layout.subsystem)?;
        let shared_folders = file_share::normalise_folders(&settings.shared_folders)?;
        let user_file = self.user_file(user)?;
        let _held = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        let mine =
            UserSettings::from_settings(settings, render_gpu.clone(), shared_folders.clone());
        write_json(
            &user_file,
            &Kept {
                part: &mine,
                layout: self.layout.user,
            },
        )?;
        write_json(
            &self.machine_file(),
            &self.kept_machine(&machine_part(settings)),
        )?;
        self.machine_changed.ring();
        Ok(Settings {
            render_gpu,
            vulkan_driver,
            shared_folders,
            app_full_screen: settings.app_full_screen.resolved(),
            ..settings.clone()
        })
    }

    fn machine(&self) -> MachineSettings {
        let _held = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        self.read_machine().unwrap_or_else(|why| {
            eprintln!("settings: {why}; using the defaults");
            MachineSettings {
                prerelease_updates: self.first_channel.takes_prereleases(),
                ..MachineSettings::default()
            }
        })
    }

    fn ring_on_machine_change(&self, bell: &dsx_protocol::queue::Bell) {
        self.machine_changed.add(bell.clone());
    }

    fn set_machine(&self, machine: MachineSettings) -> Result<(), String> {
        let _held = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        write_json(&self.machine_file(), &self.kept_machine(&machine))?;
        self.machine_changed.ring();
        Ok(())
    }

    fn app_windows(&self, user: &str) -> Result<Vec<AppWindowSettings>, String> {
        let file = self.app_windows_file(user)?;
        let _held = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        read_json(&file).map(Option::unwrap_or_default)
    }

    fn set_app_windows(&self, user: &str, apps: &[AppWindowSettings]) -> Result<(), String> {
        let file = self.app_windows_file(user)?;
        let _held = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        write_json(&file, &apps)
    }

    fn last_apps_bytes(&self, user: &str) -> Result<Option<StoredBytes>, String> {
        let file = self.last_apps_file(user)?;
        let _held = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        match std::fs::read(&file) {
            Ok(bytes) => Ok(Some(StoredBytes {
                bytes,
                place: file.display().to_string(),
            })),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(format!("reading the list of apps {}: {e}", file.display())),
        }
    }

    fn set_last_apps_bytes(&self, user: &str, bytes: &[u8]) -> Result<(), String> {
        let file = self.last_apps_file(user)?;
        let _held = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(dir) = file.parent() {
            std::fs::create_dir_all(dir).map_err(|e| format!("creating {}: {e}", dir.display()))?;
        }
        let partial = file.with_extension("bin.partial");
        std::fs::write(&partial, bytes)
            .map_err(|e| format!("writing {}: {e}", partial.display()))?;
        std::fs::rename(&partial, &file).map_err(|e| format!("replacing {}: {e}", file.display()))
    }

    fn section(&self, section: Section<'_>) -> Result<Option<Stored>, String> {
        let file = self.section_file(section)?;
        let _held = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        read_stored(&file)
    }

    fn put_section(&self, section: Section<'_>, text: Option<&str>) -> Result<(), String> {
        let file = self.section_file(section)?;
        let _held = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        keep_text(&file, text)
    }

    fn change_section(
        &self,
        section: Section<'_>,
        change: &mut dyn FnMut(Option<Stored>) -> Result<Option<String>, String>,
    ) -> Result<(), String> {
        let file = self.section_file(section)?;
        let _held = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        let text = change(read_stored(&file)?)?;
        keep_text(&file, text.as_deref())
    }
}

/// What `path` holds, as a section keeps it; `None` when there is no file.
fn read_stored(path: &Path) -> Result<Option<Stored>, String> {
    match std::fs::read_to_string(path) {
        Ok(text) => Ok(Some(Stored {
            text,
            place: path.display().to_string(),
        })),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("reading the settings {}: {e}", path.display())),
    }
}

/// Writes `text` to `path`, or removes the file with `None`; a file that is not there is not
/// an error.
fn keep_text(path: &Path, text: Option<&str>) -> Result<(), String> {
    match text {
        Some(text) => write_text(path, text),
        None => match std::fs::remove_file(path) {
            // What the user took back does not return after a loss of power.
            Ok(()) => file_write::sync_folder(path.parent().unwrap_or(Path::new("")))
                .map_err(|e| format!("removing {}: {e}", path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(format!("removing {}: {e}", path.display())),
        },
    }
}

/// Settings kept in memory, for tests and for a service that keeps no folder.
#[derive(Default)]
pub struct MemorySettings {
    users: Mutex<std::collections::HashMap<String, UserSettings>>,
    machine: Mutex<MachineSettings>,
    app_windows: Mutex<std::collections::HashMap<String, Vec<AppWindowSettings>>>,
    last_apps: Mutex<std::collections::HashMap<String, Vec<u8>>>,
    /// Each section's text, by its user (`None` for the machine's) and its name.
    sections: Mutex<std::collections::HashMap<(Option<String>, &'static str), String>>,
    /// Rung when the machine's settings were set.
    machine_changed: dsx_protocol::queue::Bells,
}

impl MemorySettings {
    fn section_key(section: Section<'_>) -> (Option<String>, &'static str) {
        match section {
            Section::User(user, name) => (Some(user.to_string()), name),
            Section::Machine(name) => (None, name),
        }
    }

    fn stored(section: Section<'_>, text: Option<&String>) -> Option<Stored> {
        text.map(|text| Stored {
            text: text.clone(),
            place: format!("the {} section kept in memory", section.name()),
        })
    }
}

impl SettingsStore for MemorySettings {
    fn get(&self, user: &str) -> Result<Settings, String> {
        let mine = self
            .users
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(user)
            .cloned()
            .unwrap_or_default();
        Ok(combine(mine, self.machine()))
    }

    fn set(&self, user: &str, settings: &Settings) -> Result<Settings, String> {
        let render_gpu = normalise_render_gpu(&settings.render_gpu)?;
        let vulkan_driver = normalise_vulkan_driver(&settings.vulkan_driver, UNNAMED)?;
        let shared_folders = file_share::normalise_folders(&settings.shared_folders)?;
        self.users.lock().unwrap_or_else(|e| e.into_inner()).insert(
            user.to_string(),
            UserSettings::from_settings(settings, render_gpu.clone(), shared_folders.clone()),
        );
        *self.machine.lock().unwrap_or_else(|e| e.into_inner()) = machine_part(settings);
        self.machine_changed.ring();
        Ok(Settings {
            render_gpu,
            vulkan_driver,
            shared_folders,
            app_full_screen: settings.app_full_screen.resolved(),
            ..settings.clone()
        })
    }

    fn machine(&self) -> MachineSettings {
        self.machine
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    fn ring_on_machine_change(&self, bell: &dsx_protocol::queue::Bell) {
        self.machine_changed.add(bell.clone());
    }

    fn set_machine(&self, machine: MachineSettings) -> Result<(), String> {
        *self.machine.lock().unwrap_or_else(|e| e.into_inner()) = machine;
        self.machine_changed.ring();
        Ok(())
    }

    fn app_windows(&self, user: &str) -> Result<Vec<AppWindowSettings>, String> {
        Ok(self
            .app_windows
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(user)
            .cloned()
            .unwrap_or_default())
    }

    fn set_app_windows(&self, user: &str, apps: &[AppWindowSettings]) -> Result<(), String> {
        self.app_windows
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(user.to_string(), apps.to_vec());
        Ok(())
    }

    fn last_apps_bytes(&self, user: &str) -> Result<Option<StoredBytes>, String> {
        Ok(self
            .last_apps
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(user)
            .map(|bytes| StoredBytes {
                bytes: bytes.clone(),
                place: "the list of apps kept in memory".into(),
            }))
    }

    fn set_last_apps_bytes(&self, user: &str, bytes: &[u8]) -> Result<(), String> {
        self.last_apps
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(user.to_string(), bytes.to_vec());
        Ok(())
    }

    fn section(&self, section: Section<'_>) -> Result<Option<Stored>, String> {
        let sections = self.sections.lock().unwrap_or_else(|e| e.into_inner());
        Ok(Self::stored(
            section,
            sections.get(&Self::section_key(section)),
        ))
    }

    fn put_section(&self, section: Section<'_>, text: Option<&str>) -> Result<(), String> {
        let mut sections = self.sections.lock().unwrap_or_else(|e| e.into_inner());
        let key = Self::section_key(section);
        match text {
            Some(text) => sections.insert(key, text.to_string()),
            None => sections.remove(&key),
        };
        Ok(())
    }

    fn change_section(
        &self,
        section: Section<'_>,
        change: &mut dyn FnMut(Option<Stored>) -> Result<Option<String>, String>,
    ) -> Result<(), String> {
        let mut sections = self.sections.lock().unwrap_or_else(|e| e.into_inner());
        let key = Self::section_key(section);
        match change(Self::stored(section, sections.get(&key)))? {
            Some(text) => sections.insert(key, text),
            None => sections.remove(&key),
        };
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("dsx-settings-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn fr17_settings_default_to_the_display_gpu_freeze_off_and_updates_on() {
        let dir = scratch("defaults");
        let store = FileSettings::new(&dir, &GuestLayout::NONE);
        let settings = store.get("S-1-5-21-1-2-3-1001").unwrap();
        assert_eq!(settings, Settings::default());
        assert_eq!(settings.render_gpu, "display");
        assert!(
            !settings.freeze,
            "freeze is off unless the user turns it on"
        );
        assert_eq!(store.machine(), MachineSettings::default());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The flush opens the folder to read it, and nothing else of a write does: in a folder that
    /// can be written and not listed, a write that waits for the disk cannot say it is done.
    #[cfg(unix)]
    #[test]
    fn fr17_a_choice_is_kept_only_once_its_name_is_on_the_disk() {
        use std::os::unix::fs::PermissionsExt;
        let mode = |folder: &Path, mode: u32| {
            std::fs::set_permissions(folder, std::fs::Permissions::from_mode(mode)).unwrap();
        };
        let dir = scratch("on-disk");
        let user = "S-1-5-21-1-2-3-1001";
        let store = FileSettings::new(&dir, &GuestLayout::NONE);
        store.set(user, &Settings::default()).unwrap();
        store
            .put_section(Section::User(user, "one"), Some("1"))
            .unwrap();
        let file = store.section_file(Section::User(user, "one")).unwrap();
        let folder = file.parent().unwrap().to_path_buf();
        mode(&folder, 0o300);
        // An administrator lists every folder, so there is nothing to see here as one.
        if std::fs::read_dir(&folder).is_err() {
            assert!(store.set(user, &Settings::default()).is_err());
            assert!(store
                .put_section(Section::User(user, "one"), Some("2"))
                .is_err());
            assert!(store.put_section(Section::User(user, "one"), None).is_err());
            // A window's record is made again, so it does not wait.
            use dsx_window::records::RecordStore;
            RecordsIn(&folder).write("window.json", &1).unwrap();
        }
        mode(&folder, 0o700);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn fr23_the_last_list_of_apps_outlives_the_service() {
        let dir = scratch("last-apps");
        let user = "S-1-5-21-1-2-3-1001";
        let store = FileSettings::new(&dir, &GuestLayout::NONE);
        assert_eq!(
            store.last_apps_bytes(user).unwrap(),
            None,
            "nothing kept yet"
        );
        let apps = [0x0a, 0x05, b'C', b'l', b'o', b'c', b'k'];
        store.set_last_apps_bytes(user, &apps).unwrap();
        assert_eq!(
            FileSettings::new(&dir, &GuestLayout::NONE)
                .last_apps_bytes(user)
                .unwrap()
                .map(|kept| kept.bytes),
            Some(apps.to_vec())
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn fr29_file_sharing_is_on_with_every_folder_by_default() {
        let dir = scratch("sharing-default");
        let settings = FileSettings::new(&dir, &GuestLayout::NONE)
            .get("S-1-5-21-1-2-3-1001")
            .unwrap();
        assert!(settings.file_sharing);
        assert_eq!(settings.shared_folders, file_share::all_folders());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn fr29_chosen_folders_are_kept_and_an_unknown_one_is_refused() {
        let dir = scratch("sharing-chosen");
        let store = FileSettings::new(&dir, &GuestLayout::NONE);
        let user = "S-1-5-21-1-2-3-1001";
        let chosen = Settings {
            file_sharing: false,
            shared_folders: vec!["pictures".into(), "Documents".into(), "Pictures".into()],
            ..Settings::default()
        };
        let kept = store.set(user, &chosen).unwrap();
        assert_eq!(kept.shared_folders, ["Documents", "Pictures"]);
        let again = FileSettings::new(&dir, &GuestLayout::NONE)
            .get(user)
            .unwrap();
        assert!(!again.file_sharing);
        assert_eq!(again.shared_folders, ["Documents", "Pictures"]);
        let unknown = Settings {
            shared_folders: vec!["C:\\".into()],
            ..Settings::default()
        };
        assert!(store.set(user, &unknown).is_err());
        assert_eq!(
            store.get(user).unwrap().shared_folders,
            ["Documents", "Pictures"]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn fr17_saved_settings_are_read_back_per_user_and_per_machine() {
        let dir = scratch("saved");
        let store = FileSettings::new(&dir, &GuestLayout::NONE);
        let saved = store
            .set(
                "S-1-5-21-1-2-3-1001",
                &Settings {
                    render_gpu: " Discrete ".into(),
                    freeze: true,
                    memory_limit_mb: 0,
                    clipboard: false,
                    stop_without_asking: false,
                    program_updates: false,
                    prerelease_updates: true,
                    image_updates: true,
                    input_trace: true,
                    resize_trace: false,
                    file_sharing: false,
                    shared_folders: vec!["Pictures".into()],
                    touch_gestures_off: false,
                    image_auto_restart: true,
                    start_at_sign_in: true,
                    host_certificates: true,
                    app_full_screen: dsx_window::app_windows::FullScreenDefaults::default(),
                    vulkan_driver: " Dozen ".into(),
                    guest: GuestSettings::default(),
                },
            )
            .unwrap();
        assert_eq!(saved.render_gpu, "discrete");
        assert_eq!(saved.vulkan_driver, "dozen");

        let again = FileSettings::new(&dir, &GuestLayout::NONE);
        let mine = again.get("S-1-5-21-1-2-3-1001").unwrap();
        assert_eq!(mine.render_gpu, "discrete");
        assert!(mine.freeze);
        assert!(!mine.clipboard);
        assert!(!mine.program_updates);
        // Another user has their own GPU and freeze, and shares the machine's updates.
        let theirs = again.get("S-1-5-21-1-2-3-1002").unwrap();
        assert_eq!(theirs.render_gpu, "display");
        assert!(!theirs.freeze);
        assert!(theirs.clipboard);
        assert!(!theirs.program_updates);
        assert!(!again.machine().program_updates);
        assert!(theirs.prerelease_updates, "the channel is the machine's");
        assert_eq!(mine.vulkan_driver, "dozen");
        assert_eq!(
            theirs.vulkan_driver, "auto",
            "the Vulkan driver is the user's own"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn pr3_the_vulkan_driver_is_auto_native_or_dozen_and_nothing_else() {
        assert_eq!(Settings::default().vulkan_driver, "auto");
        assert_eq!(UserSettings::default().vulkan_driver, "auto");
        assert_eq!(
            normalise_vulkan_driver(" Native ", UNNAMED).unwrap(),
            "native"
        );
        assert_eq!(normalise_vulkan_driver("DOZEN", UNNAMED).unwrap(), "dozen");
        assert_eq!(normalise_vulkan_driver("auto", UNNAMED).unwrap(), "auto");
        for bad in ["", "swiftshader", "dzn", "warp"] {
            let refused = normalise_vulkan_driver(bad, UNNAMED).unwrap_err();
            assert!(
                refused.contains("auto") && refused.contains("dozen"),
                "{refused}"
            );
        }
    }

    #[test]
    fn pr3_an_invalid_vulkan_driver_changes_nothing() {
        let dir = scratch("invalid-vulkan");
        let store = FileSettings::new(&dir, &GuestLayout::NONE);
        let error = store
            .set(
                "uid:1000",
                &Settings {
                    vulkan_driver: "lavapipe".into(),
                    ..Settings::default()
                },
            )
            .unwrap_err();
        assert!(error.contains("Vulkan driver"), "{error}");
        assert!(!dir.exists(), "nothing was written");
        let memory = MemorySettings::default();
        assert!(memory
            .set(
                "uid:1000",
                &Settings {
                    vulkan_driver: "lavapipe".into(),
                    ..Settings::default()
                }
            )
            .is_err());
        assert_eq!(memory.get("uid:1000").unwrap().vulkan_driver, "auto");
    }

    #[test]
    fn pr3_a_settings_file_without_the_vulkan_driver_reads_as_auto() {
        let dir = scratch("vulkan-missing");
        std::fs::create_dir_all(dir.join("users")).unwrap();
        std::fs::write(
            dir.join("users").join("uid_1000.json"),
            r#"{"render_gpu": "display", "vulkan_driver": "something-newer"}"#,
        )
        .unwrap();
        let store = FileSettings::new(&dir, &GuestLayout::NONE);
        assert_eq!(store.get("uid:1000").unwrap().vulkan_driver, "auto");
        assert_eq!(store.get("uid:1001").unwrap().vulkan_driver, "auto");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn fr17_an_invalid_render_gpu_changes_nothing() {
        let dir = scratch("invalid");
        let store = FileSettings::new(&dir, &GuestLayout::NONE);
        for bad in ["", "   ", "a\nb", &"x".repeat(MAX_RENDER_GPU + 1)] {
            let error = store
                .set(
                    "uid:1000",
                    &Settings {
                        render_gpu: bad.to_string(),
                        program_updates: false,
                        ..Settings::default()
                    },
                )
                .unwrap_err();
            assert!(error.contains("render GPU"), "{error}");
        }
        assert!(store.machine().program_updates);
        assert!(!dir.exists(), "nothing was written");
    }

    #[test]
    fn fr13_clipboard_sharing_is_on_by_default_and_kept_when_turned_off() {
        let dir = scratch("clipboard");
        let store = FileSettings::new(&dir, &GuestLayout::NONE);
        assert!(store.get("uid:1000").unwrap().clipboard);
        // A file saved before the setting existed keeps it on.
        std::fs::create_dir_all(dir.join("users")).unwrap();
        std::fs::write(
            dir.join("users").join("uid_1001.json"),
            r#"{"render_gpu": "display", "freeze": true}"#,
        )
        .unwrap();
        assert!(store.get("uid:1001").unwrap().clipboard);
        store
            .set(
                "uid:1000",
                &Settings {
                    clipboard: false,
                    ..Settings::default()
                },
            )
            .unwrap();
        assert!(
            !FileSettings::new(&dir, &GuestLayout::NONE)
                .get("uid:1000")
                .unwrap()
                .clipboard
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn fr24_stopping_asks_by_default_and_do_not_ask_again_is_kept() {
        let dir = scratch("stop");
        let store = FileSettings::new(&dir, &GuestLayout::NONE);
        assert!(!store.get("uid:1000").unwrap().stop_without_asking);
        // A file saved before the setting existed asks.
        std::fs::create_dir_all(dir.join("users")).unwrap();
        std::fs::write(
            dir.join("users").join("uid_1001.json"),
            r#"{"render_gpu": "display", "clipboard": false}"#,
        )
        .unwrap();
        assert!(!store.get("uid:1001").unwrap().stop_without_asking);
        store
            .set(
                "uid:1000",
                &Settings {
                    stop_without_asking: true,
                    ..Settings::default()
                },
            )
            .unwrap();
        let again = FileSettings::new(&dir, &GuestLayout::NONE);
        assert!(again.get("uid:1000").unwrap().stop_without_asking);
        assert!(!again.get("uid:1001").unwrap().stop_without_asking);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn fr28_a_file_that_still_chooses_a_network_is_read_without_it() {
        let dir = scratch("network");
        std::fs::create_dir_all(dir.join("users")).unwrap();
        let file = dir.join("users").join("uid_1000.json");
        // From before the guest used the computer's own network, whatever was kept there.
        for kept in ["true", "false", "\"lan\""] {
            let text = format!(r#"{{"freeze": true, "advanced_networking": {kept}}}"#);
            std::fs::write(&file, text).unwrap();
            let store = FileSettings::new(&dir, &GuestLayout::NONE);
            let read = store.get("uid:1000").unwrap();
            let expected = Settings {
                freeze: true,
                ..Settings::default()
            };
            assert_eq!(read, expected, "the rest of the file holds");
            // The next change writes the file without it.
            store.set("uid:1000", &read).unwrap();
            let text = std::fs::read_to_string(&file).unwrap();
            assert!(!text.contains("advanced_networking"), "{text}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn fr19_trace_switches_are_machine_settings_off_by_default() {
        let dir = scratch("traces");
        let store = FileSettings::new(&dir, &GuestLayout::NONE);
        let settings = store.get("uid:1000").unwrap();
        assert!(!settings.input_trace && !settings.resize_trace);
        // A file saved before the switches existed keeps them off.
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("machine.json"), r#"{"program_updates": true}"#).unwrap();
        assert!(!store.machine().input_trace);
        store
            .set(
                "uid:1000",
                &Settings {
                    input_trace: true,
                    resize_trace: true,
                    ..Settings::default()
                },
            )
            .unwrap();
        let again = FileSettings::new(&dir, &GuestLayout::NONE);
        assert!(again.machine().input_trace && again.machine().resize_trace);
        // The machine's: another user sees them on too.
        assert!(again.get("uid:1001").unwrap().input_trace);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn fr17_a_gpu_name_keeps_its_case() {
        assert_eq!(normalise_render_gpu(" RTX 4050 ").unwrap(), "RTX 4050");
        assert_eq!(normalise_render_gpu("INTEGRATED").unwrap(), "integrated");
    }

    #[test]
    fn pr3_a_render_gpu_no_gpu_of_this_computer_has_is_rejected() {
        // The GPUs the subsystem's command listed on the reporter's laptop.
        let gpus = ["Intel(R) UHD Graphics"];
        let refused = check_render_gpu_choice("bogusvalue", &gpus).unwrap_err();
        assert!(refused.contains("\"bogusvalue\""), "{refused}");
        assert!(refused.contains("\"Intel(R) UHD Graphics\""), "{refused}");
        assert!(refused.contains("display"), "{refused}");
        assert!(check_render_gpu_choice("RTX", &gpus).is_err());
        assert!(check_render_gpu_choice("  ", &gpus).is_err());
    }

    #[test]
    fn pr3_a_render_gpu_keyword_or_part_of_a_listed_name_is_taken() {
        let gpus = [
            "Intel(R) Arc(TM) Graphics",
            "NVIDIA GeForce RTX 4050 Laptop GPU",
        ];
        // The automatic choice and the other keywords are taken whatever the GPUs are.
        assert_eq!(
            check_render_gpu_choice("display", &gpus).unwrap(),
            "display"
        );
        assert_eq!(
            check_render_gpu_choice("Display", &gpus).unwrap(),
            "display"
        );
        assert_eq!(
            check_render_gpu_choice("INTEGRATED", &gpus).unwrap(),
            "integrated"
        );
        assert_eq!(
            check_render_gpu_choice("discrete", &gpus).unwrap(),
            "discrete"
        );
        // A name matches ignoring case, as the renderer matches it, and keeps its case.
        assert_eq!(
            check_render_gpu_choice(" rtx 4050 ", &gpus).unwrap(),
            "rtx 4050"
        );
        assert_eq!(check_render_gpu_choice("Arc", &gpus).unwrap(), "Arc");
        // A platform that cannot list its GPUs keeps a name as given.
        let none: [&str; 0] = [];
        assert_eq!(check_render_gpu_choice("Arc", &none).unwrap(), "Arc");
        assert!(check_render_gpu_choice("", &none).is_err());
    }

    #[test]
    fn fr17_a_user_without_settings_keeps_the_gpu_chosen_before() {
        let dir = scratch("previous");
        let store = FileSettings::new(&dir, &GuestLayout::NONE).with_previous_render_gpu(Box::new(
            |user| (user == "S-1-5-21-1-2-3-1001").then(|| "RTX".to_string()),
        ));
        assert_eq!(store.get("S-1-5-21-1-2-3-1001").unwrap().render_gpu, "RTX");
        assert_eq!(
            store.get("S-1-5-21-1-2-3-1002").unwrap().render_gpu,
            "display"
        );
        // Once saved, the saved value wins.
        store
            .set(
                "S-1-5-21-1-2-3-1001",
                &Settings {
                    render_gpu: "display".into(),
                    ..Settings::default()
                },
            )
            .unwrap();
        assert_eq!(
            store.get("S-1-5-21-1-2-3-1001").unwrap().render_gpu,
            "display"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn fr14_image_auto_restart_is_on_by_default_and_kept_per_user() {
        let dir = scratch("image-auto-restart");
        let store = FileSettings::new(&dir, &GuestLayout::NONE);
        assert!(store.get("uid:1000").unwrap().image_auto_restart);
        let saved = store
            .set(
                "uid:1000",
                &Settings {
                    image_auto_restart: false,
                    ..Settings::default()
                },
            )
            .unwrap();
        assert!(!saved.image_auto_restart);
        let again = FileSettings::new(&dir, &GuestLayout::NONE);
        assert!(!again.get("uid:1000").unwrap().image_auto_restart);
        assert!(
            again.get("uid:1001").unwrap().image_auto_restart,
            "the user's own"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn fr2_start_at_sign_in_is_on_by_default_and_kept_per_user() {
        let dir = scratch("start-at-sign-in");
        let store = FileSettings::new(&dir, &GuestLayout::NONE);
        assert!(store.get("uid:1000").unwrap().start_at_sign_in);
        let saved = store
            .set(
                "uid:1000",
                &Settings {
                    start_at_sign_in: false,
                    ..Settings::default()
                },
            )
            .unwrap();
        assert!(!saved.start_at_sign_in);
        let again = FileSettings::new(&dir, &GuestLayout::NONE);
        assert!(!again.get("uid:1000").unwrap().start_at_sign_in);
        assert!(
            again.get("uid:1001").unwrap().start_at_sign_in,
            "the user's own"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn fr28_host_certificates_are_trusted_by_default_and_kept_per_user() {
        let dir = scratch("host-certificates");
        let store = FileSettings::new(&dir, &GuestLayout::NONE);
        assert!(store.get("uid:1000").unwrap().host_certificates);
        let saved = store
            .set(
                "uid:1000",
                &Settings {
                    host_certificates: false,
                    ..Settings::default()
                },
            )
            .unwrap();
        assert!(!saved.host_certificates);
        let again = FileSettings::new(&dir, &GuestLayout::NONE);
        assert!(!again.get("uid:1000").unwrap().host_certificates);
        assert!(
            again.get("uid:1001").unwrap().host_certificates,
            "the user's own"
        );
        // A file kept by a release without the setting reads as on.
        std::fs::write(dir.join("users").join("uid_1002.json"), "{}").unwrap();
        assert!(again.get("uid:1002").unwrap().host_certificates);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn fr5_touch_gestures_off_is_on_by_default_and_kept_per_user() {
        let dir = scratch("touch-gestures");
        let store = FileSettings::new(&dir, &GuestLayout::NONE);
        assert!(store.get("uid:1000").unwrap().touch_gestures_off);
        let saved = store
            .set(
                "uid:1000",
                &Settings {
                    touch_gestures_off: false,
                    ..Settings::default()
                },
            )
            .unwrap();
        assert!(!saved.touch_gestures_off);
        let again = FileSettings::new(&dir, &GuestLayout::NONE);
        assert!(!again.get("uid:1000").unwrap().touch_gestures_off);
        assert!(
            again.get("uid:1001").unwrap().touch_gestures_off,
            "the user's own"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn fr30_the_full_screen_defaults_are_kept_per_user() {
        use dsx_window::app_windows::FullScreenPlace;
        let dir = scratch("app-full-screen");
        let store = FileSettings::new(&dir, &GuestLayout::NONE);
        assert_eq!(
            store.get("uid:1000").unwrap().app_full_screen,
            FullScreenDefaults::default()
        );
        let chosen = FullScreenDefaults {
            fullscreen: FullScreenPlace::Window,
            immersive: FullScreenPlace::Screen,
            top_edge_reveal: true,
        };
        let saved = store
            .set(
                "uid:1000",
                &Settings {
                    app_full_screen: chosen,
                    ..Settings::default()
                },
            )
            .unwrap();
        assert_eq!(saved.app_full_screen, chosen);
        let again = FileSettings::new(&dir, &GuestLayout::NONE);
        assert_eq!(again.get("uid:1000").unwrap().app_full_screen, chosen);
        assert_eq!(
            again.get("uid:1001").unwrap().app_full_screen,
            FullScreenDefaults::default(),
            "the user's own"
        );
        // A part left to the default is kept as the default for it.
        let unset = store
            .set(
                "uid:1000",
                &Settings {
                    app_full_screen: FullScreenDefaults {
                        fullscreen: FullScreenPlace::Default,
                        immersive: FullScreenPlace::Default,
                        ..FullScreenDefaults::default()
                    },
                    ..Settings::default()
                },
            )
            .unwrap();
        assert_eq!(unset.app_full_screen, FullScreenDefaults::default());
        let old: UserSettings =
            user_from_text(r#"{"clipboard": false}"#, &GuestLayout::NONE).unwrap();
        assert_eq!(old.app_full_screen, FullScreenDefaults::default());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn fr5_a_settings_file_from_before_touch_gestures_reads_it_as_on() {
        let kept: UserSettings =
            user_from_text(r#"{"clipboard": false}"#, &GuestLayout::NONE).unwrap();
        assert!(!kept.clipboard);
        assert!(kept.touch_gestures_off);
    }

    #[test]
    fn fr17_a_user_identity_never_leaves_the_settings_folder() {
        let dir = scratch("identity");
        let store = FileSettings::new(&dir, &GuestLayout::NONE);
        for bad in ["..\\..\\x", "../x", "a/b", ""] {
            assert!(store.get(bad).is_err(), "{bad:?}");
        }
        assert!(store.get("uid:501").is_ok());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn fr17_a_broken_settings_file_is_reported() {
        let dir = scratch("broken");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("machine.json"), "{").unwrap();
        let store = FileSettings::new(&dir, &GuestLayout::NONE);
        assert!(store.get("uid:1000").unwrap_err().contains("not usable"));
        assert_eq!(store.machine(), MachineSettings::default());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn fr31_a_run_mode_kept_by_an_earlier_release_is_ignored_and_dropped() {
        let dir = scratch("run-mode-gone");
        std::fs::create_dir_all(dir.join("users")).unwrap();
        let file = dir.join("users").join("uid_1000.json");
        std::fs::write(
            &file,
            r#"{"render_gpu": "discrete", "run_mode": "as-needed", "stop_after_secs": 300, "keep_for_notifications": true}"#,
        )
        .unwrap();
        let store = FileSettings::new(&dir, &GuestLayout::NONE);
        let mine = store.get("uid:1000").unwrap();
        assert_eq!(
            mine.render_gpu, "discrete",
            "the rest of the file still reads"
        );
        store.set("uid:1000", &mine).unwrap();
        let kept = std::fs::read_to_string(&file).unwrap();
        for gone in ["run_mode", "stop_after_secs", "keep_for_notifications"] {
            assert!(!kept.contains(gone), "{gone} is dropped: {kept}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
    #[test]
    fn fr15_a_first_install_takes_the_channel_of_its_installer() {
        for (installer, prereleases) in [
            (ReleaseChannel::Prerelease, true),
            (ReleaseChannel::Stable, false),
        ] {
            let dir = scratch(&format!("first-channel-{}", installer.as_str()));
            let store = FileSettings::new(&dir, &GuestLayout::NONE).with_first_channel(installer);
            assert_eq!(
                store.get("uid:1000").unwrap().prerelease_updates,
                prereleases
            );
            assert_eq!(store.keep_first_channel().unwrap(), installer);
            // Recorded: the next installation's channel no longer decides.
            let other = match installer {
                ReleaseChannel::Stable => ReleaseChannel::Prerelease,
                ReleaseChannel::Prerelease => ReleaseChannel::Stable,
            };
            let upgraded = FileSettings::new(&dir, &GuestLayout::NONE).with_first_channel(other);
            assert_eq!(upgraded.keep_first_channel().unwrap(), installer);
            assert_eq!(upgraded.machine().prerelease_updates, prereleases);
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn fr15_an_upgrade_keeps_the_channel_the_user_chose() {
        let dir = scratch("chosen-channel");
        let store = FileSettings::new(&dir, &GuestLayout::NONE)
            .with_first_channel(ReleaseChannel::Prerelease);
        store.keep_first_channel().unwrap();
        store
            .set(
                "uid:1000",
                &Settings {
                    prerelease_updates: false,
                    ..Settings::default()
                },
            )
            .unwrap();
        // A pre-release installer upgrades the program: the stable channel the user chose stays.
        let upgraded = FileSettings::new(&dir, &GuestLayout::NONE)
            .with_first_channel(ReleaseChannel::Prerelease);
        assert_eq!(
            upgraded.keep_first_channel().unwrap(),
            ReleaseChannel::Stable
        );
        assert!(!upgraded.get("uid:1001").unwrap().prerelease_updates);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn fr15_settings_saved_before_channels_existed_take_the_installers_channel() {
        let dir = scratch("old-machine-file");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("machine.json"),
            r#"{"program_updates": false, "image_updates": true}"#,
        )
        .unwrap();
        let store = FileSettings::new(&dir, &GuestLayout::NONE)
            .with_first_channel(ReleaseChannel::Prerelease);
        assert!(store.machine().prerelease_updates);
        assert_eq!(
            store.keep_first_channel().unwrap(),
            ReleaseChannel::Prerelease
        );
        let text = std::fs::read_to_string(dir.join("machine.json")).unwrap();
        assert!(text.contains("\"prerelease_updates\": true"), "{text}");
        assert!(!store.machine().program_updates, "the other settings stay");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn d9_first_channel_is_recorded_once() {
        let dir = scratch("service-first-channel");
        let store = service_settings(
            dir.clone(),
            &GuestLayout::NONE,
            Some(ReleaseChannel::Prerelease),
            None,
        );
        keep_first_channel_logged(&store, "test");
        let text = std::fs::read_to_string(dir.join("machine.json")).unwrap();
        assert!(text.contains("\"prerelease_updates\": true"), "{text}");
        // A later start from a stable installer finds the channel recorded and leaves it.
        let again = service_settings(
            dir.clone(),
            &GuestLayout::NONE,
            Some(ReleaseChannel::Stable),
            None,
        );
        keep_first_channel_logged(&again, "test");
        assert!(again.machine().prerelease_updates);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn d9_service_settings_without_a_first_channel_start_stable() {
        let dir = scratch("service-no-channel");
        let store = service_settings(dir.clone(), &GuestLayout::NONE, None, None);
        assert!(!store.machine().prerelease_updates);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn d9_service_settings_start_a_new_user_from_the_previous_render_gpu() {
        let dir = scratch("service-previous-gpu");
        let store = service_settings(
            dir.clone(),
            &GuestLayout::NONE,
            None,
            Some(Box::new(|user: &str| {
                (user == "uid:1000").then(|| "RTX".to_string())
            })),
        );
        assert_eq!(store.get("uid:1000").unwrap().render_gpu, "RTX");
        assert_eq!(store.get("uid:1001").unwrap().render_gpu, "display");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A part of the settings a made-up guest keeps: the store keeps it as the
    /// guest wrote it and knows nothing of what it holds.
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    struct Theme {
        name: String,
        dark: bool,
    }

    const THEME: &str = "theme";

    #[test]
    fn fr17_a_guest_keeps_a_section_of_its_own_beside_the_shared_settings() {
        let dir = scratch("sections");
        let file = FileSettings::new(&dir, &GuestLayout::NONE);
        let memory = MemorySettings::default();
        let stores: [&dyn SettingsStore; 2] = [&file, &memory];
        let user = "uid:1000";
        let theme = Theme {
            name: "high contrast".into(),
            dark: true,
        };
        for store in stores {
            let mine = Section::User(user, THEME);
            assert_eq!(store.read_section::<Theme>(mine).unwrap(), None);
            store.write_section(mine, Some(&theme)).unwrap();
            assert_eq!(store.read_section(mine).unwrap(), Some(theme.clone()));
            assert_eq!(
                store
                    .read_section::<Theme>(Section::User("uid:1001", THEME))
                    .unwrap(),
                None,
                "the user's own"
            );
            // A change sees what is kept and replaces it.
            store
                .change_section(mine, &mut |stored| {
                    let mut kept: Theme = stored.expect("kept").parse()?;
                    kept.dark = false;
                    Ok(Some(section_text(&kept)))
                })
                .unwrap();
            assert!(!store.read_section::<Theme>(mine).unwrap().unwrap().dark);
            // A change that fails changes nothing.
            assert!(store
                .change_section(mine, &mut |_| Err("no".into()))
                .is_err());
            assert!(store.read_section::<Theme>(mine).unwrap().is_some());
            store.write_section::<Theme>(mine, None).unwrap();
            assert_eq!(store.read_section::<Theme>(mine).unwrap(), None);
            // The machine's section is one for every user.
            let machine = Section::Machine(THEME);
            store.write_section(machine, Some(&theme)).unwrap();
            assert_eq!(store.read_section(machine).unwrap(), Some(theme.clone()));
            assert_eq!(
                store.decided("Theme"),
                None,
                "nothing decides over a plain store"
            );
        }
        // Each section is a file of its own beside the shared ones, as the guest wrote it.
        assert_eq!(
            std::fs::read_to_string(dir.join("theme.json")).unwrap(),
            section_text(&theme)
        );
        assert!(!dir.join("users").join("uid_1000.theme.json").exists());
        file.write_section(Section::User(user, THEME), Some(&theme))
            .unwrap();
        assert!(dir.join("users").join("uid_1000.theme.json").exists());
        // A name that could leave the folder or take a shared file is refused.
        for bad in ["../x", "", "Theme"] {
            assert!(file.section(Section::User(user, bad)).is_err(), "{bad:?}");
        }
        assert!(file.section(Section::Machine("machine")).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A made-up guest's own keys: one first, one after a shared key, one kept in a form of
    /// its own, and one in the machine's file.
    static FAKE_GUEST: GuestLayout = GuestLayout {
        user: &[
            GuestKey {
                name: "dark",
                after: "",
                default: GuestValue::Bool(false),
                keep: GuestKey::as_given,
            },
            GuestKey {
                name: "zoom",
                after: "freeze",
                default: GuestValue::U16(100),
                keep: |value| match value {
                    GuestValue::U16(0) => GuestValue::U16(100),
                    other => other,
                },
            },
        ],
        machine: &[GuestKey {
            name: "shared_printer",
            after: "image_updates",
            default: GuestValue::Bool(true),
            keep: GuestKey::as_given,
        }],
        subsystem: UNNAMED,
    };

    #[test]
    fn fr17_a_guest_adds_keys_of_its_own_at_the_places_it_names() {
        let dir = scratch("guest-keys");
        let store = FileSettings::new(&dir, &FAKE_GUEST);
        let [dark, zoom] = FAKE_GUEST.user else {
            unreachable!()
        };
        let printer = &FAKE_GUEST.machine[0];
        let mut mine = Settings {
            shared_folders: vec!["Pictures".into()],
            ..Settings::default()
        };
        mine.guest.user.set(dark, GuestValue::Bool(true));
        mine.guest.user.set(zoom, GuestValue::U16(150));
        mine.guest.machine.set(printer, GuestValue::Bool(false));
        store.set("uid:1000", &mine).unwrap();
        assert_eq!(
            std::fs::read_to_string(dir.join("users").join("uid_1000.json")).unwrap(),
            r#"{
  "dark": true,
  "render_gpu": "display",
  "freeze": false,
  "zoom": 150,
  "memory_limit_mb": 0,
  "clipboard": true,
  "stop_without_asking": false,
  "file_sharing": true,
  "shared_folders": [
    "Pictures"
  ],
  "touch_gestures_off": true,
  "image_auto_restart": true,
  "start_at_sign_in": true,
  "host_certificates": true,
  "app_full_screen": {
    "fullscreen": "screen",
    "immersive": "window",
    "top_edge_reveal": false
  },
  "vulkan_driver": "auto"
}"#
        );
        assert_eq!(
            std::fs::read_to_string(dir.join("machine.json")).unwrap(),
            r#"{
  "program_updates": true,
  "prerelease_updates": false,
  "image_updates": true,
  "shared_printer": false,
  "input_trace": false,
  "resize_trace": false
}"#
        );
        assert_eq!(store.get("uid:1000").unwrap(), mine);
        // Another user has the defaults of the user's keys and the machine's value.
        let theirs = store.get("uid:1001").unwrap();
        assert_eq!(theirs.guest.user.get(zoom), GuestValue::U16(100));
        assert_eq!(theirs.guest.machine.get(printer), GuestValue::Bool(false));
        // A value is kept in the key's own form, so it compares equal to its default.
        let mut zero = Settings::default();
        zero.guest.user.set(zoom, GuestValue::U16(0));
        assert_eq!(zero, Settings::default());
        // A key of the wrong kind, or given twice, is refused as a shared field is.
        std::fs::write(dir.join("users").join("uid_1002.json"), r#"{"zoom": true}"#).unwrap();
        let why = store.get("uid:1002").unwrap_err();
        assert!(
            why.contains("invalid type: boolean `true`, expected u16"),
            "{why}"
        );
        std::fs::write(
            dir.join("users").join("uid_1003.json"),
            r#"{"dark": true, "dark": false}"#,
        )
        .unwrap();
        let why = store.get("uid:1003").unwrap_err();
        assert!(why.contains("duplicate field `dark`"), "{why}");
        // A store without the guest's keys leaves them out and reads the shared ones.
        let plain = FileSettings::new(&dir, &GuestLayout::NONE);
        assert_eq!(
            plain.get("uid:1000").unwrap().guest,
            GuestSettings::default()
        );
        assert_eq!(plain.get("uid:1000").unwrap().shared_folders, ["Pictures"]);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
