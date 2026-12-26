//! Showing the user's Android's files in Explorer.
//!
//! Android's whole file tree is at [`LOCATION`] (`\\dsx\Android`), a file system the service
//! serves through WinFsp, which every program opens by path. It is the same path for every
//! user and every start: each request reaches the Android of the account that made it.
//!
//! Explorer's navigation pane keeps "Android" ([`register_in_navigation_pane`]): a folder
//! shortcut, as WSL's "Linux" is, whose target is that path. Opening the path does not start a
//! stopped Android, because whatever reaches it (Explorer itself, a search indexer) is not the
//! user asking for Android. The settings app's button runs `dsa files open`, which asks the
//! service for the path, starting Android when it is not running, and opens it. The installed
//! window host does the same with [`ANDROID_FILES_ARGUMENT`], which a "DSA Files" shortcut an
//! earlier version made and the user pinned still runs.
//!
//! Explorer opens the user's Documents when it is given a path that does not answer, so the
//! path is checked first ([`reachable`]), and a path that does not answer is an error the user
//! sees.

#[cfg(windows)]
pub use dsx_files::guest_view::host::LOCATION;

/// The argument that has the window host open Android's files in Explorer.
pub const ANDROID_FILES_ARGUMENT: &str = "--android-files";

/// Opens `path` in a new Explorer window.
#[cfg(windows)]
pub fn open_in_explorer(path: &str) -> Result<(), String> {
    let windows = std::env::var_os("SystemRoot")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::path::PathBuf::from(r"C:\Windows"));
    std::process::Command::new(windows.join("explorer.exe"))
        .arg(path)
        .spawn()
        .map(|_| ())
        .map_err(|e| format!("cannot open {path} in Explorer: {e}"))
}

/// Asks the service at `api` where the caller's Android files are, as a path Explorer opens,
/// which starts Android when it is not running.
#[cfg(windows)]
pub fn locate(api: &mut dyn dsa_transport::Connector) -> Result<String, String> {
    dsa_host_core::host_api::HostApiClient::connect(
        api,
        "dsa-app-window files",
        std::time::Duration::from_secs(5),
    )
    .map_err(|e| format!("the DSA service cannot be reached: {e}"))?
    .android_files()
    .map_err(|e| e.to_string())
}

/// The class ID of the "Android" entry in Explorer's navigation pane.
pub const NAVIGATION_CLSID: &str = "{6F1D4E2A-3B7C-4D85-9A1E-7C2B5D8F0A43}";

/// The name of the entry, as Explorer shows it.
pub const NAVIGATION_NAME: &str = "Android";

/// Where Explorer sorts the entry in its navigation pane: directly below WSL's "Linux", whose
/// installer gives it 119 (0x77). Entries with the same number sort by name, so one more keeps
/// this entry below it.
pub const NAVIGATION_SORT_ORDER: u32 = 0x78;

/// The value an earlier version kept beside the entry, with the user's key for a loopback
/// address that no longer exists: it is removed.
#[cfg(windows)]
const OLD_KEY_VALUE: &str = "DsaFilesKey";

/// The value of the entry that holds the DSA release that wrote it. A new release differs,
/// so the entry is written again and Explorer is told to read its icons again, once per
/// upgrade for each user. Explorer caches an icon by file and index: without this, the
/// Start menu would go on showing the settings app's earlier drawing (with a gear badge)
/// from `DsaSettings.exe,0`, whose index cannot move.
pub const VERSION_VALUE: &str = "DsaVersion";

/// The shell's folder shortcut object, which shows a folder (here a UNC path) as its own entry.
const FOLDER_SHORTCUT_CLSID: &str = "{0E5AAE11-A475-4c5b-AB00-C66DE400274E}";

/// The key of the entry in a user's classes.
pub fn navigation_key() -> String {
    format!("CLSID\\{NAVIGATION_CLSID}")
}

/// The registry values of the entry, as (subkey under the entry, value name, value), with
/// `icon` the program whose icon it shows and `target` the folder it opens. A `None` value
/// name is the key's default value. Numbers are DWORDs.
pub fn navigation_values(
    icon: &str,
    target: &str,
) -> Vec<(&'static str, Option<&'static str>, RegValue)> {
    use RegValue::{Dword, Text};
    vec![
        ("", None, Text(NAVIGATION_NAME.into())),
        // The name and tooltip in the user's display language, from the window host's
        // string table.
        (
            "",
            Some("LocalizedString"),
            Text(format!(
                "@{icon},-{}",
                dsa_exe_resources::shell::NAVIGATION_NAME
            )),
        ),
        (
            "",
            Some("InfoTip"),
            Text(format!(
                "@{icon},-{}",
                dsa_exe_resources::shell::NAVIGATION_TIP
            )),
        ),
        // Shown in the navigation pane, directly below WSL's "Linux".
        ("", Some("System.IsPinnedToNameSpaceTree"), Dword(1)),
        ("", Some("SortOrderIndex"), Dword(NAVIGATION_SORT_ORDER)),
        ("", Some(VERSION_VALUE), Text(crate::VERSION.into())),
        (
            "DefaultIcon",
            None,
            Text(format!(
                "{icon},-{}",
                dsa_exe_resources::FILES_ICON_GROUP_ID
            )),
        ),
        (
            "InProcServer32",
            None,
            Text(r"%SystemRoot%\system32\shell32.dll".into()),
        ),
        (
            "Instance",
            Some("CLSID"),
            Text(FOLDER_SHORTCUT_CLSID.into()),
        ),
        // A folder (0x10) that is read only to the shell's own checks (0x01): Explorer takes
        // the real rights from the server.
        ("Instance\\InitPropertyBag", Some("Attributes"), Dword(0x11)),
        (
            "Instance\\InitPropertyBag",
            Some("TargetFolderPath"),
            Text(target.into()),
        ),
        // A folder that can be browsed, has subfolders, and holds the file system's items.
        ("ShellFolder", Some("FolderValueFlags"), Dword(0x28)),
        ("ShellFolder", Some("Attributes"), Dword(0xF080_004D)),
    ]
}

/// A registry value of the entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RegValue {
    Text(String),
    Dword(u32),
}

/// Whether the entry a user already has is what [`navigation_values`] would write, by the
/// values that change between versions and between paths. `stored` reads a value by subkey and
/// name. An entry an earlier version wrote fails this, so it is written again: the user's entry
/// takes the place of the machine's, so the installer cannot correct it.
pub fn entry_is_current(
    icon: &str,
    target: &str,
    stored: impl Fn(&str, Option<&str>) -> Option<RegValue>,
) -> bool {
    navigation_values(icon, target)
        .into_iter()
        .filter(|(subkey, name, _)| {
            matches!(
                (*subkey, *name),
                ("Instance\\InitPropertyBag", Some("TargetFolderPath"))
                    | ("DefaultIcon", None)
                    | ("", Some("InfoTip"))
                    | ("", Some("SortOrderIndex"))
                    | ("", Some(VERSION_VALUE))
            )
        })
        .all(|(subkey, name, value)| stored(subkey, name).as_ref() == Some(&value))
}

#[cfg(windows)]
mod registry {
    use windows_sys::Win32::Foundation::ERROR_SUCCESS;
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegCreateKeyExW, RegGetValueW, RegSetValueExW, HKEY, KEY_READ, KEY_WRITE,
        REG_DWORD, REG_EXPAND_SZ, REG_OPTION_NON_VOLATILE, REG_SZ, RRF_RT_REG_DWORD, RRF_RT_REG_SZ,
    };

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(std::iter::once(0)).collect()
    }

    /// An open key, closed when dropped.
    pub struct Key(pub HKEY);

    impl Drop for Key {
        fn drop(&mut self) {
            // SAFETY: opened by create, closed once.
            unsafe { RegCloseKey(self.0) };
        }
    }

    pub fn create(root: HKEY, path: &str) -> Result<Key, String> {
        let path_w = wide(path);
        let mut key: HKEY = std::ptr::null_mut();
        // SAFETY: a NUL-terminated path and an out key.
        let code = unsafe {
            RegCreateKeyExW(
                root,
                path_w.as_ptr(),
                0,
                std::ptr::null(),
                REG_OPTION_NON_VOLATILE,
                KEY_READ | KEY_WRITE,
                std::ptr::null(),
                &mut key,
                std::ptr::null_mut(),
            )
        };
        if code != ERROR_SUCCESS {
            return Err(format!(
                "creating {path}: {}",
                std::io::Error::from_raw_os_error(code as i32)
            ));
        }
        Ok(Key(key))
    }

    pub fn text(root: HKEY, path: &str, name: &str) -> Option<String> {
        let (path_w, name_w) = (wide(path), wide(name));
        let mut buffer = [0u16; 512];
        let mut size = (buffer.len() * 2) as u32;
        // SAFETY: NUL-terminated names and a buffer of the size given.
        let code = unsafe {
            RegGetValueW(
                root,
                path_w.as_ptr(),
                name_w.as_ptr(),
                RRF_RT_REG_SZ,
                std::ptr::null_mut(),
                buffer.as_mut_ptr().cast(),
                &mut size,
            )
        };
        if code != ERROR_SUCCESS {
            return None;
        }
        let length = (size as usize / 2).saturating_sub(1).min(buffer.len());
        Some(String::from_utf16_lossy(&buffer[..length]))
    }

    pub fn dword(root: HKEY, path: &str, name: &str) -> Option<u32> {
        let (path_w, name_w) = (wide(path), wide(name));
        let mut number = 0u32;
        let mut size = 4u32;
        // SAFETY: NUL-terminated names and four bytes of space.
        let code = unsafe {
            RegGetValueW(
                root,
                path_w.as_ptr(),
                name_w.as_ptr(),
                RRF_RT_REG_DWORD,
                std::ptr::null_mut(),
                (&mut number as *mut u32).cast(),
                &mut size,
            )
        };
        (code == ERROR_SUCCESS).then_some(number)
    }

    /// Removes the value `name` of `key`; one that is not there is no error.
    pub fn remove(key: &Key, name: &str) -> Result<(), String> {
        let name_w = wide(name);
        // SAFETY: an open key and a NUL-terminated name.
        let code = unsafe {
            windows_sys::Win32::System::Registry::RegDeleteValueW(key.0, name_w.as_ptr())
        };
        if code != ERROR_SUCCESS && code != windows_sys::Win32::Foundation::ERROR_FILE_NOT_FOUND {
            return Err(format!(
                "removing {name}: {}",
                std::io::Error::from_raw_os_error(code as i32)
            ));
        }
        Ok(())
    }

    pub fn set(key: &Key, name: Option<&str>, value: &super::RegValue) -> Result<(), String> {
        let name_w = name.map(wide);
        let name_ptr = name_w.as_ref().map_or(std::ptr::null(), |n| n.as_ptr());
        let code = match value {
            super::RegValue::Text(text) => {
                let data = wide(text);
                let kind = if text.contains('%') {
                    REG_EXPAND_SZ
                } else {
                    REG_SZ
                };
                // SAFETY: an open key and data of the length given.
                unsafe {
                    RegSetValueExW(
                        key.0,
                        name_ptr,
                        0,
                        kind,
                        data.as_ptr().cast(),
                        (data.len() * 2) as u32,
                    )
                }
            }
            super::RegValue::Dword(number) => {
                // SAFETY: an open key and four bytes of data.
                unsafe {
                    RegSetValueExW(
                        key.0,
                        name_ptr,
                        0,
                        REG_DWORD,
                        (number as *const u32).cast(),
                        4,
                    )
                }
            }
        };
        if code != ERROR_SUCCESS {
            return Err(format!(
                "setting {}: {}",
                name.unwrap_or("(default)"),
                std::io::Error::from_raw_os_error(code as i32)
            ));
        }
        Ok(())
    }
}

/// Puts "Android" in the current user's Explorer navigation pane, pointing at [`LOCATION`], and
/// returns that path. The window manager does this each time it starts, which also corrects an
/// entry an earlier version wrote; [`ANDROID_FILES_ARGUMENT`] does it too.
#[cfg(windows)]
pub fn register_in_navigation_pane() -> Result<String, String> {
    use windows_sys::Win32::System::Registry::HKEY_CURRENT_USER;
    let base = format!("Software\\Classes\\{}", navigation_key());
    let target = LOCATION.to_string();
    let icon = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join("dsa-app-window.exe")))
        .map(|exe| exe.display().to_string())
        .unwrap_or_else(|| "dsa-app-window.exe".into());
    let unchanged = entry_is_current(&icon, &target, |subkey, name| {
        let path = if subkey.is_empty() {
            base.clone()
        } else {
            format!("{base}\\{subkey}")
        };
        let name = name.unwrap_or("");
        if name == "SortOrderIndex" {
            registry::dword(HKEY_CURRENT_USER, &path, name).map(RegValue::Dword)
        } else {
            registry::text(HKEY_CURRENT_USER, &path, name).map(RegValue::Text)
        }
    });
    if unchanged {
        return Ok(target);
    }
    let entry = registry::create(HKEY_CURRENT_USER, &base)?;
    registry::remove(&entry, OLD_KEY_VALUE)?;
    for (subkey, name, value) in navigation_values(&icon, &target) {
        if subkey.is_empty() {
            registry::set(&entry, name, &value)?;
        } else {
            let sub = registry::create(HKEY_CURRENT_USER, &format!("{base}\\{subkey}"))?;
            registry::set(&sub, name, &value)?;
        }
    }
    // Explorer reads its namespace again, and its icons: after an upgrade, the new drawings.
    // SAFETY: an event with no items.
    unsafe {
        windows_sys::Win32::UI::Shell::SHChangeNotify(
            windows_sys::Win32::UI::Shell::SHCNE_ASSOCCHANGED as i32,
            windows_sys::Win32::UI::Shell::SHCNF_IDLIST,
            std::ptr::null(),
            std::ptr::null(),
        )
    };
    Ok(target)
}

/// Whether `path` answers in time: an Explorer window opened on a path that does not answer
/// shows the user's Documents instead.
pub fn reachable(path: &str, wait: std::time::Duration) -> Result<(), String> {
    let (done, answer) = std::sync::mpsc::channel();
    let owned = path.to_string();
    std::thread::spawn(move || {
        let _ = done.send(std::fs::read_dir(&owned).map(|_| ()));
    });
    match answer.recv_timeout(wait) {
        Ok(Ok(())) => Ok(()),
        Ok(Err(error)) => Err(format!("{path} cannot be opened: {error}")),
        Err(_) => Err(format!(
            "{path} did not answer within {} seconds",
            wait.as_secs()
        )),
    }
}

/// What `dsa files winfsp` says: whether WinFsp, which shows Android's files at [`LOCATION`], is
/// installed, and where WinFsp's own package is beside DSA when it is not.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WinFsp {
    pub installed: bool,
    /// WinFsp's official package, which the installer leaves beside DSA's programs.
    pub package: Option<std::path::PathBuf>,
}

/// The name WinFsp's package has in DSA's program folder.
pub const WINFSP_PACKAGE: &str = "winfsp.msi";

/// Whether WinFsp is installed, and where its package is.
#[cfg(windows)]
pub fn winfsp() -> WinFsp {
    let package = crate::portable::install_folder()
        .map(|folder| folder.join(WINFSP_PACKAGE))
        .filter(|path| path.is_file());
    WinFsp {
        installed: dsx_files::winfsp::installed(),
        package,
    }
}

/// Installs WinFsp from its package beside DSA, without its windows, and waits until it is
/// done. It needs an administrator. The service shows Android's files as soon as it is
/// installed, since Windows tells it so.
#[cfg(windows)]
pub fn install_winfsp() -> Result<(), String> {
    let found = winfsp();
    if found.installed {
        return Ok(());
    }
    let package = found
        .package
        .ok_or("WinFsp's package is not beside DSA's programs; install DSA again with setup.exe")?;
    let system = std::env::var_os("SystemRoot")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::path::PathBuf::from(r"C:\Windows"));
    let status = std::process::Command::new(system.join("System32").join("msiexec.exe"))
        .arg("/i")
        .arg(&package)
        .args(["/qn", "/norestart"])
        .status()
        .map_err(|e| format!("msiexec cannot be started: {e}"))?;
    // 3010: installed, and Windows asks for a restart, which WinFsp does not need to work.
    match status.code() {
        Some(0 | 3010) => Ok(()),
        code => Err(format!(
            "WinFsp's package {} did not install (msiexec ended with {code:?})",
            package.display()
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fr29_android_shows_in_the_navigation_pane_at_the_guest_file_view() {
        // The file view is served on Windows only; the entry for it is the same text everywhere.
        let door = r"\\dsx\Android".to_string();
        #[cfg(windows)]
        assert_eq!(LOCATION, door);
        let values = navigation_values(r"C:\Program Files\DSA\dsa-app-window.exe", &door);
        let value = |subkey: &str, name: Option<&str>| {
            values
                .iter()
                .find(|(s, n, _)| *s == subkey && *n == name)
                .map(|(_, _, v)| v.clone())
        };
        assert_eq!(value("", None), Some(RegValue::Text("Android".into())));
        assert_eq!(
            value("", Some("InfoTip")),
            Some(RegValue::Text(
                r"@C:\Program Files\DSA\dsa-app-window.exe,-108".into()
            ))
        );
        assert_eq!(
            value("", Some("LocalizedString")),
            Some(RegValue::Text(
                r"@C:\Program Files\DSA\dsa-app-window.exe,-107".into()
            ))
        );
        assert_eq!(
            value("", Some("System.IsPinnedToNameSpaceTree")),
            Some(RegValue::Dword(1))
        );
        assert_eq!(
            value("Instance\\InitPropertyBag", Some("TargetFolderPath")),
            Some(RegValue::Text(door))
        );
        assert_eq!(
            value("Instance", Some("CLSID")),
            Some(RegValue::Text(FOLDER_SHORTCUT_CLSID.into()))
        );
        assert_eq!(
            value("DefaultIcon", None),
            Some(RegValue::Text(
                r"C:\Program Files\DSA\dsa-app-window.exe,-3".into()
            ))
        );
    }

    #[test]
    fn fr29_android_sorts_directly_below_wsls_linux() {
        // The value WSL's installer gives "Linux", and the number the pane sorts by.
        const LINUX_SORT_ORDER: u32 = 0x77;
        assert_eq!(NAVIGATION_SORT_ORDER, LINUX_SORT_ORDER + 1);
        let values = navigation_values("icon.exe", "target");
        let order = values
            .iter()
            .find(|(s, n, _)| s.is_empty() && *n == Some("SortOrderIndex"))
            .map(|(_, _, v)| v.clone());
        assert_eq!(order, Some(RegValue::Dword(NAVIGATION_SORT_ORDER)));
    }

    #[test]
    fn fr29_an_entry_an_earlier_version_wrote_is_written_again() {
        let values = navigation_values("icon.exe", "target");
        let current = |order: Option<u32>| {
            entry_is_current("icon.exe", "target", |subkey, name| {
                if name == Some("SortOrderIndex") {
                    return order.map(RegValue::Dword);
                }
                values
                    .iter()
                    .find(|(s, n, _)| *s == subkey && *n == name)
                    .map(|(_, _, v)| v.clone())
            })
        };
        assert!(current(Some(NAVIGATION_SORT_ORDER)));
        assert!(!current(Some(0x42)));
        assert!(!current(None));
    }

    #[test]
    fn fr17_an_upgrade_makes_explorer_read_the_icons_without_a_badge_again() {
        // The settings app's icon lost its gear badge, but its index in DsaSettings.exe is
        // still 0, which Explorer has cached. An entry written by another release is written
        // again, and writing it tells Explorer to read its icons again.
        let values = navigation_values("icon.exe", "target");
        let current = |version: Option<&str>| {
            entry_is_current("icon.exe", "target", |subkey, name| {
                if name == Some(VERSION_VALUE) {
                    return version.map(|v| RegValue::Text(v.into()));
                }
                values
                    .iter()
                    .find(|(s, n, _)| *s == subkey && *n == name)
                    .map(|(_, _, v)| v.clone())
            })
        };
        assert!(current(Some(crate::VERSION)));
        assert!(!current(Some("0.0.0-earlier")));
        assert!(!current(None));
    }

    #[test]
    fn fr29_a_path_that_does_not_answer_is_an_error_not_another_folder() {
        let missing = std::env::temp_dir().join("dsa-no-such-folder-for-android-files");
        let error = reachable(
            &missing.display().to_string(),
            std::time::Duration::from_secs(5),
        )
        .unwrap_err();
        assert!(error.contains("cannot be opened"), "{error}");
    }
}
