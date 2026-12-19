//! "Android" in Explorer's navigation pane, read from the installer's source: the machine's
//! entry must be the one the window manager writes for each user, in the desktop namespace,
//! and point at the file view the service serves Android's files at.
#![cfg(windows)]

use dsa_host_windows::android_files::{NAVIGATION_CLSID, NAVIGATION_NAME, NAVIGATION_SORT_ORDER};

const INSTALLER: &str = include_str!("../installer/dsa.wxs");

/// Whether a line holding `first` is followed by one holding `second`.
fn follows(first: &str, second: &str) -> bool {
    let lines: Vec<&str> = INSTALLER.lines().collect();
    lines
        .windows(2)
        .any(|pair| pair[0].contains(first) && pair[1].contains(second))
}

#[test]
fn fr29_the_installer_puts_android_in_explorers_navigation_pane() {
    let class = format!(r"SOFTWARE\Classes\CLSID\{NAVIGATION_CLSID}");
    assert!(
        follows(
            &format!(r#"Key="{class}""#),
            &format!(r#"Type="string" Value="{NAVIGATION_NAME}""#)
        ),
        "the installer does not name the entry {NAVIGATION_NAME}"
    );
    assert!(
        INSTALLER.contains(&format!(r"Explorer\Desktop\NameSpace\{NAVIGATION_CLSID}")),
        "the entry is not in the desktop namespace, which the navigation pane shows"
    );
    assert!(
        INSTALLER.contains(r#"Name="System.IsPinnedToNameSpaceTree" Type="integer" Value="1""#),
        "the entry is not pinned to the navigation pane"
    );
    assert!(
        INSTALLER.contains(&format!(
            r#"Name="TargetFolderPath" Type="string" Value="{}""#,
            dsa_host_windows::android_files::LOCATION
        )),
        "the machine's entry does not open Android's files"
    );
    assert!(
        follows(
            r"HideDesktopIcons\NewStartPanel",
            &format!(r#"Name="{NAVIGATION_CLSID}""#)
        ),
        "the entry would show on the desktop too"
    );
}

#[test]
fn fr29_the_machines_entry_sorts_where_each_users_does() {
    assert!(
        INSTALLER.contains(&format!(
            r#"Name="SortOrderIndex" Type="integer" Value="{NAVIGATION_SORT_ORDER}""#
        )),
        "the machine's entry and each user's entry sort to different places"
    );
}

#[test]
fn fr29_dsa_files_has_no_start_menu_shortcut_and_an_old_one_is_removed() {
    assert!(
        !INSTALLER.contains(r#"Name="DSA Files""#),
        "a Start menu shortcut would let Windows search find DSA Files"
    );
    assert!(
        INSTALLER.contains(r#"Name="DSA Files.lnk""#),
        "the shortcut an earlier version made would stay after an upgrade"
    );
}

#[test]
fn fr29_setup_installs_the_pinned_winfsp_and_never_removes_it() {
    const BUNDLE: &str = include_str!("../installer/bundle.wxs");
    const BUILD: &str = include_str!("../installer/build.ps1");
    const PIN: &str = include_str!("../installer/winfsp.json");
    // The pin names WinFsp's own release, with the hash the build checks it against.
    assert!(PIN.contains(r#""url": "https://github.com/winfsp/winfsp/releases/download/"#));
    let hash = PIN
        .lines()
        .find_map(|line| line.trim().strip_prefix(r#""sha256": ""#))
        .and_then(|rest| rest.strip_suffix('"'))
        .expect("winfsp.json pins no SHA-256");
    assert_eq!(hash.len(), 64);
    assert!(hash
        .chars()
        .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()));
    assert!(BUILD.contains("Get-FileHash -Algorithm SHA256 $winfspMsi"));
    assert!(BUILD.contains("$winfspHash -ne $winfspPin.sha256"));
    // It goes before DSA's own package, stays when DSA is removed, and an installed WinFsp of
    // that version or newer is kept as it is.
    let winfsp = BUNDLE
        .find(r#"<MsiPackage Id="WinFsp""#)
        .expect("setup.exe does not install WinFsp");
    let dsa = BUNDLE.find(r#"<MsiPackage Id="DsaPackage""#).unwrap();
    assert!(winfsp < dsa);
    let package = &BUNDLE[winfsp..dsa];
    assert!(package.contains(r#"Permanent="yes""#));
    assert!(package.contains("NOT WinFspDllVersion OR WinFspDllVersion &lt; v$(WinFspVersion)"));
    // The same package stays beside DSA's programs, where `dsa files install-winfsp` finds it on
    // a computer that has no WinFsp.
    assert!(INSTALLER.contains(&format!(
        r#"<File Id="WinFspPackage" Name="{}" Source="$(WinFspMsi)""#,
        dsa_host_windows::android_files::WINFSP_PACKAGE
    )));
    assert!(BUILD.contains(r#"$defines += @("-d", "WinFspMsi=$winfspMsi")"#));
}
