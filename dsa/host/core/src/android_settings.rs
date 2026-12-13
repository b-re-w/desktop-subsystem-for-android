//! The parts of the settings Android's features keep beside the shared ones
//! ([`crate::settings`]), each in a section of its own, and how they follow an organization's
//! policy ([`crate::android_policy`]).
//!
//! The shared store keeps a section as text and knows nothing of what it holds. The sections,
//! in the service's folder:
//!
//! ```text
//! <dir>/install-policy.json  {"mode": "no-sideload", "allowlist": ["<sha256> <package>"]},
//!                             the computer's install policy, while it is not open
//! <dir>/users/<user>.arm-translation.json
//!                             the ARM translation package the user installed, if any
//! <dir>/users/<user>.arm-translation-boot.json
//!                             the translator the user's latest boot of Android was told to use
//! <dir>/users/<user>.games.json
//!                             what the user chose on the Games page for controllers and key maps
//! <dir>/users/<user>.gapps.json
//!                             the build of Google's apps the user installed, if any
//! <dir>/users/<user>.widevine.json
//!                             the Widevine module the user installed, if any
//! <dir>/users/<user>.root-apps.json
//!                             the root elevation level of each of the user's apps that has one
//! <dir>/users/<user>.root-approval.json
//!                             how the user's root requests are approved, while it is not the
//!                             default, and the owner check's key
//! ```
//!
//! [`AndroidSettings`] reads and keeps them on any store, so every reader (the sessions, the
//! boot, the local API) goes through the same rules.

use serde::{Deserialize, Serialize};

use crate::android_policy::{names, settings_names, AndroidPolicy, Locked};
use crate::arm_translation::{Package, Translator};
use crate::games::GameSettings;
use crate::gapps::GappsPackage;
use crate::install_policy::{parse_allowlist, InstallPolicy, Mode};
use crate::org_policy::managed_refusal;
use crate::root_approval::ApprovalMode;
use crate::settings::{section_text, Decided, Section, Sections, SettingsStore, Stored};
use crate::widevine::WidevinePackage;

/// The names of Android's sections.
pub mod sections {
    /// The computer's install policy; the machine's.
    pub const INSTALL_POLICY: &str = "install-policy";
    pub const ARM_TRANSLATION: &str = "arm-translation";
    pub const ARM_TRANSLATION_BOOT: &str = "arm-translation-boot";
    pub const GAMES: &str = "games";
    pub const GAPPS: &str = "gapps";
    pub const WIDEVINE: &str = "widevine";
    pub const ROOT_APPS: &str = "root-apps";
    pub const ROOT_APPROVAL: &str = "root-approval";
}

/// One app's stored root elevation level: the package and its level ("off", "ask" or
/// "remember"). Kept per user in the `root-apps` section.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RootApp {
    pub package: String,
    pub level: String,
}

/// An account's stored root approval state, kept per user in the `root-approval` section while
/// it is not the default: the approval mode, and the public key of the account's owner check
/// once it has one.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
struct RootApprovalFile {
    mode: String,
    /// The owner check's public key, as hex; empty until the account's first owner check.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    owner_key: String,
}

impl RootApprovalFile {
    fn of(stored: Option<Stored>) -> Result<RootApprovalFile, String> {
        stored
            .map(|stored| stored.parse())
            .transpose()
            .map(Option::unwrap_or_default)
    }

    /// Whether the file says nothing beyond the defaults, so it need not be kept.
    fn is_default(&self) -> bool {
        self.owner_key.is_empty()
            && ApprovalMode::from_code(&self.mode).is_none_or(|mode| mode == ApprovalMode::Admin)
    }

    /// The section's text, or none when the state is all defaults.
    fn kept(&self) -> Option<String> {
        (!self.is_default()).then(|| section_text(self))
    }
}

/// The computer's install policy as its section keeps it, while it is not the default (open,
/// with no allowlist).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
struct InstallPolicyFile {
    mode: String,
    #[serde(default)]
    allowlist: Vec<String>,
}

impl InstallPolicyFile {
    fn of(policy: &InstallPolicy) -> InstallPolicyFile {
        InstallPolicyFile {
            mode: policy.mode.code().to_string(),
            allowlist: policy.allowlist_text(),
        }
    }

    fn policy(&self) -> Result<InstallPolicy, String> {
        Ok(InstallPolicy {
            mode: Mode::parse(&self.mode)?,
            allowlist: parse_allowlist(&self.allowlist)?,
        })
    }
}

/// Sets `package`'s level among `apps`. The adb shell item is kept only while it differs from
/// its default (ask). An app's level is kept even when it is off: apps that share an Android
/// user ID are one group, and one of them set to off keeps the whole group off, which an app
/// merely left at the default does not.
fn update_root_apps(apps: &mut Vec<RootApp>, package: &str, level: &str) {
    apps.retain(|app| app.package != package);
    if !crate::root_elevation::is_adb_shell(package)
        || level != crate::root_elevation::default_level(package).code()
    {
        apps.push(RootApp {
            package: package.to_string(),
            level: level.to_string(),
        });
    }
    apps.sort_by(|a, b| a.package.cmp(&b.package));
}

fn flag(store: &(impl SettingsStore + ?Sized), name: &str) -> Option<bool> {
    match store.decided(name) {
        Some(Decided::Flag(on)) => Some(on),
        _ => None,
    }
}

fn text(store: &(impl SettingsStore + ?Sized), name: &str) -> Option<String> {
    match store.decided(name) {
        Some(Decided::Text(text)) => Some(text),
        _ => None,
    }
}

/// The install policy as the store keeps it, before the organization's policy.
fn stored_install_policy(store: &(impl SettingsStore + ?Sized)) -> Result<InstallPolicy, String> {
    match store.section(Section::Machine(sections::INSTALL_POLICY))? {
        None => Ok(InstallPolicy::default()),
        Some(stored) => stored
            .parse::<InstallPolicyFile>()?
            .policy()
            .map_err(|why| {
                format!(
                    "the install policy in {} is not usable: {why}",
                    stored.place
                )
            }),
    }
}

/// What the organization's policy decides of the install policy, through `store`.
fn install_policy_decided(store: &(impl SettingsStore + ?Sized)) -> AndroidPolicy {
    AndroidPolicy {
        install_policy: text(store, names::INSTALL_POLICY).and_then(|code| Mode::from_code(&code)),
        install_allowlist: match store.decided(names::INSTALL_ALLOWLIST) {
            Some(Decided::List(list)) => parse_allowlist(&list).ok(),
            _ => None,
        },
        ..AndroidPolicy::default()
    }
}

/// What the organization's policy decides of root approval, through `store`.
fn root_approval_decided(store: &(impl SettingsStore + ?Sized)) -> AndroidPolicy {
    AndroidPolicy {
        root_approval: text(store, names::ROOT_APPROVAL)
            .and_then(|code| ApprovalMode::from_code(&code)),
        ..AndroidPolicy::default()
    }
}

/// Android's parts of the settings, on any store. What an organization's policy decides
/// ([`SettingsStore::decided`]) wins over them, as it wins over the shared settings.
pub trait AndroidSettings: SettingsStore {
    /// The ARM translation package `user` has installed, if any.
    fn arm_translation(&self, user: &str) -> Result<Option<Package>, String> {
        self.read_section(Section::User(user, sections::ARM_TRANSLATION))
    }

    /// Records the ARM translation package `user` has installed, or that there is none.
    fn set_arm_translation(&self, user: &str, package: Option<&Package>) -> Result<(), String> {
        self.write_section(Section::User(user, sections::ARM_TRANSLATION), package)
    }

    /// The ARM translator `user`'s latest boot of Android was told to use, if any.
    fn arm_translation_boot(&self, user: &str) -> Result<Option<Translator>, String> {
        self.read_section(Section::User(user, sections::ARM_TRANSLATION_BOOT))
    }

    /// Records the ARM translator a boot of `user`'s Android is told to use, or that it is told
    /// to use none.
    fn set_arm_translation_boot(
        &self,
        user: &str,
        translator: Option<&Translator>,
    ) -> Result<(), String> {
        self.write_section(
            Section::User(user, sections::ARM_TRANSLATION_BOOT),
            translator,
        )
    }

    /// What `user` chose on the Games page for controllers and key maps; the defaults when
    /// nothing was chosen.
    fn games(&self, user: &str) -> Result<GameSettings, String> {
        self.read_section(Section::User(user, sections::GAMES))
            .map(Option::unwrap_or_default)
    }

    /// Replaces what `user` chose on the Games page for controllers and key maps.
    fn set_games(&self, user: &str, games: &GameSettings) -> Result<(), String> {
        self.write_section(Section::User(user, sections::GAMES), Some(games))
    }

    /// The build of Google's apps `user` has installed, if any. None while the organization's
    /// policy does not allow Google Play: the next start of Android does not mount it. What the
    /// user installed is kept for when the policy allows it again.
    fn gapps(&self, user: &str) -> Result<Option<GappsPackage>, String> {
        if !self.locks().google_play_allowed() {
            return Ok(None);
        }
        self.read_section(Section::User(user, sections::GAPPS))
    }

    /// Records the build of Google's apps `user` has installed, or that there is none.
    fn set_gapps(&self, user: &str, package: Option<&GappsPackage>) -> Result<(), String> {
        if package.is_some() && !self.locks().google_play_allowed() {
            return Err(managed_refusal(settings_names::GOOGLE_PLAY, "not allowed"));
        }
        self.write_section(Section::User(user, sections::GAPPS), package)
    }

    /// The Widevine module `user` has installed, if any.
    fn widevine(&self, user: &str) -> Result<Option<WidevinePackage>, String> {
        self.read_section(Section::User(user, sections::WIDEVINE))
    }

    /// Records the Widevine module `user` has installed, or that there is none.
    fn set_widevine(&self, user: &str, package: Option<&WidevinePackage>) -> Result<(), String> {
        self.write_section(Section::User(user, sections::WIDEVINE), package)
    }

    /// The root elevation level of each of `user`'s apps that has one other than off, by
    /// package name. Apps the user has not set are off and are not listed.
    fn root_apps(&self, user: &str) -> Result<Vec<RootApp>, String> {
        self.read_section(Section::User(user, sections::ROOT_APPS))
            .map(Option::unwrap_or_default)
    }

    /// Records the root elevation level of one of `user`'s apps. The package's default level
    /// (off for an app, ask for adb shell) forgets it.
    fn set_root_app(&self, user: &str, package: &str, level: &str) -> Result<(), String> {
        self.change_section(Section::User(user, sections::ROOT_APPS), &mut |stored| {
            let mut apps: Vec<RootApp> = match stored {
                Some(stored) => stored.parse()?,
                None => Vec::new(),
            };
            update_root_apps(&mut apps, package, level);
            Ok((!apps.is_empty()).then(|| section_text(&apps)))
        })
    }

    /// How `user`'s root requests are approved: `admin` unless the account switched, or the
    /// organization's policy decides it for every account.
    fn root_approval(&self, user: &str) -> Result<ApprovalMode, String> {
        if let Some(mode) = root_approval_decided(self).root_approval {
            return Ok(mode);
        }
        match self.section(Section::User(user, sections::ROOT_APPROVAL))? {
            None => Ok(ApprovalMode::Admin),
            Some(stored) => {
                let file: RootApprovalFile = stored.parse()?;
                ApprovalMode::from_code(&file.mode).ok_or_else(|| {
                    format!(
                        "{} names the root approval mode {:?}, which is neither admin nor owner",
                        stored.place, file.mode
                    )
                })
            }
        }
    }

    /// Records how `user`'s root requests are approved. `admin`, the default, forgets it. A
    /// mode other than the one the organization's policy decides is refused with why; the one
    /// it decides leaves the account's own choice as it was.
    fn set_root_approval(&self, user: &str, mode: ApprovalMode) -> Result<(), String> {
        let decided = root_approval_decided(self);
        if let Some(why) = decided.root_approval_refusal(mode) {
            return Err(why);
        }
        if decided.root_approval.is_some() {
            // Decided by the policy: the account's own choice stays as it was.
            return Ok(());
        }
        self.change_section(
            Section::User(user, sections::ROOT_APPROVAL),
            &mut |stored| {
                let mut file = RootApprovalFile::of(stored)?;
                file.mode = mode.code().to_string();
                Ok(file.kept())
            },
        )
    }

    /// The public key of `user`'s owner check (the account's own key, which only its owner can
    /// have sign), as it was registered at the account's first owner check; `None` before
    /// that.
    fn root_owner_key(&self, user: &str) -> Result<Option<Vec<u8>>, String> {
        let Some(stored) = self.section(Section::User(user, sections::ROOT_APPROVAL))? else {
            return Ok(None);
        };
        let file: RootApprovalFile = stored.parse()?;
        if file.owner_key.is_empty() {
            return Ok(None);
        }
        crate::hex::decode(&file.owner_key)
            .map(Some)
            .ok_or_else(|| format!("{} holds an owner check key that is not hex", stored.place))
    }

    /// Registers the public key of `user`'s owner check, or forgets it with `None`.
    fn set_root_owner_key(&self, user: &str, key: Option<&[u8]>) -> Result<(), String> {
        self.change_section(
            Section::User(user, sections::ROOT_APPROVAL),
            &mut |stored| {
                let mut file = RootApprovalFile::of(stored)?;
                if file.mode.is_empty() {
                    file.mode = ApprovalMode::Admin.code().to_string();
                }
                file.owner_key = key.map(crate::hex::encode).unwrap_or_default();
                Ok(file.kept())
            },
        )
    }

    /// The computer's install policy: which installs Android lets through. Open, with an empty
    /// allowlist, unless someone changed it; what the organization's policy decides of it wins.
    fn install_policy(&self) -> Result<InstallPolicy, String> {
        let mut stored = stored_install_policy(self)?;
        let decided = install_policy_decided(self);
        if let Some(mode) = decided.install_policy {
            stored.mode = mode;
        }
        if let Some(list) = decided.install_allowlist {
            stored.allowlist = list;
        }
        Ok(stored)
    }

    /// Replaces the computer's install policy. Whether the caller may is the service's
    /// question, not the store's. A part the organization's policy decides otherwise is
    /// refused with why, and the computer's own choice of a part it decides stays as it was.
    fn set_install_policy(&self, wanted: &InstallPolicy) -> Result<(), String> {
        let decided = install_policy_decided(self);
        if let Some(why) = decided.install_policy_refusal(wanted) {
            return Err(why);
        }
        let mut kept = wanted.clone();
        let stored = stored_install_policy(self)?;
        if decided.install_policy.is_some() {
            kept.mode = stored.mode;
        }
        if decided.install_allowlist.is_some() {
            kept.allowlist = stored.allowlist;
        }
        let file = (kept != InstallPolicy::default()).then(|| InstallPolicyFile::of(&kept));
        self.write_section(Section::Machine(sections::INSTALL_POLICY), file.as_ref())
    }

    /// What the organization's policy locks for every user of the computer (the alternative
    /// stores and microG, and Google Play). Nothing is locked unless an organization policy
    /// says so.
    fn locks(&self) -> Locked {
        Locked {
            alternative_stores: flag(self, names::ALTERNATIVE_STORES),
            google_play: flag(self, names::GOOGLE_PLAY),
        }
    }
}

impl<S: SettingsStore + ?Sized> AndroidSettings for S {}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::settings::{FileSettings, MemorySettings, Settings};

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("dsa-settings-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn fr45_the_install_policy_is_open_until_changed_and_is_kept() {
        let dir = scratch("install-policy");
        let store = FileSettings::new(&dir);
        assert_eq!(store.install_policy().unwrap(), InstallPolicy::default());
        let chosen = InstallPolicy {
            mode: Mode::NoSideload,
            allowlist: parse_allowlist(&[
                "AA:BB:CC:DD:EE:FF:00:11:22:33:44:55:66:77:88:99:AA:BB:CC:DD:EE:FF:00:11:22:33:44:55:66:77:88:99 com.example.notes",
            ])
            .unwrap(),
        };
        store.set_install_policy(&chosen).unwrap();
        assert_eq!(FileSettings::new(&dir).install_policy().unwrap(), chosen);
        store.set_install_policy(&InstallPolicy::default()).unwrap();
        assert!(!dir.join("install-policy.json").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn fr25_arm_translation_is_on_by_default_and_its_package_is_kept_per_user() {
        let dir = scratch("arm-translation");
        let store = FileSettings::new(&dir);
        assert!(store.get("uid:1000").unwrap().arm_translation);
        assert_eq!(store.arm_translation("uid:1000").unwrap(), None);
        let package = Package {
            name: "Translator".into(),
            version: "1".into(),
            library: "libtranslator.so".into(),
            abis: vec!["arm64-v8a".into()],
            license: "Apache-2.0".into(),
        };
        store
            .set_arm_translation("uid:1000", Some(&package))
            .unwrap();
        let again = FileSettings::new(&dir);
        assert_eq!(again.arm_translation("uid:1000").unwrap(), Some(package));
        assert_eq!(again.arm_translation("uid:1001").unwrap(), None);
        again.set_arm_translation("uid:1000", None).unwrap();
        assert_eq!(again.arm_translation("uid:1000").unwrap(), None);
        // Removing what is not there is not an error.
        again.set_arm_translation("uid:1000", None).unwrap();
        let off = again
            .set(
                "uid:1000",
                &Settings {
                    arm_translation: false,
                    ..Settings::default()
                },
            )
            .unwrap();
        assert!(!off.arm_translation);
        assert!(
            !FileSettings::new(&dir)
                .get("uid:1000")
                .unwrap()
                .arm_translation
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn fr25_the_translator_a_boot_was_told_to_use_is_kept_per_user() {
        use crate::arm_translation::Source;
        let dir = scratch("arm-translation-boot");
        let store = FileSettings::new(&dir);
        assert_eq!(store.arm_translation_boot("uid:1000").unwrap(), None);
        let booted = Translator {
            source: Source::Default,
            package: Package {
                name: "Digitalis".into(),
                version: "17-abefbe2b1600".into(),
                library: "libberberis_arm64.so".into(),
                abis: vec!["arm64-v8a".into()],
                license: "Apache-2.0".into(),
            },
        };
        store
            .set_arm_translation_boot("uid:1000", Some(&booted))
            .unwrap();
        let again = FileSettings::new(&dir);
        assert_eq!(
            again.arm_translation_boot("uid:1000").unwrap(),
            Some(booted.clone())
        );
        assert_eq!(again.arm_translation_boot("uid:1001").unwrap(), None);
        again.set_arm_translation_boot("uid:1000", None).unwrap();
        assert_eq!(again.arm_translation_boot("uid:1000").unwrap(), None);
        again.set_arm_translation_boot("uid:1000", None).unwrap();
        let memory = MemorySettings::default();
        memory
            .set_arm_translation_boot("uid:1000", Some(&booted))
            .unwrap();
        assert_eq!(
            memory.arm_translation_boot("uid:1000").unwrap(),
            Some(booted)
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn fr32_the_google_apps_a_user_installed_are_kept_per_user() {
        let dir = scratch("gapps");
        let store = FileSettings::new(&dir);
        assert_eq!(store.gapps("uid:1000").unwrap(), None);
        let package = GappsPackage {
            variant: "core".into(),
            version: "20261001".into(),
            android_version: "16.0".into(),
            sdk: 36,
            arch: "x86_64".into(),
            file: "LiteGapps-core-x86_64-16.0-20261001-official.zip".into(),
            source: "https://example.com/build.zip".into(),
            md5: "ea9945a6d63849fa9e51782edfe613a4".into(),
            image_format: crate::gapps::IMAGE_FORMAT,
            services: Some(crate::gapps::ServicesPackage {
                version: "20261001".into(),
                android_version: "17.0".into(),
                sdk: 37,
                file: "LiteGapps-core-x86_64-17.0-20261001-official.zip".into(),
                source: "https://example.com/services.zip".into(),
                md5: "0ba555455f04e4a667ebac137fbe4c02".into(),
                services_version: "26.26.34".into(),
            }),
        };
        store.set_gapps("uid:1000", Some(&package)).unwrap();
        let again = FileSettings::new(&dir);
        assert_eq!(again.gapps("uid:1000").unwrap(), Some(package));
        assert_eq!(again.gapps("uid:1001").unwrap(), None);
        again.set_gapps("uid:1000", None).unwrap();
        assert_eq!(again.gapps("uid:1000").unwrap(), None);
        // Removing what is not there is not an error.
        again.set_gapps("uid:1000", None).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn fr37_the_widevine_module_a_user_installed_is_kept_per_user() {
        let dir = scratch("widevine");
        let store = FileSettings::new(&dir);
        assert_eq!(store.widevine("uid:1000").unwrap(), None);
        let package = WidevinePackage {
            apex: "com.google.android.widevine.apex".into(),
            version: "BE2A.250530.026.F3 (API 36, r7)".into(),
            android_major: 16,
            abi: "x86_64".into(),
            source: "https://dl.google.com/android/repository/sys-img/google_apis/x.zip".into(),
            size: 4096,
            sha256: "0".repeat(64),
            license: "android-sdk-license".into(),
        };
        store.set_widevine("uid:1000", Some(&package)).unwrap();
        let again = FileSettings::new(&dir);
        assert_eq!(again.widevine("uid:1000").unwrap(), Some(package));
        assert_eq!(again.widevine("uid:1001").unwrap(), None);
        again.set_widevine("uid:1000", None).unwrap();
        assert_eq!(again.widevine("uid:1000").unwrap(), None);
        again.set_widevine("uid:1000", None).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn fr35_root_levels_and_the_approval_mode_are_kept_per_user_and_forgotten_at_the_default() {
        let dir = scratch("root-sections");
        let store = FileSettings::new(&dir);
        let user = "uid:1000";
        store
            .set_root_app(user, "com.example.su", "remember")
            .unwrap();
        assert_eq!(
            FileSettings::new(&dir).root_apps(user).unwrap(),
            [RootApp {
                package: "com.example.su".into(),
                level: "remember".into(),
            }]
        );
        assert!(dir.join("users").join("uid_1000.root-apps.json").exists());
        assert_eq!(store.root_approval(user).unwrap(), ApprovalMode::Admin);
        store.set_root_approval(user, ApprovalMode::Owner).unwrap();
        store.set_root_owner_key(user, Some(&[1, 2, 3])).unwrap();
        let again = FileSettings::new(&dir);
        assert_eq!(again.root_approval(user).unwrap(), ApprovalMode::Owner);
        assert_eq!(again.root_owner_key(user).unwrap(), Some(vec![1, 2, 3]));
        // Back to the defaults: nothing is kept.
        again.set_root_owner_key(user, None).unwrap();
        again.set_root_approval(user, ApprovalMode::Admin).unwrap();
        assert!(!dir
            .join("users")
            .join("uid_1000.root-approval.json")
            .exists());
        // The same rules in memory.
        let memory = MemorySettings::default();
        memory.set_root_owner_key(user, Some(&[4])).unwrap();
        assert_eq!(memory.root_approval(user).unwrap(), ApprovalMode::Admin);
        assert_eq!(memory.root_owner_key(user).unwrap(), Some(vec![4]));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
