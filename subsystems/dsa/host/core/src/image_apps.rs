//! The apps an Android image comes with, as the image itself says them: a list beside its disks,
//! made with it, of each app's package, its name in every language and its icon.
//!
//! A host whose apps have programs of their own ([`crate::app_programs`]) makes them from what
//! Android says of the apps. The first apps of a user's Android have started by the time it says
//! anything, so for those the host goes by this list. What Android says afterwards counts more.
//!
//! The list is written by `app_list.py` of the guest's image, whose comment says what is in it.
//! `image.json` names the file with its hash, so the image's signature covers it. An image from
//! before the list has none.

use std::collections::BTreeMap;
use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};

use serde::Deserialize;
use sha2::{Digest, Sha256};

use crate::apk_info::zip::Archive;
use crate::compositor::window_hosts::is_valid_package;

/// The list's file in the folder of an image.
const LIST_NAME: &str = "apps.zip";

/// The form of the list this reads.
const FORMAT: u32 = 1;

/// The largest list that is read, and the largest text and icon in one.
const LARGEST_LIST: u64 = 64 << 20;
const LARGEST_TEXT: usize = 16 << 20;
const LARGEST_ICON: usize = 1 << 20;

/// The list of an image, which is read when it is needed and not kept.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageApps {
    file: PathBuf,
    sha256: String,
}

/// An app of the image, as the user of some languages sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageApp {
    pub package: String,
    pub label: String,
    /// `None` for an app that names no icon, or one that only Android can draw.
    pub icon_png: Option<Vec<u8>>,
}

/// The list, opened.
pub struct AppList {
    archive: Archive<Cursor<Vec<u8>>>,
    apps: BTreeMap<String, Names>,
}

#[derive(Deserialize)]
struct Text {
    format: u32,
    #[serde(default)]
    apps: Vec<Names>,
}

/// An app's names by language, "" for every language with none of its own, and the other
/// languages it has any text in.
#[derive(Deserialize)]
struct Names {
    package: String,
    names: BTreeMap<String, String>,
    #[serde(default)]
    languages: Vec<String>,
}

impl ImageApps {
    /// The list of the image in the folder `image`, as its `image.json` names it. `None` for an
    /// image that has none.
    pub fn of(image: &Path) -> Result<Option<Self>, String> {
        let manifest = image.join("image.json");
        let text = std::fs::read(&manifest)
            .map_err(|why| format!("reading {}: {why}", manifest.display()))?;
        let manifest: serde_json::Value = serde_json::from_slice(&text)
            .map_err(|why| format!("{}: {why}", manifest.display()))?;
        let Some(entry) = manifest["files"].get(LIST_NAME) else {
            return Ok(None);
        };
        let sha256 = (entry["sha256"].as_str())
            .ok_or_else(|| format!("image.json names no SHA-256 of {LIST_NAME}"))?;
        Ok(Some(Self {
            file: image.join(LIST_NAME),
            sha256: sha256.to_ascii_lowercase(),
        }))
    }

    /// The list, when the programs of all its apps are to be made before anybody asks for one:
    /// for a user none of whose apps has any (`none_made`), as many of them start one after another
    /// then. Later only an app that an update of the image added can be without, and its program is
    /// made as it is asked for: one of an app the user removed would come back otherwise.
    pub fn to_make_ahead(&self, none_made: bool) -> Result<Option<AppList>, String> {
        none_made.then(|| self.open()).transpose()
    }

    /// Reads the list, which has to be the file `image.json` names.
    pub fn open(&self) -> Result<AppList, String> {
        let failed = |why: String| format!("{}: {why}", self.file.display());
        let mut bytes = Vec::new();
        std::fs::File::open(&self.file)
            .and_then(|file| file.take(LARGEST_LIST).read_to_end(&mut bytes))
            .map_err(|why| failed(why.to_string()))?;
        if crate::hex::encode(&Sha256::digest(&bytes)) != self.sha256 {
            return Err(failed("it is not the file image.json names".into()));
        }
        AppList::read(bytes).map_err(failed)
    }
}

impl AppList {
    fn read(bytes: Vec<u8>) -> Result<Self, String> {
        let mut archive = Archive::open(Cursor::new(bytes))?;
        let entry = archive.entry("apps.json").cloned();
        let text = archive.read(&entry.ok_or("it has no apps.json")?, LARGEST_TEXT)?;
        let text: Text = serde_json::from_slice(&text).map_err(|why| why.to_string())?;
        if text.format != FORMAT {
            return Err(format!(
                "it is of format {}, and this build reads format {FORMAT}",
                text.format
            ));
        }
        let apps = (text.apps.into_iter())
            .filter(|app| is_valid_package(&app.package))
            .map(|app| (app.package.clone(), app));
        Ok(Self {
            apps: apps.collect(),
            archive,
        })
    }

    /// The packages of the apps.
    pub fn packages(&self) -> Vec<String> {
        self.apps.keys().cloned().collect()
    }

    /// The app `package`, named in the first of `languages` it can be, as Android chooses. They are
    /// the guest's ([`crate::system_settings::UserLanguages`]). `None` when it is not in the image.
    pub fn app(&mut self, package: &str, languages: &[String]) -> Result<Option<ImageApp>, String> {
        let Some(app) = self.apps.get(package) else {
            return Ok(None);
        };
        let label = app.label(languages).unwrap_or(package).to_owned();
        let icon = self.archive.entry(&format!("icons/{package}.png")).cloned();
        let icon_png = match icon {
            Some(icon) => Some(self.archive.read(&icon, LARGEST_ICON)?),
            None => None,
        };
        Ok(Some(ImageApp {
            package: package.to_owned(),
            label,
            icon_png,
        }))
    }
}

impl Names {
    /// The name for a user of `languages`. Android first settles on one language for the app, the
    /// first of the user's that it has any text in, or English, which every app is taken to have.
    /// Then it looks for the text in that language, and for the one of no language after it.
    fn label(&self, languages: &[String]) -> Option<&str> {
        let wanted: Vec<Tag> = languages.iter().map(|tag| Tag::of(tag)).collect();
        let own = self.names.keys().chain(&self.languages);
        let own: Vec<Tag> = own
            .map(|tag| Tag::of(tag))
            .filter(|tag| !tag.is_test())
            .collect();
        let has = |tag: &&Tag| tag.language == "en" || own.iter().any(|it| it.reads_as(tag));
        let chosen = wanted.iter().find(has).or(wanted.first());
        let named = chosen.and_then(|chosen| {
            (self.names.iter())
                .map(|(tag, name)| (Tag::of(tag), name))
                .filter(|(tag, _)| !tag.language.is_empty() && !tag.is_test())
                .filter(|(tag, _)| tag.reads_as(chosen))
                .filter_map(|(tag, name)| Some((chosen.distance(&tag)?, tag.region, name)))
                .min()
                .map(|(_, _, name)| name)
        });
        named.or(self.names.get("")).map(String::as_str)
    }
}

/// A language as its tag says it, as far as Android tells texts apart by it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Tag {
    language: String,
    script: String,
    region: String,
}

impl Tag {
    fn of(tag: &str) -> Self {
        let mut parts = tag.split(['-', '_']);
        let language = parts.next().unwrap_or("").to_ascii_lowercase();
        // The codes some languages had before are the ones many apps still name them by.
        let language = match language.as_str() {
            "iw" => "he",
            "in" => "id",
            "ji" => "yi",
            "tl" => "fil",
            other => other,
        };
        let (mut script, mut region) = (String::new(), String::new());
        // What follows a single letter is no part of the language.
        for part in parts.take_while(|part| part.len() > 1) {
            if part.len() == 4 && part.bytes().all(|b| b.is_ascii_alphabetic()) {
                script = part.to_ascii_lowercase();
            } else if (part.len() == 2 || part.len() == 3) && region.is_empty() {
                region = part.to_ascii_uppercase();
            }
        }
        if script.is_empty() {
            script = usual_script(language, &region).to_owned();
        }
        Self {
            language: language.to_owned(),
            script,
            region,
        }
    }

    /// Whether it is one of the languages that are made up to test an app with.
    fn is_test(&self) -> bool {
        matches!(self.region.as_str(), "XA" | "XB" | "XC")
    }

    /// Whether who reads `other` reads this.
    fn reads_as(&self, other: &Tag) -> bool {
        self.language == other.language
            && (self.script == other.script || self.script.is_empty() || other.script.is_empty())
    }

    /// The region whose words this one's are most like, "" for the language's own.
    fn parent(&self) -> &'static str {
        match (self.language.as_str(), self.region.as_str()) {
            ("es", "" | "ES" | "EA" | "IC" | "GQ" | "PH" | "419") => "",
            ("es", _) => "419",
            ("en", "001") => "",
            ("en", _) if !self.is_american_english() => "001",
            ("pt", "AO" | "CH" | "CV" | "FR" | "GQ" | "GW" | "LU" | "MO" | "MZ" | "ST" | "TL") => {
                "PT"
            }
            ("zh", "MO") => "HK",
            _ => "",
        }
    }

    fn is_american_english(&self) -> bool {
        const NEAR: [&str; 10] = ["", "US", "AS", "GU", "MH", "MP", "PH", "PR", "UM", "VI"];
        self.language == "en" && NEAR.contains(&self.region.as_str())
    }

    /// How far the text of `other` is from what a reader of this one is used to. `None` when the
    /// text of no language is nearer: that one is taken to be in American English.
    fn distance(&self, other: &Tag) -> Option<u8> {
        if self.region == other.region {
            return Some(0);
        }
        if self.is_american_english() {
            return other.is_american_english().then_some(1);
        }
        Some(match self.parent() {
            parent if other.region == parent => 1,
            parent if !parent.is_empty() && other.parent() == parent => 2,
            _ if other.region.is_empty() => 3,
            _ => 4,
        })
    }
}

/// The script of a language whose tag names none, for those that are written in several.
fn usual_script(language: &str, region: &str) -> &'static str {
    match (language, region) {
        ("zh", "TW" | "HK" | "MO") => "hant",
        ("zh", _) => "hans",
        ("sr", _) => "cyrl",
        ("az" | "bs" | "uz", _) => "latn",
        ("pa", "PK") => "arab",
        ("pa", _) => "guru",
        _ => "",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::apk_info::fixture;

    /// What the image's own tests have `app_list.py` write.
    const WRITTEN: &str = include_str!("../../../guest/image/testdata/apps.json");
    const CLOCK: &str = "com.example.clock";
    const FILES: &str = "com.example.files";

    fn list() -> Vec<u8> {
        let entries: [(&str, &[u8]); 2] = [
            ("apps.json", WRITTEN.as_bytes()),
            ("icons/com.example.clock.png", b"a picture"),
        ];
        fixture::archive(&entries, b"")
    }

    /// An image folder of this test's, with `list` and an `image.json` that names `sha256`.
    fn image(name: &str, list: &[u8], sha256: Option<&str>) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("dsa-image-apps-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(LIST_NAME), list).unwrap();
        let files = match sha256 {
            Some(sha256) => serde_json::json!({ LIST_NAME: { "sha256": sha256 } }),
            None => serde_json::json!({ "initrd.img": {} }),
        };
        let manifest = serde_json::json!({ "files": files }).to_string();
        std::fs::write(dir.join("image.json"), manifest).unwrap();
        dir
    }

    fn label(names: &[(&str, &str)], others: &[&str], languages: &[&str]) -> String {
        let of = |it: &[&str]| it.iter().map(|it| it.to_string()).collect::<Vec<_>>();
        let names = Names {
            package: CLOCK.into(),
            names: (names.iter())
                .map(|(tag, name)| (tag.to_string(), name.to_string()))
                .collect(),
            languages: of(others),
        };
        names.label(&of(languages)).unwrap().to_owned()
    }

    #[test]
    fn fr37_an_app_of_the_image_has_its_name_and_icon_before_android_runs() {
        let bytes = list();
        let sha256 = crate::hex::encode(&Sha256::digest(&bytes));
        let dir = image("read", &bytes, Some(&sha256));
        let mut list = ImageApps::of(&dir).unwrap().unwrap().open().unwrap();
        // As the guest is told its languages.
        let korean = ["ko-KR-u-fw-sun-hc-h12".to_owned(), "en-US".to_owned()];
        let clock = list.app(CLOCK, &korean).unwrap().unwrap();
        assert_eq!(clock.label, "시계");
        assert_eq!(clock.icon_png.as_deref(), Some(&b"a picture"[..]));
        let files = list.app(FILES, &korean).unwrap().unwrap();
        assert_eq!((&*files.label, files.icon_png), ("Files", None));
        assert_eq!(list.app("com.example.none", &korean), Ok(None));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn fr37_only_a_user_without_programs_has_all_of_them_made_ahead() {
        let bytes = list();
        let sha256 = crate::hex::encode(&Sha256::digest(&bytes));
        let dir = image("ahead", &bytes, Some(&sha256));
        let apps = ImageApps::of(&dir).unwrap().unwrap();
        let list = apps.to_make_ahead(true).unwrap().unwrap();
        assert_eq!(list.packages(), [CLOCK, FILES]);
        assert!(apps.to_make_ahead(false).unwrap().is_none());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn fr36_a_list_that_is_not_the_images_is_not_read() {
        let dir = image("changed", &list(), Some(&"0".repeat(64)));
        let why = ImageApps::of(&dir).unwrap().unwrap().open().err().unwrap();
        assert!(why.contains("not the file image.json names"), "{why}");
        std::fs::remove_dir_all(&dir).unwrap();
        // An image from before the list has none, which is no error.
        let dir = image("earlier", b"", None);
        assert_eq!(ImageApps::of(&dir), Ok(None));
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(AppList::read(b"no list".to_vec()).is_err());
    }

    #[test]
    fn fr37_the_name_is_in_the_language_android_will_show_the_app_in() {
        let names = [
            ("", "Clock"),
            ("en-GB", "Clock (GB)"),
            ("es", "Reloj"),
            ("es-US", "Reloj (US)"),
            ("iw", "שעון"),
            ("ko", "시계"),
            ("pt", "Relógio"),
            ("pt-PT", "Relógio (PT)"),
            ("sr", "Сат"),
            ("sr-Latn", "Sat"),
            ("zh-CN", "时钟"),
            ("zh-HK", "時鐘 (HK)"),
            ("zh-TW", "時鐘"),
            ("en-XA", "[Çļöçķ]"),
        ];
        for (languages, expected) in [
            (&["ko-KR"][..], "시계"),
            (&["en-US", "ko-KR"], "Clock"),
            (&["en-GB"], "Clock (GB)"),
            (&["en-AU"], "Clock (GB)"),
            (&["en-PH"], "Clock"),
            (&["es-ES"], "Reloj"),
            (&["es-MX"], "Reloj (US)"),
            (&["he-IL"], "שעון"),
            (&["pt-BR"], "Relógio"),
            (&["pt-AO"], "Relógio (PT)"),
            (&["sr-Latn-RS"], "Sat"),
            (&["sr-RS"], "Сат"),
            (&["zh-Hans-SG"], "时钟"),
            (&["zh-Hant-MO"], "時鐘 (HK)"),
            (&["zh-TW"], "時鐘"),
            // The second language counts when the app has nothing in the first.
            (&["de-DE", "ko-KR"], "시계"),
            (&["de-DE"], "Clock"),
            (&[], "Clock"),
        ] {
            assert_eq!(label(&names, &[], languages), expected, "{languages:?}");
        }
        // An app with other text in the first language stays with it, whatever its name is in.
        assert_eq!(label(&names, &["de"], &["de-DE", "ko-KR"]), "Clock");
    }
}
