//! The program list a subsystem follows to update itself: how its versions compare, which
//! release channel each version belongs to, and which list a computer on each channel takes.

use std::collections::HashMap;
use std::io::Write;

use dsx_api::update::download::{download_checked, DownloadFailure, Expected, Fetch};
use dsx_api::update::parse_key;
use dsx_api::update::program::{
    self, ProgramDecision, ProgramError, ProgramManifest, ReleaseChannel, SetupFile, Version,
    FORMAT,
};
use dsx_api::update::program_lists::{ListProblem, ProgramLists};
use ed25519_dalek::{Signer, SigningKey, VerifyingKey};
use sha2::{Digest, Sha256};

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

const SETUP_URL: &str = "mem://v0.1.1/setup-0.1.1.exe";

fn project_key() -> SigningKey {
    SigningKey::from_bytes(&[5; 32])
}

fn trusted() -> Vec<VerifyingKey> {
    vec![parse_key(&hex(project_key().verifying_key().as_bytes())).unwrap()]
}

fn list_of(version: &str, setup: &[u8]) -> ProgramManifest {
    ProgramManifest {
        format: FORMAT,
        version: version.into(),
        setup: SetupFile {
            url: SETUP_URL.into(),
            size: setup.len() as u64,
            sha256: hex(&Sha256::digest(setup)),
        },
    }
}

fn program_list(version: &str) -> ProgramManifest {
    ProgramManifest {
        format: program::FORMAT,
        version: version.into(),
        setup: SetupFile {
            url: format!("https://example.invalid/setup-{version}.exe"),
            size: 1,
            sha256: hex(&Sha256::digest(version.as_bytes())),
        },
    }
}

#[test]
fn fr15_versions_compare_as_numbers_and_anything_else_is_refused() {
    let v = |text| Version::parse(text).unwrap();
    assert!(v("0.1.10") > v("0.1.9"));
    assert!(v("1.0") > v("0.99.99"));
    assert_eq!(v("0.1"), v("0.1.0"));
    for bad in [
        "",
        "0.1.",
        ".1",
        "0.1.0-rc1",
        "v0.1",
        "0..1",
        "../0.1",
        "-dev.1",
        "0.1.0-dev.",
        "0.1.0-dev.x",
        "0.1.0-dev.1-dev.2",
    ] {
        let why = Version::parse(bad).unwrap_err();
        assert!(why.contains("dot-separated numbers"), "{bad:?}: {why}");
    }
}

#[test]
fn fr15_program_versions_order_development_builds_below_their_release() {
    let v = |text: &str| Version::parse(text).unwrap();
    let ordered = [
        "1.0.0",
        "1.0.1-dev.4",
        "1.0.1-dev.5",
        "1.0.1",
        "1.0.2",
        "1.1.0",
    ];
    for pair in ordered.windows(2) {
        assert!(
            v(pair[0]) < v(pair[1]),
            "{} is not before {}",
            pair[0],
            pair[1]
        );
    }
    // A pre-release stays below the next stable release.
    assert!(v("1.0.99") < v("1.1.0"));
    assert!(v("1.1.0-dev.9") < v("1.1.0"));

    assert!(v("1.0.0").fits_stable_channel());
    assert!(v("1.1.0").fits_stable_channel());
    assert!(v("2.0.0").fits_stable_channel());
    assert!(!v("1.0.1").fits_stable_channel());
    assert!(!v("1.1.0-dev.3").fits_stable_channel());
    // Versions below 1.0 were all pre-releases, numbered before the rule.
    assert!(v("0.2.3").fits_stable_channel());
}

#[test]
fn fr15_the_stable_program_list_names_stable_versions_only() {
    let version = |chosen: Option<(ReleaseChannel, &ProgramManifest)>| {
        chosen.map(|(channel, list)| (channel, list.version.clone()))
    };
    // A stable list naming a pre-release or a development build is not followed.
    for wrong in ["1.0.1", "1.1.0-dev.3"] {
        let stable = program_list(wrong);
        assert_eq!(
            version(program::choose(ReleaseChannel::Stable, Some(&stable), None)),
            None,
            "{wrong}"
        );
    }
    let stable = program_list("1.1.0");
    assert_eq!(
        version(program::choose(ReleaseChannel::Stable, Some(&stable), None)),
        Some((ReleaseChannel::Stable, "1.1.0".to_string()))
    );
    // The pre-release channel takes the higher of the two.
    let stable = program_list("1.0.0");
    let prerelease = program_list("1.0.2");
    assert_eq!(
        version(program::choose(
            ReleaseChannel::Prerelease,
            Some(&stable),
            Some(&prerelease)
        )),
        Some((ReleaseChannel::Prerelease, "1.0.2".to_string()))
    );
}

#[test]
fn fr15_channels_are_named_stable_and_prerelease_and_below_1_0_every_release_is_a_prerelease() {
    for channel in [ReleaseChannel::Stable, ReleaseChannel::Prerelease] {
        assert_eq!(ReleaseChannel::parse(channel.as_str()).unwrap(), channel);
    }
    assert_eq!(
        ReleaseChannel::parse("Pre-release").unwrap(),
        ReleaseChannel::Prerelease
    );
    assert!(ReleaseChannel::parse("beta").is_err());
    assert_eq!(
        ReleaseChannel::of_version("0.1.9"),
        ReleaseChannel::Prerelease
    );
    assert_eq!(
        ReleaseChannel::of_version("0.99.99"),
        ReleaseChannel::Prerelease
    );
    assert_eq!(ReleaseChannel::of_version("1.0.0"), ReleaseChannel::Stable);
    assert_eq!(ReleaseChannel::of_version("1.2"), ReleaseChannel::Stable);
}

#[test]
fn fr15_the_stable_channel_reads_the_stable_list_alone_and_the_prerelease_channel_the_higher() {
    let stable = list_of("0.3.0", b"s");
    let prerelease = list_of("0.4.0", b"p");
    fn pick(
        channel: ReleaseChannel,
        stable: Option<&ProgramManifest>,
        prerelease: Option<&ProgramManifest>,
    ) -> Option<(ReleaseChannel, String)> {
        program::choose(channel, stable, prerelease)
            .map(|(from, list)| (from, list.version.clone()))
    }
    assert_eq!(
        pick(ReleaseChannel::Stable, Some(&stable), Some(&prerelease)),
        Some((ReleaseChannel::Stable, "0.3.0".to_string()))
    );
    assert_eq!(pick(ReleaseChannel::Stable, None, Some(&prerelease)), None);
    assert_eq!(
        pick(ReleaseChannel::Prerelease, Some(&stable), Some(&prerelease)),
        Some((ReleaseChannel::Prerelease, "0.4.0".to_string()))
    );
    let newer_stable = list_of("0.5.0", b"s");
    assert_eq!(
        pick(
            ReleaseChannel::Prerelease,
            Some(&newer_stable),
            Some(&prerelease)
        ),
        Some((ReleaseChannel::Stable, "0.5.0".to_string()))
    );
    let same = list_of("0.4.0", b"s");
    assert_eq!(
        pick(ReleaseChannel::Prerelease, Some(&same), Some(&prerelease)),
        Some((ReleaseChannel::Stable, "0.4.0".to_string())),
        "the same version from both lists counts as stable"
    );
    assert_eq!(
        pick(ReleaseChannel::Prerelease, None, Some(&prerelease)),
        Some((ReleaseChannel::Prerelease, "0.4.0".to_string()))
    );
}

#[test]
fn fr15_a_development_build_is_newer_than_the_last_release_and_older_than_the_next() {
    let v = |text| Version::parse(text).unwrap();
    assert!(v("0.2.4-dev.7").is_development());
    assert!(!v("0.2.4").is_development());
    assert!(v("0.2.4-dev.7") > v("0.2.3"));
    assert!(v("0.2.4-dev.7") > v("0.2.4-dev.6"));
    assert!(v("0.2.4-dev.7") < v("0.2.4"));
    assert!(v("0.2.4-dev.7") < v("0.2.4.1"));
    assert_eq!(v("0.2.4-dev.7"), v("0.2.4.0-dev.7"));
    assert_eq!(v("0.2.4-dev.7").to_string(), "0.2.4-dev.7");
    // A development build never takes the release it leads up to for an older version, and
    // never moves down to the release before it.
    let decide = |running: &str, offered: &str| {
        program::decide("DSX", running, &list_of(offered, b"setup")).unwrap()
    };
    assert!(matches!(
        decide("0.2.4-dev.7", "0.2.4"),
        ProgramDecision::Install(_)
    ));
    assert!(matches!(
        decide("0.2.4-dev.7", "0.2.3"),
        ProgramDecision::NotNewer(_)
    ));
    // A pre-release below 1.0, like every other version below 1.0.
    assert_eq!(
        ReleaseChannel::of_version("0.2.4-dev.7"),
        ReleaseChannel::Prerelease
    );
}

#[test]
fn fr15_an_unsigned_or_wrongly_signed_program_list_is_refused() {
    let list = list_of("0.1.1", b"setup");
    let bytes = serde_json::to_vec(&list).unwrap();
    let other = SigningKey::from_bytes(&[8; 32]);
    let wrong = hex(&other.sign(&bytes).to_bytes());
    for signature in [String::new(), "00".repeat(64), wrong] {
        let error = program::verify("DSX", &bytes, &signature, &trusted()).unwrap_err();
        assert!(matches!(error, ProgramError::BadSignature(_)), "{error:?}");
        assert!(
            error.text("DSX").contains("not signed by the project"),
            "{error:?}"
        );
    }
    let good = hex(&project_key().sign(&bytes).to_bytes());
    let mut tampered = bytes.clone();
    tampered[3] ^= 1;
    assert!(matches!(
        program::verify("DSX", &tampered, &good, &trusted()),
        Err(ProgramError::BadSignature(_))
    ));
    assert_eq!(
        program::verify("DSX", &bytes, &good, &trusted()).unwrap(),
        list
    );
}

#[test]
fn fr15_a_list_of_an_unknown_format_or_with_a_bad_version_or_hash_is_refused() {
    let mut newer = list_of("0.1.1", b"x");
    newer.format = 2;
    let mut bad_version = list_of("0.1.1", b"x");
    bad_version.version = "0.1.1;rm".into();
    let mut bad_hash = list_of("0.1.1", b"x");
    bad_hash.setup.sha256 = "abc".into();
    for list in [newer, bad_version, bad_hash] {
        let bytes = serde_json::to_vec(&list).unwrap();
        let signature = hex(&project_key().sign(&bytes).to_bytes());
        let result = program::verify("DSX", &bytes, &signature, &trusted());
        assert!(
            matches!(result, Err(ProgramError::BadList(_))),
            "{result:?}"
        );
    }
    let unknown_key = br#"{"format":1,"version":"0.1.1","setup":{"url":"u","size":1,
        "sha256":"00000000000000000000000000000000000000000000000000000000000000000"},"x":1}"#;
    let signature = hex(&project_key().sign(unknown_key).to_bytes());
    assert!(program::verify("DSX", unknown_key, &signature, &trusted()).is_err());
}

#[test]
fn fr15_an_equal_or_lower_version_is_never_installed_and_says_why() {
    let list = list_of("0.1.1", b"setup");
    match program::decide("DSX", "0.1.1", &list).unwrap() {
        ProgramDecision::NotNewer(why) => assert!(why.contains("the version installed"), "{why}"),
        other => panic!("{other:?}"),
    }
    match program::decide("DSX", "0.1.10", &list).unwrap() {
        ProgramDecision::NotNewer(why) => {
            assert!(why.contains("older than the installed 0.1.10"), "{why}")
        }
        other => panic!("{other:?}"),
    }
    assert!(matches!(
        program::decide("DSX", "0.1.0", &list).unwrap(),
        ProgramDecision::Install(_)
    ));
    let why = program::decide("DSX", "dev-build", &list).unwrap_err();
    assert!(why.text("DSX").contains("cannot be compared"), "{why:?}");
}

/// A server that has these files.
#[derive(Default)]
struct Server(HashMap<String, Vec<u8>>);

impl Server {
    /// Puts the list of `version` at `url`, signed with `key`.
    fn publish(&mut self, url: &str, version: &str, key: &SigningKey) {
        let list = serde_json::to_vec(&program_list(version)).unwrap();
        let signature = hex(&key.sign(&list).to_bytes());
        self.0.insert(format!("{url}.sig"), signature.into_bytes());
        self.0.insert(url.into(), list);
    }
}

impl Fetch for Server {
    fn fetch(&self, url: &str, out: &mut dyn Write) -> Result<u64, String> {
        let body = self.0.get(url).ok_or("404")?;
        out.write_all(body).map_err(|e| e.to_string())?;
        Ok(body.len() as u64)
    }
}

const STABLE: &str = "https://example.invalid/program-stable.json";
const PRERELEASE: &str = "https://example.invalid/program-prerelease.json";

#[test]
fn fr15_the_newest_program_comes_from_the_signed_lists_of_the_channel() {
    let key = project_key();
    let keys = trusted();
    let lists = ProgramLists {
        product: "DSX",
        stable: Some(STABLE),
        prerelease: Some(PRERELEASE),
        keys: &keys,
    };
    let mut server = Server::default();
    server.publish(STABLE, "1.0.0", &key);
    server.publish(PRERELEASE, "1.0.2", &key);
    let newest = |server: &Server, channel| {
        let mut unread = Vec::new();
        let found = lists.newest(channel, server, &mut |list, _, problem| {
            assert!(matches!(problem, ListProblem::Refused(_)), "{problem:?}");
            unread.push(list);
        });
        (found.map(|(_, list)| list.version), unread)
    };
    let (found, unread) = newest(&server, ReleaseChannel::Stable);
    assert_eq!((found.unwrap().as_str(), unread.len()), ("1.0.0", 0));
    let (found, _) = newest(&server, ReleaseChannel::Prerelease);
    assert_eq!(found.unwrap(), "1.0.2");

    // A list somebody else signed is told and not followed.
    server.publish(PRERELEASE, "9.0.0", &SigningKey::from_bytes(&[8; 32]));
    let (found, unread) = newest(&server, ReleaseChannel::Prerelease);
    assert_eq!((found.unwrap().as_str(), unread.len()), ("1.0.0", 1));
    server.publish(STABLE, "9.0.0", &SigningKey::from_bytes(&[8; 32]));
    let (found, _) = newest(&server, ReleaseChannel::Prerelease);
    assert!(
        matches!(found, Err(ProgramError::BadSignature(_))),
        "{found:?}"
    );
}

#[test]
fn fr15_a_file_is_taken_only_as_the_list_describes_it() {
    let path = std::env::temp_dir().join(format!("dsx-download-{}", std::process::id()));
    let mut server = Server::default();
    server.0.insert(SETUP_URL.into(), b"setup".to_vec());
    let take = |size, sha256: &str| {
        let expected = Expected {
            name: "setup.exe",
            url: SETUP_URL,
            size,
            sha256,
            list: "program list",
        };
        download_checked(&expected, &path, &server, &mut |_| {})
    };
    let sum = hex(&Sha256::digest(b"setup"));
    assert_eq!(take(5, &sum), Ok(()));
    assert_eq!(std::fs::read(&path).unwrap(), b"setup");
    for (size, sum) in [
        (4, sum.as_str()),
        (6, sum.as_str()),
        (5, &hex(&Sha256::digest(b"other"))),
        (5, "no sum"),
    ] {
        let taken = take(size, sum);
        assert!(matches!(taken, Err(DownloadFailure::Download(_))));
    }
    std::fs::remove_file(&path).unwrap();
}

#[test]
fn fr15_a_setup_files_name_is_a_name_alone() {
    let named = |url: &str| {
        let mut setup = program_list("1.0.0").setup;
        setup.url = url.into();
        setup.file_name().map(str::to_owned)
    };
    let name = named("https://example.invalid/v1/setup-1.0.0-x64.exe");
    assert_eq!(name.as_deref(), Some("setup-1.0.0-x64.exe"));
    let package = "desktop-subsystem_1.0.0~dev.16_amd64.deb";
    let name = named(&format!("https://example.invalid/v1/{package}"));
    assert_eq!(name.as_deref(), Some(package));
    for url in [
        "https://example.invalid/",
        "https://example.invalid/..",
        "x/a b",
        "x/a:b",
        "x/~",
        "x/~a",
    ] {
        assert_eq!(named(url), None, "{url}");
    }
}

#[test]
fn fr15_why_an_update_failed_is_said_with_the_name_the_subsystem_gives() {
    let why = || "why".to_string();
    for (error, text) in [
        (
            ProgramError::Off(why()),
            "DSX does not update itself here: why",
        ),
        (
            ProgramError::BadSignature(why()),
            "the program list is not signed by the project: why",
        ),
        (
            ProgramError::BadList(why()),
            "the program list is not usable: why",
        ),
        (ProgramError::Refused(why()), "DSX was not updated: why"),
        (
            ProgramError::Download(why()),
            "downloading the new version of DSX failed: why",
        ),
        (ProgramError::Store(why()), "the program update folder: why"),
        (ProgramError::Install(why()), "starting setup failed: why"),
    ] {
        assert_eq!(error.text("DSX"), text);
    }
}
