//! The program list a subsystem follows to update itself: how its versions compare, which
//! release channel each version belongs to, and which list a computer on each channel takes.

use dsx_api::update::program::{self, ProgramManifest, ReleaseChannel, SetupFile, Version, FORMAT};
use sha2::{Digest, Sha256};

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

const SETUP_URL: &str = "mem://v0.1.1/setup-0.1.1.exe";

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
