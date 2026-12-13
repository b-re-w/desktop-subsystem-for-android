//! What an organization's policy decides for Android on the computers it manages: the values
//! Android's features add to the shared organization policy ([`crate::org_policy`]), what each
//! one means, and how Android's features read what it decides.
//!
//! The shared policy knows how values are kept, read, followed and made to win over a setting;
//! it does not know which values there are. This module hands it Android's ([`ENTRIES`]), the
//! same on every host:
//!
//! | Name | Value | Setting it decides |
//! |---|---|---|
//! | `InstallPolicy` | `open`, `no-sideload` or `allowlist` | `install-policy` |
//! | `InstallAllowlist` | a list of `<sha256> [package]` | the install allowlist |
//! | `RootElevation` | 0 or 1 | `root-elevation` |
//! | `RootApproval` | `admin` or `owner` | `root-approval`, for every account |
//! | `DeveloperMode` | 0 or 1 | `developer-mode` (and with it adb), for every user |
//! | `AlternativeStores` | 0 or 1 | whether the alternative stores and microG may be installed |
//! | `GooglePlay` | 0 or 1 | whether Google Play may be installed and used |

use crate::app_windows::AppWindowSettings;
use crate::arm_translation::{Package, Translator};
use crate::games::GameSettings;
use crate::gapps::GappsPackage;
use crate::install_policy::{parse_allowlist, AllowEntry, InstallPolicy, Locks, Mode};
use crate::org_policy::ManagedSettings;
use crate::org_policy::{
    managed_refusal, FlagField, MachineField, OrgPolicy, PolicyEntry, PolicyKind,
};
use crate::root_approval::ApprovalMode;
use crate::settings::{Decided, MachineSettings, RootApp, Settings, SettingsStore};
use crate::widevine::WidevinePackage;

/// The value names, as every host's policy store keeps them.
pub mod names {
    pub const INSTALL_POLICY: &str = "InstallPolicy";
    pub const INSTALL_ALLOWLIST: &str = "InstallAllowlist";
    pub const ROOT_ELEVATION: &str = "RootElevation";
    pub const ROOT_APPROVAL: &str = "RootApproval";
    pub const DEVELOPER_MODE: &str = "DeveloperMode";
    pub const ALTERNATIVE_STORES: &str = "AlternativeStores";
    pub const GOOGLE_PLAY: &str = "GooglePlay";

    /// Every name, in the order the table above lists them.
    pub const ALL: [&str; 7] = [
        INSTALL_POLICY,
        INSTALL_ALLOWLIST,
        ROOT_ELEVATION,
        ROOT_APPROVAL,
        DEVELOPER_MODE,
        ALTERNATIVE_STORES,
        GOOGLE_PLAY,
    ];
}

/// The settings names (as `dsa settings` and the settings apps know them) an organization's
/// policy can decide.
pub mod settings_names {
    pub const INSTALL_POLICY: &str = "install-policy";
    pub const INSTALL_ALLOWLIST: &str = "install-allowlist";
    pub const ROOT_ELEVATION: &str = "root-elevation";
    pub const ROOT_APPROVAL: &str = "root-approval";
    pub const DEVELOPER_MODE: &str = "developer-mode";
    pub const ALTERNATIVE_STORES: &str = "alternative-stores";
    pub const GOOGLE_PLAY: &str = "google-play";
}

fn on_off(decided: &Decided) -> &'static str {
    if matches!(decided, Decided::Flag(true)) {
        "on"
    } else {
        "off"
    }
}

fn allowed(decided: &Decided) -> &'static str {
    if matches!(decided, Decided::Flag(true)) {
        "allowed"
    } else {
        "not allowed"
    }
}

fn text(decided: &Decided) -> &str {
    match decided {
        Decided::Text(text) => text,
        _ => "",
    }
}

/// Android's values, in the order the table above lists them. A host's policy reader passes
/// them to [`crate::org_policy::OrganizationPolicy::follow`].
pub static ENTRIES: [PolicyEntry; 7] = [
    PolicyEntry {
        name: names::INSTALL_POLICY,
        setting: settings_names::INSTALL_POLICY,
        kind: PolicyKind::Text(|text| Mode::parse(text).map(|mode| mode.code().to_string())),
        describe: |decided| format!("install policy {}", text(decided)),
        field: None,
    },
    PolicyEntry {
        name: names::INSTALL_ALLOWLIST,
        setting: settings_names::INSTALL_ALLOWLIST,
        kind: PolicyKind::List(|items| {
            parse_allowlist(items).map(|list| list.iter().map(ToString::to_string).collect())
        }),
        describe: |decided| match decided {
            Decided::List(list) => format!("an allowlist of {} entries", list.len()),
            _ => String::new(),
        },
        field: None,
    },
    PolicyEntry {
        name: names::ROOT_ELEVATION,
        setting: settings_names::ROOT_ELEVATION,
        kind: PolicyKind::Flag,
        describe: |decided| format!("root elevation {}", on_off(decided)),
        field: Some(FlagField {
            user: |settings| settings.root_elevation,
            set_user: |settings, on| settings.root_elevation = on,
            machine: Some(MachineField {
                get: |machine| machine.root_elevation,
                set: |machine, on| machine.root_elevation = on,
            }),
        }),
    },
    PolicyEntry {
        name: names::ROOT_APPROVAL,
        setting: settings_names::ROOT_APPROVAL,
        kind: PolicyKind::Text(|text| {
            ApprovalMode::from_code(text.trim())
                .map(|mode| mode.code().to_string())
                .ok_or_else(|| format!("{text:?} is neither admin nor owner"))
        }),
        describe: |decided| format!("root approval {}", text(decided)),
        field: None,
    },
    PolicyEntry {
        name: names::DEVELOPER_MODE,
        setting: settings_names::DEVELOPER_MODE,
        kind: PolicyKind::Flag,
        describe: |decided| format!("developer mode {}", on_off(decided)),
        field: Some(FlagField {
            user: |settings| settings.developer_mode,
            set_user: |settings, on| settings.developer_mode = on,
            machine: None,
        }),
    },
    PolicyEntry {
        name: names::ALTERNATIVE_STORES,
        setting: settings_names::ALTERNATIVE_STORES,
        kind: PolicyKind::Flag,
        describe: |decided| format!("alternative stores and microG {}", allowed(decided)),
        field: None,
    },
    PolicyEntry {
        name: names::GOOGLE_PLAY,
        setting: settings_names::GOOGLE_PLAY,
        kind: PolicyKind::Flag,
        describe: |decided| format!("Google Play {}", allowed(decided)),
        field: None,
    },
];

/// What an organization's policy decides of Android's values; `None` leaves that one to the
/// user.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AndroidPolicy {
    pub install_policy: Option<Mode>,
    pub install_allowlist: Option<Vec<AllowEntry>>,
    pub root_elevation: Option<bool>,
    pub root_approval: Option<ApprovalMode>,
    pub developer_mode: Option<bool>,
    pub alternative_stores: Option<bool>,
    pub google_play: Option<bool>,
}

impl AndroidPolicy {
    /// Android's values as `decided` (what the policy decides for a value's name) says them.
    pub fn read(decided: impl Fn(&str) -> Option<Decided>) -> AndroidPolicy {
        let flag = |name| match decided(name) {
            Some(Decided::Flag(on)) => Some(on),
            _ => None,
        };
        let text = |name| match decided(name) {
            Some(Decided::Text(text)) => Some(text),
            _ => None,
        };
        AndroidPolicy {
            install_policy: text(names::INSTALL_POLICY).and_then(|code| Mode::from_code(&code)),
            install_allowlist: match decided(names::INSTALL_ALLOWLIST) {
                Some(Decided::List(list)) => parse_allowlist(&list).ok(),
                _ => None,
            },
            root_elevation: flag(names::ROOT_ELEVATION),
            root_approval: text(names::ROOT_APPROVAL)
                .and_then(|code| ApprovalMode::from_code(&code)),
            developer_mode: flag(names::DEVELOPER_MODE),
            alternative_stores: flag(names::ALTERNATIVE_STORES),
            google_play: flag(names::GOOGLE_PLAY),
        }
    }

    /// Android's values as `policy` decides them.
    pub fn of(policy: &OrgPolicy) -> AndroidPolicy {
        AndroidPolicy::read(|name| policy.decided(name).cloned())
    }

    /// The organization policy that decides these values, as a host with no policy store of
    /// its own, or a test, sets one.
    pub fn to_policy(&self) -> OrgPolicy {
        let mut policy = OrgPolicy::new(&ENTRIES);
        let decisions = [
            (
                names::INSTALL_POLICY,
                self.install_policy
                    .map(|mode| Decided::Text(mode.code().to_string())),
            ),
            (
                names::INSTALL_ALLOWLIST,
                self.install_allowlist
                    .as_ref()
                    .map(|list| Decided::List(list.iter().map(ToString::to_string).collect())),
            ),
            (
                names::ROOT_ELEVATION,
                self.root_elevation.map(Decided::Flag),
            ),
            (
                names::ROOT_APPROVAL,
                self.root_approval
                    .map(|mode| Decided::Text(mode.code().to_string())),
            ),
            (
                names::DEVELOPER_MODE,
                self.developer_mode.map(Decided::Flag),
            ),
            (
                names::ALTERNATIVE_STORES,
                self.alternative_stores.map(Decided::Flag),
            ),
            (names::GOOGLE_PLAY, self.google_play.map(Decided::Flag)),
        ];
        for (name, decided) in decisions {
            if let Some(decided) = decided {
                policy.decide(name, decided);
            }
        }
        policy
    }

    /// What the policy locks besides the settings, as the install rule needs it.
    pub fn locked(&self) -> Locked {
        Locked {
            alternative_stores: self.alternative_stores,
            google_play: self.google_play,
        }
    }

    /// Why `wanted` cannot be the install policy, when this decides a part of it otherwise.
    pub fn install_policy_refusal(&self, wanted: &InstallPolicy) -> Option<String> {
        if let Some(mode) = self.install_policy.filter(|mode| *mode != wanted.mode) {
            return Some(managed_refusal(settings_names::INSTALL_POLICY, mode.code()));
        }
        if let Some(list) = &self.install_allowlist {
            if *list != wanted.allowlist {
                return Some(managed_refusal(
                    settings_names::INSTALL_ALLOWLIST,
                    &format!("a list of {} entries", list.len()),
                ));
            }
        }
        None
    }

    /// Why `mode` cannot be an account's root approval, when this decides another.
    pub fn root_approval_refusal(&self, mode: ApprovalMode) -> Option<String> {
        self.root_approval
            .filter(|decided| *decided != mode)
            .map(|decided| managed_refusal(settings_names::ROOT_APPROVAL, decided.code()))
    }
}

/// Why `wanted` cannot be the install policy, when `policy` decides a part of it otherwise.
pub fn install_policy_refusal(policy: &OrgPolicy, wanted: &InstallPolicy) -> Option<String> {
    AndroidPolicy::of(policy).install_policy_refusal(wanted)
}

/// Why `mode` cannot be an account's root approval, when `policy` decides another.
pub fn root_approval_refusal(policy: &OrgPolicy, mode: ApprovalMode) -> Option<String> {
    AndroidPolicy::of(policy).root_approval_refusal(mode)
}

/// What an organization's policy locks that is not a setting of its own: whether the
/// alternative stores and microG, and Google Play, may be installed. `None` (the default)
/// leaves it to the user.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Locked {
    pub alternative_stores: Option<bool>,
    pub google_play: Option<bool>,
}

impl Locked {
    /// Whether the alternative stores and microG may be installed.
    pub fn alternative_stores_allowed(&self) -> bool {
        self.alternative_stores != Some(false)
    }

    /// Whether Google Play may be installed and used.
    pub fn google_play_allowed(&self) -> bool {
        self.google_play != Some(false)
    }

    /// The locks the install rule applies.
    pub fn install_locks(&self) -> Locks {
        Locks {
            alternative_stores: self.alternative_stores_allowed(),
        }
    }
}

/// The managed settings as the store's readers see them. The shared part (the settings and the
/// machine's) follows the policy through [`ManagedSettings`]' own rules; the parts the store
/// keeps for Android pass through, except where Android's values decide them.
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

    fn arm_translation(&self, user: &str) -> Result<Option<Package>, String> {
        self.inner().arm_translation(user)
    }

    fn set_arm_translation(&self, user: &str, package: Option<&Package>) -> Result<(), String> {
        self.inner().set_arm_translation(user, package)
    }

    fn arm_translation_boot(&self, user: &str) -> Result<Option<Translator>, String> {
        self.inner().arm_translation_boot(user)
    }

    fn set_arm_translation_boot(
        &self,
        user: &str,
        translator: Option<&Translator>,
    ) -> Result<(), String> {
        self.inner().set_arm_translation_boot(user, translator)
    }

    fn app_windows(&self, user: &str) -> Result<Vec<AppWindowSettings>, String> {
        self.inner().app_windows(user)
    }

    fn set_app_windows(&self, user: &str, apps: &[AppWindowSettings]) -> Result<(), String> {
        self.inner().set_app_windows(user, apps)
    }

    fn games(&self, user: &str) -> Result<GameSettings, String> {
        self.inner().games(user)
    }

    fn set_games(&self, user: &str, games: &GameSettings) -> Result<(), String> {
        self.inner().set_games(user, games)
    }

    /// No build of Google's apps while the policy does not allow Google Play: the next start of
    /// Android does not mount it. What the user installed is kept for when the policy allows it
    /// again.
    fn gapps(&self, user: &str) -> Result<Option<GappsPackage>, String> {
        if !self.locks().google_play_allowed() {
            return Ok(None);
        }
        self.inner().gapps(user)
    }

    fn set_gapps(&self, user: &str, package: Option<&GappsPackage>) -> Result<(), String> {
        if package.is_some() && !self.locks().google_play_allowed() {
            return Err(managed_refusal(settings_names::GOOGLE_PLAY, "not allowed"));
        }
        self.inner().set_gapps(user, package)
    }

    fn widevine(&self, user: &str) -> Result<Option<WidevinePackage>, String> {
        self.inner().widevine(user)
    }

    fn set_widevine(&self, user: &str, package: Option<&WidevinePackage>) -> Result<(), String> {
        self.inner().set_widevine(user, package)
    }

    fn root_apps(&self, user: &str) -> Result<Vec<RootApp>, String> {
        self.inner().root_apps(user)
    }

    fn set_root_app(&self, user: &str, package: &str, level: &str) -> Result<(), String> {
        self.inner().set_root_app(user, package, level)
    }

    fn root_approval(&self, user: &str) -> Result<ApprovalMode, String> {
        match AndroidPolicy::of(&self.policy().current()).root_approval {
            Some(mode) => Ok(mode),
            None => self.inner().root_approval(user),
        }
    }

    fn set_root_approval(&self, user: &str, mode: ApprovalMode) -> Result<(), String> {
        let policy = AndroidPolicy::of(&self.policy().current());
        if let Some(why) = policy.root_approval_refusal(mode) {
            return Err(why);
        }
        if policy.root_approval.is_some() {
            // Decided by the policy: the account's own choice stays as it was.
            return Ok(());
        }
        self.inner().set_root_approval(user, mode)
    }

    fn root_owner_key(&self, user: &str) -> Result<Option<Vec<u8>>, String> {
        self.inner().root_owner_key(user)
    }

    fn set_root_owner_key(&self, user: &str, key: Option<&[u8]>) -> Result<(), String> {
        self.inner().set_root_owner_key(user, key)
    }

    fn install_policy(&self) -> Result<InstallPolicy, String> {
        let mut stored = self.inner().install_policy()?;
        let policy = AndroidPolicy::of(&self.policy().current());
        if let Some(mode) = policy.install_policy {
            stored.mode = mode;
        }
        if let Some(list) = policy.install_allowlist {
            stored.allowlist = list;
        }
        Ok(stored)
    }

    fn set_install_policy(&self, wanted: &InstallPolicy) -> Result<(), String> {
        let policy = AndroidPolicy::of(&self.policy().current());
        if let Some(why) = policy.install_policy_refusal(wanted) {
            return Err(why);
        }
        let mut kept = wanted.clone();
        let stored = self.inner().install_policy()?;
        if policy.install_policy.is_some() {
            kept.mode = stored.mode;
        }
        if policy.install_allowlist.is_some() {
            kept.allowlist = stored.allowlist;
        }
        self.inner().set_install_policy(&kept)
    }

    fn locks(&self) -> Locked {
        AndroidPolicy::of(&self.policy().current()).locked()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use super::*;
    use crate::org_policy::{OrganizationPolicy, PolicySource, PolicyValue};
    use crate::settings::MemorySettings;

    /// A policy store whose values a test changes, telling the follower as the OS would.
    #[derive(Default)]
    struct FakeSource {
        values: Mutex<Vec<(String, PolicyValue)>>,
        changed: Mutex<Option<Box<dyn Fn() + Send + Sync>>>,
    }

    impl FakeSource {
        fn change(&self, values: Vec<(String, PolicyValue)>) {
            *self.values.lock().unwrap() = values;
            if let Some(changed) = self.changed.lock().unwrap().as_ref() {
                changed();
            }
        }
    }

    impl PolicySource for FakeSource {
        fn read(&self) -> Result<Vec<(String, PolicyValue)>, String> {
            Ok(self.values.lock().unwrap().clone())
        }
        fn follow(&self, changed: Box<dyn Fn() + Send + Sync>) -> Result<(), String> {
            *self.changed.lock().unwrap() = Some(changed);
            Ok(())
        }
    }

    fn value(name: &str, value: PolicyValue) -> (String, PolicyValue) {
        (name.to_string(), value)
    }

    const USER: &str = "S-1-5-21-1-2-3-1001";

    #[test]
    fn fr45_organization_policy_wins_over_user_settings() {
        let source = Arc::new(FakeSource::default());
        let policy = OrganizationPolicy::follow(&ENTRIES, source.clone());
        let inner: Arc<dyn SettingsStore> = Arc::new(MemorySettings::default());
        let store = ManagedSettings::new(inner.clone(), policy.clone());
        // No policy: the user's choices stand.
        let mine = Settings {
            developer_mode: true,
            ..Settings::default()
        };
        store.set(USER, &mine).unwrap();
        assert!(store.get(USER).unwrap().developer_mode);
        // The organization turns developer mode off and sets no-sideload: they win at once,
        // without anything starting again.
        source.change(vec![
            value(names::DEVELOPER_MODE, PolicyValue::Number(0)),
            value(
                names::INSTALL_POLICY,
                PolicyValue::Text("no-sideload".into()),
            ),
            value(names::ROOT_ELEVATION, PolicyValue::Flag(false)),
            value(names::ROOT_APPROVAL, PolicyValue::Text("admin".into())),
            value(names::GOOGLE_PLAY, PolicyValue::Number(0)),
        ]);
        assert!(!store.get(USER).unwrap().developer_mode);
        assert_eq!(store.install_policy().unwrap().mode, Mode::NoSideload);
        assert!(!store.machine().root_elevation);
        assert!(!store.locks().google_play_allowed());
        assert_eq!(
            policy.current().managed(),
            [
                settings_names::INSTALL_POLICY,
                settings_names::ROOT_ELEVATION,
                settings_names::ROOT_APPROVAL,
                settings_names::DEVELOPER_MODE,
                settings_names::GOOGLE_PLAY,
            ]
        );
        // What it decides cannot be changed, and the refusal says why.
        let why = store.set(USER, &mine).unwrap_err();
        assert!(why.contains("managed by your organization"), "{why}");
        assert!(store
            .set_install_policy(&InstallPolicy::default())
            .unwrap_err()
            .contains("install-policy"));
        assert!(store.set_root_approval(USER, ApprovalMode::Owner).is_err());
        // A change that keeps the decided values goes through, and the user's own choice stays
        // underneath.
        let other = Settings {
            clipboard: false,
            developer_mode: false,
            ..Settings::default()
        };
        store.set(USER, &other).unwrap();
        assert!(!store.get(USER).unwrap().clipboard);
        assert!(inner.get(USER).unwrap().developer_mode);
        // The organization drops the policy: the user's choice applies again.
        source.change(Vec::new());
        assert!(store.get(USER).unwrap().developer_mode);
        assert_eq!(store.install_policy().unwrap().mode, Mode::Open);
        assert!(store.locks().google_play_allowed());
    }

    #[test]
    fn fr45_a_policy_value_that_does_not_read_is_left_out_and_logged() {
        let policy = OrgPolicy::from_values(
            &ENTRIES,
            &[
                value("installpolicy", PolicyValue::Text("closed".into())),
                value(names::DEVELOPER_MODE, PolicyValue::Number(7)),
                value(
                    names::INSTALL_ALLOWLIST,
                    PolicyValue::List(vec![format!("{} com.example.notes", "ab".repeat(32))]),
                ),
                value("Unknown", PolicyValue::Number(1)),
            ],
        );
        let android = AndroidPolicy::of(&policy);
        assert_eq!(android.install_policy, None);
        assert_eq!(android.developer_mode, None);
        assert_eq!(android.install_allowlist.as_ref().map(Vec::len), Some(1));
        assert_eq!(policy.problems.len(), 2);
    }

    #[test]
    fn fr45_policy_files_read_as_json_objects() {
        let values = OrgPolicy::values_from_json(
            r#"{"InstallPolicy": "allowlist", "DeveloperMode": false, "InstallAllowlist": []}"#,
        )
        .unwrap();
        let policy = AndroidPolicy::of(&OrgPolicy::from_values(&ENTRIES, &values));
        assert_eq!(policy.install_policy, Some(Mode::Allowlist));
        assert_eq!(policy.developer_mode, Some(false));
        assert_eq!(policy.install_allowlist, Some(Vec::new()));
        assert!(OrgPolicy::values_from_json("[1]").is_err());
    }

    #[test]
    fn fr45_a_policy_that_cannot_be_read_keeps_the_last_one() {
        struct Failing;
        impl PolicySource for Failing {
            fn read(&self) -> Result<Vec<(String, PolicyValue)>, String> {
                Err("denied".into())
            }
            fn follow(&self, _: Box<dyn Fn() + Send + Sync>) -> Result<(), String> {
                Ok(())
            }
        }
        let policy = OrganizationPolicy::fixed(
            AndroidPolicy {
                developer_mode: Some(false),
                ..AndroidPolicy::default()
            }
            .to_policy(),
        );
        policy.reload(&Failing);
        assert_eq!(
            AndroidPolicy::of(&policy.current()).developer_mode,
            Some(false)
        );
    }

    #[test]
    fn fr45_android_values_read_back_as_they_were_decided() {
        let decided = AndroidPolicy {
            install_policy: Some(Mode::NoSideload),
            install_allowlist: Some(
                parse_allowlist(&[format!("{} com.example.notes", "ab".repeat(32))]).unwrap(),
            ),
            root_elevation: Some(true),
            root_approval: Some(ApprovalMode::Owner),
            developer_mode: Some(false),
            alternative_stores: Some(false),
            google_play: Some(true),
        };
        let policy = decided.to_policy();
        assert_eq!(AndroidPolicy::of(&policy), decided);
        assert_eq!(policy.managed().len(), 7);
        assert_eq!(
            policy.describe(),
            "install policy no-sideload, an allowlist of 1 entries, root elevation on, \
             root approval owner, developer mode off, alternative stores and microG not \
             allowed, Google Play allowed"
        );
    }
}
