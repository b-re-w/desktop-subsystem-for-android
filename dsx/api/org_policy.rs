//! The policy an organization sets on the computers it manages, which wins over what a user
//! chooses.
//!
//! Each host OS keeps it where its own management tools write: on Windows the values under
//! the product's key in `HKLM\Software\Policies` (Group Policy, with the product's
//! administrative templates), on macOS the managed preferences of the product's domain (a
//! configuration profile), on Linux the files in the product's `policy.d` folder under
//! `/etc`, which only root can write. The platform reads those values as they are
//! ([`PolicySource::read`]) and says when the OS reports a change ([`PolicySource::follow`]);
//! everything else is here, once for every host: what each value must be and what it decides
//! ([`OrgPolicy::from_values`]), following the changes without a restart
//! ([`OrganizationPolicy`]), and making the values win over the user's settings
//! ([`ManagedSettings`]).
//!
//! Which values there are is the guest's: it hands a table of them ([`PolicyEntry`]) to the
//! policy, with what each must be, how the log words it, and the shared setting it decides, if
//! any. Nothing here names a guest's feature, so another guest fills the same table with its
//! own values.
//!
//! A value that is not there leaves the setting to the user. A value that does not read is
//! left out too, and the log says which and why, so a mistyped value never locks a setting to
//! something nobody chose.

use std::sync::{Arc, Mutex, RwLock, Weak};

use crate::settings::{
    Decided, MachineSettings, Section, Settings, SettingsStore, Stored, StoredBytes,
};
use dsx_window::app_windows::AppWindowSettings;

/// One value as the host OS keeps it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PolicyValue {
    Text(String),
    Number(u64),
    Flag(bool),
    List(Vec<String>),
}

impl PolicyValue {
    fn flag(&self) -> Result<bool, String> {
        match self {
            PolicyValue::Flag(on) => Ok(*on),
            PolicyValue::Number(0) => Ok(false),
            PolicyValue::Number(1) => Ok(true),
            PolicyValue::Text(text) => match text.trim().to_ascii_lowercase().as_str() {
                "0" | "false" | "off" | "no" => Ok(false),
                "1" | "true" | "on" | "yes" => Ok(true),
                _ => Err(format!("{text:?} is neither 0 nor 1")),
            },
            other => Err(format!("{other:?} is neither 0 nor 1")),
        }
    }

    fn text(&self) -> Result<&str, String> {
        match self {
            PolicyValue::Text(text) => Ok(text),
            other => Err(format!("{other:?} is not text")),
        }
    }

    fn list(&self) -> Vec<String> {
        match self {
            PolicyValue::List(items) => items.clone(),
            // A single text value holds one entry per line, or entries split by `;`.
            PolicyValue::Text(text) => text
                .split(['\n', ';'])
                .map(str::trim)
                .filter(|item| !item.is_empty())
                .map(str::to_string)
                .collect(),
            _ => Vec::new(),
        }
    }
}

/// What a value must be.
#[derive(Clone, Copy)]
pub enum PolicyKind {
    /// 0 or 1 (or a word for them), decided as [`Decided::Flag`].
    Flag,
    /// Text the guest checks: the value as it is kept from then on, or why it does not read.
    /// Decided as [`Decided::Text`].
    Text(fn(&str) -> Result<String, String>),
    /// A list the guest checks the same way. Decided as [`Decided::List`].
    List(fn(&[String]) -> Result<Vec<String>, String>),
}

/// A shared setting a flag value decides, for every user: how to read it from the settings and
/// how to set it, and the same for the machine's share when the setting is the machine's too.
#[derive(Clone, Copy)]
pub struct FlagField {
    pub user: fn(&Settings) -> bool,
    pub set_user: fn(&mut Settings, bool),
    pub machine: Option<MachineField>,
}

/// The machine's share of a setting a flag value decides: how to read it and how to set it.
#[derive(Clone, Copy)]
pub struct MachineField {
    pub get: fn(&MachineSettings) -> bool,
    pub set: fn(&mut MachineSettings, bool),
}

/// One value an organization's policy may set, as the guest declares it.
#[derive(Clone, Copy)]
pub struct PolicyEntry {
    /// The value's name in every host's policy store, such as `DeveloperMode`.
    pub name: &'static str,
    /// The setting it decides, as the subsystem's settings command and settings apps know it,
    /// such as `developer-mode`.
    pub setting: &'static str,
    /// What the value must be.
    pub kind: PolicyKind,
    /// What the policy decides, in words for the log, such as `developer mode off`.
    pub describe: fn(&Decided) -> String,
    /// The shared setting the value decides, when it is a flag over one; `None` when the guest
    /// applies the decision itself.
    pub field: Option<FlagField>,
}

/// What an organization's policy decides: one decision or none for each of the guest's values.
#[derive(Clone, Default)]
pub struct OrgPolicy {
    entries: &'static [PolicyEntry],
    /// One for each entry, in the entries' order; empty when nothing is decided.
    decided: Vec<Option<Decided>>,
    /// The values that did not read, with why, for the log.
    pub problems: Vec<String>,
}

impl PartialEq for OrgPolicy {
    fn eq(&self, other: &OrgPolicy) -> bool {
        self.problems == other.problems && self.named().eq(other.named())
    }
}

impl Eq for OrgPolicy {}

impl std::fmt::Debug for OrgPolicy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OrgPolicy")
            .field("decided", &self.named().collect::<Vec<_>>())
            .field("problems", &self.problems)
            .finish()
    }
}

impl OrgPolicy {
    /// A policy over `entries` that decides nothing yet.
    pub fn new(entries: &'static [PolicyEntry]) -> OrgPolicy {
        OrgPolicy {
            entries,
            decided: Vec::new(),
            problems: Vec::new(),
        }
    }

    /// The policy `values` (name and value, as the OS keeps them) say of `entries`. Names are
    /// matched without regard to case, as the Windows registry does; an unknown name is left
    /// out.
    pub fn from_values(
        entries: &'static [PolicyEntry],
        values: &[(String, PolicyValue)],
    ) -> OrgPolicy {
        let mut policy = OrgPolicy::new(entries);
        for (name, value) in values {
            let Some(at) = entries
                .iter()
                .position(|entry| entry.name.eq_ignore_ascii_case(name.trim()))
            else {
                continue;
            };
            let entry = &entries[at];
            let read = match entry.kind {
                PolicyKind::Flag => value.flag().map(Decided::Flag),
                PolicyKind::Text(check) => value.text().and_then(check).map(Decided::Text),
                PolicyKind::List(check) => check(&value.list()).map(Decided::List),
            };
            match read {
                Ok(decided) => policy.set_at(at, decided),
                Err(why) => policy
                    .problems
                    .push(format!("{} is left out because {why}", entry.name)),
            }
        }
        policy
    }

    /// The values a JSON object holds, as the Linux policy files write them:
    /// `{"SomeText": "a word", "SomeList": ["one entry", "another"], "SomeFlag": 0}`. Anything
    /// but an object is refused with why.
    pub fn values_from_json(text: &str) -> Result<Vec<(String, PolicyValue)>, String> {
        let value: serde_json::Value =
            serde_json::from_str(text).map_err(|e| format!("it is not JSON: {e}"))?;
        let serde_json::Value::Object(map) = value else {
            return Err("it is not a JSON object of policy names and values".into());
        };
        Ok(map
            .into_iter()
            .filter_map(|(name, value)| {
                let value = match value {
                    serde_json::Value::String(text) => PolicyValue::Text(text),
                    serde_json::Value::Bool(on) => PolicyValue::Flag(on),
                    serde_json::Value::Number(n) => PolicyValue::Number(n.as_u64()?),
                    serde_json::Value::Array(items) => PolicyValue::List(
                        items
                            .into_iter()
                            .filter_map(|item| item.as_str().map(str::to_string))
                            .collect(),
                    ),
                    _ => return None,
                };
                Some((name, value))
            })
            .collect())
    }

    fn set_at(&mut self, at: usize, decided: Decided) {
        if self.decided.len() < self.entries.len() {
            self.decided.resize(self.entries.len(), None);
        }
        self.decided[at] = Some(decided);
    }

    /// Decides the value `name` (as the entries name it) as `decided`, as a host with no
    /// policy store of its own, or a test, sets a policy. A name the entries do not have is
    /// left out.
    pub fn decide(&mut self, name: &str, decided: Decided) {
        if let Some(at) = self.entries.iter().position(|entry| entry.name == name) {
            self.set_at(at, decided);
        }
    }

    /// What the policy decides for the value `name` (as the entries name it); `None` leaves
    /// it to the user.
    pub fn decided(&self, name: &str) -> Option<&Decided> {
        self.decisions()
            .find(|(entry, _)| entry.name == name)
            .map(|(_, decided)| decided)
    }

    /// Each value the policy decides, with its entry, in the entries' order.
    pub fn decisions(&self) -> impl Iterator<Item = (&'static PolicyEntry, &Decided)> + '_ {
        let entries: &'static [PolicyEntry] = self.entries;
        entries
            .iter()
            .zip(&self.decided)
            .filter_map(|(entry, decided)| decided.as_ref().map(|decided| (entry, decided)))
    }

    /// Each value the policy decides, by its name.
    fn named(&self) -> impl Iterator<Item = (&'static str, &Decided)> + '_ {
        self.decisions()
            .map(|(entry, decided)| (entry.name, decided))
    }

    /// The settings names this policy decides, so the settings apps lock them and show
    /// "managed by your organization".
    pub fn managed(&self) -> Vec<&'static str> {
        self.decisions().map(|(entry, _)| entry.setting).collect()
    }

    /// Whether nothing is decided.
    pub fn is_empty(&self) -> bool {
        self.decisions().next().is_none()
    }

    /// The policy in words, for the log.
    pub fn describe(&self) -> String {
        let parts: Vec<String> = self
            .decisions()
            .map(|(entry, decided)| (entry.describe)(decided))
            .collect();
        if parts.is_empty() {
            "nothing (every setting is the user's)".to_string()
        } else {
            parts.join(", ")
        }
    }

    /// The flag values that decide a shared setting, with what they decide.
    fn fields(&self) -> impl Iterator<Item = (&'static PolicyEntry, FlagField, bool)> + '_ {
        self.decisions()
            .filter_map(|(entry, decided)| match (entry.field, decided) {
                (Some(field), Decided::Flag(on)) => Some((entry, field, *on)),
                _ => None,
            })
    }
}

/// Where the platform reads the organization's policy, and how it hears that it changed.
pub trait PolicySource: Send + Sync {
    /// The policy's values as the OS keeps them now; empty when there is no policy.
    fn read(&self) -> Result<Vec<(String, PolicyValue)>, String>;
    /// Calls `changed` each time the OS reports that the policy may have changed, for as long
    /// as the service runs. The platform waits on the OS's own change notification and never
    /// reads on a timer. `Err` says why changes cannot be followed; the policy read at start
    /// then stays until the service starts again.
    fn follow(&self, changed: Box<dyn Fn() + Send + Sync>) -> Result<(), String>;
}

/// A listener of [`OrganizationPolicy`]: called with the policy before and after a change.
type Listener = Box<dyn Fn(&OrgPolicy, &OrgPolicy) + Send + Sync>;

/// The organization's policy as it stands, followed through the OS's change notifications.
#[derive(Default)]
pub struct OrganizationPolicy {
    entries: &'static [PolicyEntry],
    current: RwLock<OrgPolicy>,
    listeners: Mutex<Vec<Listener>>,
}

impl OrganizationPolicy {
    /// No organization policy: every setting is the user's.
    pub fn none() -> Arc<OrganizationPolicy> {
        Arc::new(OrganizationPolicy::default())
    }

    /// A policy that stays `policy`; for tests and for a host that has no policy store.
    pub fn fixed(policy: OrgPolicy) -> Arc<OrganizationPolicy> {
        Arc::new(OrganizationPolicy {
            entries: policy.entries,
            current: RwLock::new(policy),
            listeners: Mutex::new(Vec::new()),
        })
    }

    /// Reads the guest's values `entries` from `source` now, and again each time the OS
    /// reports a change. The log says what the policy decides at start and after each change.
    pub fn follow(
        entries: &'static [PolicyEntry],
        source: Arc<dyn PolicySource>,
    ) -> Arc<OrganizationPolicy> {
        let policy = Arc::new(OrganizationPolicy {
            entries,
            current: RwLock::new(OrgPolicy::new(entries)),
            listeners: Mutex::new(Vec::new()),
        });
        policy.reload(source.as_ref());
        let weak: Weak<OrganizationPolicy> = Arc::downgrade(&policy);
        let reader = Arc::clone(&source);
        let followed = source.follow(Box::new(move || {
            if let Some(policy) = weak.upgrade() {
                policy.reload(reader.as_ref());
            }
        }));
        if let Err(why) = followed {
            eprintln!(
                "organization policy: changes cannot be followed ({why}); the policy read now \
                 stays until the service starts again"
            );
        }
        policy
    }

    /// Reads `source` again and, when the policy changed, keeps it, logs it and tells the
    /// listeners.
    pub fn reload(&self, source: &dyn PolicySource) {
        let read = match source.read() {
            Ok(values) => OrgPolicy::from_values(self.entries, &values),
            Err(why) => {
                // Nothing read is no policy at all; a policy that cannot be read now keeps
                // what was read last, so a passing failure does not unlock anything.
                eprintln!("organization policy: reading it failed: {why}; keeping the last one");
                return;
            }
        };
        self.set(read);
    }

    /// Replaces the policy with `policy`, logging it and telling the listeners when it
    /// differs.
    pub fn set(&self, policy: OrgPolicy) {
        let before = {
            let mut current = self.current.write().unwrap_or_else(|e| e.into_inner());
            if *current == policy {
                return;
            }
            std::mem::replace(&mut *current, policy.clone())
        };
        for problem in &policy.problems {
            eprintln!("organization policy: {problem}");
        }
        eprintln!("organization policy: decides {}", policy.describe());
        for listener in self
            .listeners
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
        {
            listener(&before, &policy);
        }
    }

    /// The policy as it stands.
    pub fn current(&self) -> OrgPolicy {
        self.current
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// What the policy decides now for the value `name`; `None` leaves it to the user.
    pub fn decided(&self, name: &str) -> Option<Decided> {
        self.current
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .decided(name)
            .cloned()
    }

    /// Calls `listener` with the policy before and after each change from now on.
    pub fn on_change(&self, listener: Listener) {
        self.listeners
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(listener);
    }
}

/// Why a setting the organization's policy decides cannot be changed, in words the person can
/// act on.
pub fn managed_refusal(setting: &str, value: &str) -> String {
    format!(
        "{setting} is managed by your organization on this computer (its policy sets it to \
         {value}), so it cannot be changed here; ask whoever manages this computer"
    )
}

fn on_off(on: bool) -> &'static str {
    if on {
        "on"
    } else {
        "off"
    }
}

/// Why `wanted` cannot be the settings, when it differs from what `policy` decides.
pub fn settings_refusal(policy: &OrgPolicy, wanted: &Settings) -> Option<String> {
    policy
        .fields()
        .find(|(_, field, on)| *on != (field.user)(wanted))
        .map(|(entry, _, on)| managed_refusal(entry.setting, on_off(on)))
}

/// The settings with the organization's policy over them: what it decides wins over what is
/// stored, a change that would differ from it is refused with why, and the user's own value
/// is kept underneath so it applies again once the policy no longer decides it. Every reader
/// of the settings (the sessions, the boot, the local API) sees the same effective values.
pub struct ManagedSettings {
    inner: Arc<dyn SettingsStore>,
    policy: Arc<OrganizationPolicy>,
}

impl ManagedSettings {
    pub fn new(inner: Arc<dyn SettingsStore>, policy: Arc<OrganizationPolicy>) -> ManagedSettings {
        ManagedSettings { inner, policy }
    }

    /// The organization's policy the settings follow.
    pub fn policy(&self) -> &Arc<OrganizationPolicy> {
        &self.policy
    }

    /// The settings underneath, as the user keeps them.
    pub fn inner(&self) -> &Arc<dyn SettingsStore> {
        &self.inner
    }

    fn overlay(policy: &OrgPolicy, settings: &mut Settings) {
        for (_, field, on) in policy.fields() {
            (field.set_user)(settings, on);
        }
    }

    /// The settings of `user`, with what the policy decides over them.
    fn managed_get(&self, user: &str) -> Result<Settings, String> {
        let mut settings = self.inner.get(user)?;
        Self::overlay(&self.policy.current(), &mut settings);
        Ok(settings)
    }

    /// Keeps `settings` for `user` when they agree with what the policy decides, with the
    /// user's own values of what it decides kept as they were stored.
    fn managed_set(&self, user: &str, settings: &Settings) -> Result<Settings, String> {
        let policy = self.policy.current();
        if let Some(why) = settings_refusal(&policy, settings) {
            return Err(why);
        }
        // The user's own values of what the policy decides stay as they were stored.
        let stored = self.inner.get(user)?;
        let mut kept = settings.clone();
        for (_, field, _) in policy.fields() {
            (field.set_user)(&mut kept, (field.user)(&stored));
        }
        let mut saved = self.inner.set(user, &kept)?;
        Self::overlay(&policy, &mut saved);
        Ok(saved)
    }

    /// The machine's settings, with what the policy decides over them.
    fn managed_machine(&self) -> MachineSettings {
        let mut machine = self.inner.machine();
        for (_, field, on) in self.policy.current().fields() {
            if let Some(machine_field) = field.machine {
                (machine_field.set)(&mut machine, on);
            }
        }
        machine
    }

    /// Keeps the machine's settings, with the machine's own values of what the policy decides
    /// kept as they were stored.
    fn managed_set_machine(&self, machine: MachineSettings) -> Result<(), String> {
        let mut kept = machine;
        let policy = self.policy.current();
        let mut stored = None;
        for (_, field, _) in policy.fields() {
            if let Some(machine_field) = field.machine {
                let stored = stored.get_or_insert_with(|| self.inner.machine());
                (machine_field.set)(&mut kept, (machine_field.get)(stored));
            }
        }
        self.inner.set_machine(kept)
    }
}

/// The shared settings follow the policy through the entries' fields; a guest's sections pass
/// through, and the guest's own code reads what the policy decides over them
/// ([`SettingsStore::decided`]).
impl SettingsStore for ManagedSettings {
    fn get(&self, user: &str) -> Result<Settings, String> {
        self.managed_get(user)
    }

    fn set(&self, user: &str, settings: &Settings) -> Result<Settings, String> {
        self.managed_set(user, settings)
    }

    fn machine(&self) -> MachineSettings {
        self.managed_machine()
    }

    fn set_machine(&self, machine: MachineSettings) -> Result<(), String> {
        self.managed_set_machine(machine)
    }

    fn ring_on_machine_change(&self, bell: &dsx_protocol::queue::Bell) {
        self.inner.ring_on_machine_change(bell);
        // What the policy decides reads as the machine's settings too.
        let bell = bell.clone();
        self.policy.on_change(Box::new(move |_, _| bell.ring()));
    }

    fn app_windows(&self, user: &str) -> Result<Vec<AppWindowSettings>, String> {
        self.inner.app_windows(user)
    }

    fn set_app_windows(&self, user: &str, apps: &[AppWindowSettings]) -> Result<(), String> {
        self.inner.set_app_windows(user, apps)
    }

    fn last_apps_bytes(&self, user: &str) -> Result<Option<StoredBytes>, String> {
        self.inner.last_apps_bytes(user)
    }

    fn set_last_apps_bytes(&self, user: &str, bytes: &[u8]) -> Result<(), String> {
        self.inner.set_last_apps_bytes(user, bytes)
    }

    fn section(&self, section: Section<'_>) -> Result<Option<Stored>, String> {
        self.inner.section(section)
    }

    fn put_section(&self, section: Section<'_>, text: Option<&str>) -> Result<(), String> {
        self.inner.put_section(section, text)
    }

    fn change_section(
        &self,
        section: Section<'_>,
        change: &mut dyn FnMut(Option<Stored>) -> Result<Option<String>, String>,
    ) -> Result<(), String> {
        self.inner.change_section(section, change)
    }

    fn decided(&self, name: &str) -> Option<Decided> {
        self.policy.decided(name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::MemorySettings;

    /// The values of a made-up guest: one flag over a user's setting, one over a
    /// setting that is the machine's too, and one text value the guest applies itself.
    static OTHER_GUEST: [PolicyEntry; 3] = [
        PolicyEntry {
            name: "SharedClipboard",
            setting: "clipboard",
            kind: PolicyKind::Flag,
            describe: |decided| format!("clipboard {decided:?}"),
            field: Some(FlagField {
                user: |settings| settings.clipboard,
                set_user: |settings, on| settings.clipboard = on,
                machine: None,
            }),
        },
        PolicyEntry {
            name: "InputTrace",
            setting: "input-trace",
            kind: PolicyKind::Flag,
            describe: |decided| format!("input trace {decided:?}"),
            field: Some(FlagField {
                user: |settings| settings.input_trace,
                set_user: |settings, on| settings.input_trace = on,
                machine: Some(MachineField {
                    get: |machine| machine.input_trace,
                    set: |machine, on| machine.input_trace = on,
                }),
            }),
        },
        PolicyEntry {
            name: "Theme",
            setting: "theme",
            kind: PolicyKind::Text(|text| match text.trim().to_ascii_lowercase().as_str() {
                theme @ ("dark" | "light") => Ok(theme.to_string()),
                _ => Err(format!("{text:?} is neither dark nor light")),
            }),
            describe: |decided| format!("theme {decided:?}"),
            field: None,
        },
    ];

    const USER: &str = "uid:1000";

    #[test]
    fn fr45_another_guest_fills_the_policy_with_values_of_its_own() {
        let read = OrgPolicy::from_values(
            &OTHER_GUEST,
            &[
                ("theme".to_string(), PolicyValue::Text(" Dark ".into())),
                ("SharedClipboard".to_string(), PolicyValue::Number(0)),
                ("InputTrace".to_string(), PolicyValue::Text("on".into())),
                ("Unknown".to_string(), PolicyValue::Text("open".into())),
                ("Theme".to_string(), PolicyValue::Number(1)),
            ],
        );
        // The guest's own check keeps "dark"; the later number does not read and is logged,
        // and a name the guest does not have is left out.
        assert_eq!(read.decided("Theme"), Some(&Decided::Text("dark".into())));
        assert_eq!(
            read.problems,
            ["Theme is left out because Number(1) is not text"]
        );
        assert_eq!(read.managed(), ["clipboard", "input-trace", "theme"]);
        assert_eq!(
            read.describe(),
            "clipboard Flag(false), input trace Flag(true), theme Text(\"dark\")"
        );

        let policy = OrganizationPolicy::fixed(OrgPolicy::new(&OTHER_GUEST));
        let inner: Arc<dyn SettingsStore> = Arc::new(MemorySettings::default());
        let store = ManagedSettings::new(Arc::clone(&inner), Arc::clone(&policy));
        let mine = Settings {
            clipboard: true,
            input_trace: false,
            ..Settings::default()
        };
        store.set(USER, &mine).unwrap();
        policy.set(read);
        // The guest's flags win over the user's settings and the machine's.
        assert!(!store.get(USER).unwrap().clipboard);
        assert!(store.get(USER).unwrap().input_trace);
        assert!(store.machine().input_trace);
        assert_eq!(
            settings_refusal(&policy.current(), &mine),
            Some(managed_refusal("clipboard", "off"))
        );
        assert!(store.set(USER, &mine).is_err());
        // A change that keeps them goes through, and the user's own values stay underneath.
        let agreeing = Settings {
            clipboard: false,
            input_trace: true,
            freeze: true,
            ..Settings::default()
        };
        store.set(USER, &agreeing).unwrap();
        assert!(inner.get(USER).unwrap().clipboard);
        assert!(!inner.machine().input_trace);
        assert!(store.get(USER).unwrap().freeze);
        // Without the policy, the user's own values apply again.
        policy.set(OrgPolicy::new(&OTHER_GUEST));
        assert!(store.get(USER).unwrap().clipboard);
        assert!(!store.machine().input_trace);
    }
}
