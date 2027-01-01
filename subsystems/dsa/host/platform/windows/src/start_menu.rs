//! The Start menu entries of the apps installed in the user's Android.
//!
//! Each app a launcher lists in Android gets a shortcut in the user's Start menu, so Windows
//! search finds it by name and the Start menu lists it. The shortcut runs the app's own window
//! program (see [`crate::app_programs`]), named and drawn as the app, with `--package <package>`,
//! and the program asks for the app to be started, starting Android first if it is not running.
//!
//! The shortcuts go straight into the user's `Programs` folder rather than a folder of their
//! own. Windows search finds a shortcut in a subfolder just as well, but the Start menu's list
//! of all apps then shows them inside one folder, apart from every other app; directly in
//! `Programs` an Android app sits among the Windows apps under its own name, as it would on a
//! phone. A name another program's shortcut already has gets the package after it, so nothing
//! of anyone else's is replaced.
//!
//! Each shortcut carries the app's own AppUserModelID ([`app_user_model_id`]), which the app's
//! window program also takes for itself, so the taskbar groups the app's windows on one button
//! with the app's icon, and pinning that button pins the shortcut.
//!
//! The window manager keeps the shortcuts in step with the apps whenever Android says which it
//! has. It records the shortcuts it made in a note (`start-menu.json` in
//! `%LOCALAPPDATA%\DSA`) and only ever changes or removes those: a shortcut it did not make is
//! never touched. The one exception is a taskbar pin, Windows' copy of an app's shortcut,
//! which keeps the app's AppUserModelID: when it runs another program in the app's folder (one
//! of the app's older names), it is pointed at the app's program.
//!
//! An app's program is named after the app, so a renamed app gets a program of its new name.
//! Its Start menu shortcut, desktop shortcuts and taskbar pins are pointed at the new program
//! in the same step, before the program of the old name is removed ([`follow_program`]).

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::mpsc::Receiver;
use std::sync::Arc;

use dsa_host_core::compositor::window_hosts::is_valid_package;
use dsa_host_core::tasks::AppInfo;
use serde::{Deserialize, Serialize};

use crate::app_programs::names::program_name;
use crate::app_programs::window::WindowPrograms;
use crate::app_window::PACKAGE_ARGUMENT;
use crate::compositor::log::{note, CompositorLogger};

/// The longest AppUserModelID Windows takes, in characters.
const MAX_APP_ID: usize = 128;

/// What every app's AppUserModelID starts with. Microsoft asks for IDs of the form
/// `CompanyName.ProductName.SubProduct`, so another vendor's IDs never collide with these:
/// the company is thisisthepy, the product DSA, and the sub-product the app's package.
pub const APP_ID_PREFIX: &str = "Thisisthepy.DSA.";

/// What earlier versions started each app's AppUserModelID with. Their registry keys are
/// removed on upgrade and uninstall.
pub const OLD_APP_ID_PREFIX: &str = "DSA.";

/// DSA's own AppUserModelID, which its own toasts (the news about updates) are shown under, so
/// Windows names them DSA rather than an Android app. No package is one word, so no app's ID
/// is this one; it starts with [`APP_ID_PREFIX`], so uninstalling removes its key with the
/// apps' keys.
pub const DSA_APP_ID: &str = "Thisisthepy.DSA.Notices";

/// The AppUserModelID of `package`'s windows and Start menu shortcut. Every app has its own,
/// so the taskbar never groups two apps together.
pub fn app_user_model_id(package: &str) -> String {
    format!("{APP_ID_PREFIX}{package}")
        .chars()
        .take(MAX_APP_ID)
        .collect()
}

/// The folder of the user's Start menu programs: `%APPDATA%\Microsoft\Windows\Start
/// Menu\Programs`, or in portable mode the portable folder's `apps`, which takes its place.
pub fn default_programs_dir() -> Option<PathBuf> {
    crate::paths::app_shortcuts_folder().or_else(crate::paths::start_menu_programs)
}

/// The note of the shortcuts the window manager made: `%LOCALAPPDATA%\DSA\start-menu.json`.
pub fn default_note() -> Option<PathBuf> {
    crate::paths::UserRoot::current().map(|root| root.start_menu_note())
}

/// The note's file name.
pub const NOTE_NAME: &str = "start-menu.json";

/// What a shortcut holds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Shortcut {
    /// The program it runs.
    pub target: PathBuf,
    pub arguments: String,
    /// The file the icon comes from and the icon's index in it.
    pub icon: (PathBuf, i32),
    /// The folder the program starts in.
    pub working_dir: PathBuf,
    /// The tooltip the Start menu shows.
    pub description: String,
    /// `System.AppUserModel.ID`.
    pub app_user_model_id: String,
}

/// One app's Start menu entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MenuEntry {
    pub package: String,
    /// The app's name, which the shortcut is named after.
    pub label: String,
    /// The app's window program.
    pub program: PathBuf,
}

impl MenuEntry {
    /// The shortcut that opens the app.
    pub fn shortcut(&self) -> Shortcut {
        Shortcut {
            target: self.program.clone(),
            arguments: format!("{PACKAGE_ARGUMENT} {}", self.package),
            icon: (self.program.clone(), 0),
            working_dir: self
                .program
                .parent()
                .map(Path::to_path_buf)
                .unwrap_or_default(),
            description: format!("{} (Desktop Subsystem for Android)", self.label),
            app_user_model_id: app_user_model_id(&self.package),
        }
    }
}

/// The shortcuts the window manager made, by package: the file name of each, in the
/// `Programs` folder.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Note {
    shortcuts: BTreeMap<String, String>,
    /// The icon each app's program showed when Explorer was last told of it, by package.
    #[serde(default)]
    icons: BTreeMap<String, String>,
    /// In a portable folder, the file of each app's icon in the app's folder of the user's DSA
    /// folder: a computer that never ran the app has no program with it.
    #[serde(default)]
    pictures: BTreeMap<String, PathBuf>,
}

/// Writes and reads shortcut files.
pub trait Shortcuts {
    fn write(&self, path: &Path, shortcut: &Shortcut) -> Result<(), String>;
    /// What the shortcut at `path` holds; an error when there is none or it cannot be read.
    fn read(&self, path: &Path) -> Result<Shortcut, String>;
}

/// The user's Start menu, as far as DSA's shortcuts go.
pub struct StartMenu {
    /// Where the shortcuts go.
    pub dir: PathBuf,
    /// The note of the shortcuts made there.
    pub note: PathBuf,
}

impl StartMenu {
    fn load(&self) -> Note {
        fs::read_to_string(&self.note)
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default()
    }

    fn save(&self, note: &Note) -> Result<(), String> {
        if let Some(dir) = self.note.parent() {
            fs::create_dir_all(dir)
                .map_err(|e| format!("could not create {}: {e}", dir.display()))?;
        }
        let text = serde_json::to_string_pretty(note).unwrap_or_default();
        let fresh = self.note.with_extension("json.new");
        fs::write(&fresh, text)
            .and_then(|()| fs::rename(&fresh, &self.note))
            .map_err(|e| format!("could not write {}: {e}", self.note.display()))
    }

    /// Makes the shortcuts match `entries`: one for each app, named after it, and none for an
    /// app that is gone. Returns what went wrong, one sentence each; the rest is done anyway.
    pub fn update(&self, entries: &[MenuEntry], shortcuts: &dyn Shortcuts) -> Vec<String> {
        let mut problems = Vec::new();
        let mut note = self.load();
        if let Err(e) = fs::create_dir_all(&self.dir) {
            return vec![format!("could not create {}: {e}", self.dir.display())];
        }
        let wanted: BTreeSet<&str> = entries.iter().map(|e| e.package.as_str()).collect();
        // The shortcuts of the apps that are gone.
        let gone: Vec<String> = note
            .shortcuts
            .keys()
            .filter(|package| !wanted.contains(package.as_str()))
            .cloned()
            .collect();
        for package in gone {
            if let Some(file) = note.shortcuts.remove(&package) {
                if let Err(why) = remove(&self.dir.join(&file)) {
                    problems.push(format!("could not remove {package}'s shortcut: {why}"));
                    note.shortcuts.insert(package, file);
                }
            }
        }
        for entry in entries {
            if let Err(why) = self.put(&mut note, entry, shortcuts) {
                problems.push(why);
            }
        }
        if let Err(why) = self.save(&note) {
            problems.push(why);
        }
        problems
    }

    /// Makes `entry`'s shortcut, named after the app and running its program, in place of the
    /// one `note` records for it, and records it.
    fn put(
        &self,
        note: &mut Note,
        entry: &MenuEntry,
        shortcuts: &dyn Shortcuts,
    ) -> Result<(), String> {
        let ours: BTreeSet<String> = note
            .shortcuts
            .iter()
            .filter(|(package, _)| **package != entry.package)
            .map(|(_, file)| file.to_lowercase())
            .collect();
        let current = note.shortcuts.get(&entry.package).cloned();
        let Some(file) = self.file_name(entry, current.as_deref(), &ours) else {
            return Err(format!(
                "{}'s shortcut is not made: other programs' shortcuts have its name",
                entry.package
            ));
        };
        let path = self.dir.join(&file);
        let shortcut = entry.shortcut();
        if shortcuts.read(&path).ok().as_ref() != Some(&shortcut) {
            shortcuts
                .write(&path, &shortcut)
                .map_err(|why| format!("could not make {}'s shortcut: {why}", entry.package))?;
        }
        if let Some(old) = current.filter(|old| !old.eq_ignore_ascii_case(&file)) {
            let _ = remove(&self.dir.join(old));
        }
        note.shortcuts.insert(entry.package.clone(), file);
        Ok(())
    }

    /// Records the icons that `entries`' programs show, `icons`, and in a portable folder the file
    /// `picture` keeps each in. Returns the programs that show another than when this was last done.
    fn shown<'a>(
        &self,
        entries: &'a [MenuEntry],
        icons: &[String],
        picture: impl Fn(&MenuEntry) -> Option<PathBuf>,
    ) -> Vec<&'a Path> {
        let mut note = self.load();
        let before = std::mem::take(&mut note.icons);
        let mut anew = Vec::new();
        note.pictures
            .retain(|package, _| entries.iter().any(|entry| entry.package == *package));
        for (entry, icon) in entries.iter().zip(icons) {
            note.icons.insert(entry.package.clone(), icon.clone());
            if before.get(&entry.package) != Some(icon) {
                anew.push(&*entry.program);
                if let Some(picture) = picture(entry) {
                    note.pictures.insert(entry.package.clone(), picture);
                }
            }
        }
        // Told again the next time when it cannot be recorded.
        let _ = self.save(&note);
        anew
    }

    /// The file name `entry`'s shortcut gets: the app's name, else the name with the package
    /// after it when another program's shortcut has the name already. `None` when both are
    /// taken by shortcuts that are not DSA's.
    fn file_name(
        &self,
        entry: &MenuEntry,
        current: Option<&str>,
        others_of_ours: &BTreeSet<String>,
    ) -> Option<String> {
        let name = program_name(&entry.package, &entry.label);
        let candidates = [
            format!("{name}.lnk"),
            format!("{name} ({}).lnk", entry.package),
        ];
        candidates.into_iter().find(|file| {
            let mine = current.is_some_and(|current| current.eq_ignore_ascii_case(file));
            mine || (!others_of_ours.contains(&file.to_lowercase())
                && !self.dir.join(file).exists())
        })
    }
}

fn remove(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// Rewrites a portable folder's `apps` folder `dir` for one account, once, as `dsa-portable.exe`
/// starts: every shortcut there goes, and one is written for each app in the account's note
/// (`note`, the account's `start-menu.json`). It runs the app's window program in `programs`, or
/// `window_host` where this computer has none for it yet, with the icon kept in the app's folder of
/// `apps_dir`.
/// So `apps` shows the apps of the account that last ran `dsa-portable.exe`. Returns what went
/// wrong, one sentence each; the rest is done anyway.
pub fn rewrite_for_account(
    dir: &Path,
    note: &Path,
    apps_dir: &Path,
    programs: &Path,
    window_host: &Path,
    shortcuts: &dyn Shortcuts,
) -> Vec<String> {
    let mut problems = Vec::new();
    if let Err(why) = fs::create_dir_all(dir) {
        return vec![format!("could not create {}: {why}", dir.display())];
    }
    if let Ok(entries) = fs::read_dir(dir) {
        for entry in entries.filter_map(Result::ok) {
            let path = entry.path();
            let is_link = path
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("lnk"));
            if is_link {
                if let Err(why) = remove(&path) {
                    problems.push(format!("could not remove {}: {why}", path.display()));
                }
            }
        }
    }
    let menu = StartMenu {
        dir: dir.to_path_buf(),
        note: note.to_path_buf(),
    };
    let before = menu.load();
    let mut kept = Note {
        shortcuts: BTreeMap::new(),
        ..before.clone()
    };
    for (package, file) in before.shortcuts {
        if !is_valid_package(&package) {
            continue;
        }
        let own = crate::app_programs::window_program(programs, &package);
        let known = own.as_deref().and_then(crate::app_programs::app_of);
        let label = known.map(|(_, label)| label).unwrap_or_else(|| {
            file.trim_end_matches(".lnk")
                .trim_end_matches(".LNK")
                .to_string()
        });
        let picture = (kept.pictures.get(&package))
            .map(|picture| apps_dir.join(&package).join(picture))
            .filter(|picture| own.is_none() && picture.is_file());
        let entry = MenuEntry {
            package: package.clone(),
            label,
            program: own.unwrap_or_else(|| window_host.to_path_buf()),
        };
        let mut shortcut = entry.shortcut();
        if let Some(picture) = picture {
            shortcut.icon = (picture, 0);
        }
        match shortcuts.write(&dir.join(&file), &shortcut) {
            Ok(()) => {
                kept.shortcuts.insert(package, file);
            }
            Err(why) => problems.push(format!("could not make {package}'s shortcut: {why}")),
        }
    }
    if let Err(why) = menu.save(&kept) {
        problems.push(why);
    }
    problems
}

/// Shortcut files through the shell's own `ShellLink` object.
pub struct ShellLinks;

impl Shortcuts for ShellLinks {
    fn write(&self, path: &Path, shortcut: &Shortcut) -> Result<(), String> {
        shell::write(path, shortcut)
    }

    fn read(&self, path: &Path) -> Result<Shortcut, String> {
        shell::read(path)
    }
}

/// The calls into the shell. COM must be initialised on the calling thread
/// ([`ComApartment`]).
mod shell {
    use std::path::{Path, PathBuf};

    use std::mem::ManuallyDrop;

    use windows::core::{Interface, GUID, HSTRING, PWSTR};
    use windows::Win32::Foundation::PROPERTYKEY;
    use windows::Win32::System::Com::StructuredStorage::{
        PropVariantClear, PROPVARIANT, PROPVARIANT_0, PROPVARIANT_0_0, PROPVARIANT_0_0_0,
    };
    use windows::Win32::System::Com::{
        CoCreateInstance, IPersistFile, CLSCTX_INPROC_SERVER, STGM_READ,
    };
    use windows::Win32::System::Variant::VT_LPWSTR;
    use windows::Win32::UI::Shell::PropertiesSystem::IPropertyStore;
    use windows::Win32::UI::Shell::{IShellLinkW, ShellLink};

    use super::Shortcut;

    /// `System.AppUserModel.ID`.
    const APP_USER_MODEL_ID: PROPERTYKEY = PROPERTYKEY {
        fmtid: GUID::from_u128(0x9f4c2855_9f79_4b39_a8d0_e1d42de1d5f3),
        pid: 5,
    };

    /// The longest text a shortcut field is read back with.
    const MAX_TEXT: usize = 1024;

    fn link() -> Result<IShellLinkW, String> {
        // SAFETY: a COM object created on a thread with COM initialised.
        unsafe { CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER) }
            .map_err(|e| format!("the shell cannot make shortcuts: {e}"))
    }

    fn text(buffer: &[u16]) -> String {
        let end = buffer.iter().position(|c| *c == 0).unwrap_or(buffer.len());
        String::from_utf16_lossy(&buffer[..end])
    }

    pub fn write(path: &Path, shortcut: &Shortcut) -> Result<(), String> {
        let link = link()?;
        let fail = |what: &str, e: windows::core::Error| format!("setting the {what}: {e}");
        // SAFETY: calls on a live COM object with NUL-terminated strings that outlive them.
        unsafe {
            link.SetPath(&HSTRING::from(shortcut.target.as_os_str()))
                .map_err(|e| fail("program", e))?;
            link.SetArguments(&HSTRING::from(shortcut.arguments.as_str()))
                .map_err(|e| fail("arguments", e))?;
            link.SetIconLocation(&HSTRING::from(shortcut.icon.0.as_os_str()), shortcut.icon.1)
                .map_err(|e| fail("icon", e))?;
            link.SetWorkingDirectory(&HSTRING::from(shortcut.working_dir.as_os_str()))
                .map_err(|e| fail("folder", e))?;
            link.SetDescription(&HSTRING::from(shortcut.description.as_str()))
                .map_err(|e| fail("description", e))?;
            let store: IPropertyStore = link.cast().map_err(|e| fail("properties", e))?;
            // The shell reads the ID as a plain wide string. The value borrows `id`, which
            // outlives it, and the store keeps a copy, so it is never cleared or dropped: that
            // would free memory COM did not allocate.
            let id: Vec<u16> = shortcut
                .app_user_model_id
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect();
            let value = ManuallyDrop::new(PROPVARIANT {
                Anonymous: PROPVARIANT_0 {
                    Anonymous: ManuallyDrop::new(PROPVARIANT_0_0 {
                        vt: VT_LPWSTR,
                        wReserved1: 0,
                        wReserved2: 0,
                        wReserved3: 0,
                        Anonymous: PROPVARIANT_0_0_0 {
                            pwszVal: PWSTR(id.as_ptr() as *mut u16),
                        },
                    }),
                },
            });
            store
                .SetValue(&APP_USER_MODEL_ID, &*value)
                .map_err(|e| fail("app ID", e))?;
            store.Commit().map_err(|e| fail("app ID", e))?;
            let file: IPersistFile = link.cast().map_err(|e| fail("file", e))?;
            // Written beside the shortcut first, so a half-written one never shows.
            let mut fresh = path.as_os_str().to_owned();
            fresh.push(".new");
            let fresh = PathBuf::from(fresh);
            file.Save(&HSTRING::from(fresh.as_os_str()), true)
                .map_err(|e| format!("saving {}: {e}", fresh.display()))?;
            std::fs::rename(&fresh, path).map_err(|e| {
                let _ = std::fs::remove_file(&fresh);
                format!("putting {} in place: {e}", path.display())
            })
        }
    }

    pub fn read(path: &Path) -> Result<Shortcut, String> {
        if !path.exists() {
            return Err(format!("{} does not exist", path.display()));
        }
        let link = link()?;
        let fail = |what: &str, e: windows::core::Error| format!("reading the {what}: {e}");
        // SAFETY: calls on a live COM object, writing into buffers they are given the size of.
        unsafe {
            let file: IPersistFile = link.cast().map_err(|e| fail("file", e))?;
            file.Load(&HSTRING::from(path.as_os_str()), STGM_READ)
                .map_err(|e| fail("file", e))?;
            let mut buffer = vec![0u16; MAX_TEXT];
            link.GetPath(&mut buffer, std::ptr::null_mut(), 0)
                .map_err(|e| fail("program", e))?;
            let target = PathBuf::from(text(&buffer));
            buffer.fill(0);
            link.GetArguments(&mut buffer)
                .map_err(|e| fail("arguments", e))?;
            let arguments = text(&buffer);
            buffer.fill(0);
            let mut index = 0;
            link.GetIconLocation(&mut buffer, &mut index)
                .map_err(|e| fail("icon", e))?;
            let icon = (PathBuf::from(text(&buffer)), index);
            buffer.fill(0);
            link.GetWorkingDirectory(&mut buffer)
                .map_err(|e| fail("folder", e))?;
            let working_dir = PathBuf::from(text(&buffer));
            buffer.fill(0);
            link.GetDescription(&mut buffer)
                .map_err(|e| fail("description", e))?;
            let description = text(&buffer);
            let store: IPropertyStore = link.cast().map_err(|e| fail("properties", e))?;
            // Cleared once below, and never dropped as well.
            let mut value = ManuallyDrop::new(
                store
                    .GetValue(&APP_USER_MODEL_ID)
                    .map_err(|e| fail("app ID", e))?,
            );
            let inner = &value.Anonymous.Anonymous;
            let app_user_model_id = if inner.vt == VT_LPWSTR {
                inner.Anonymous.pwszVal.to_string().unwrap_or_default()
            } else {
                String::new()
            };
            let _ = PropVariantClear(&mut *value);
            Ok(Shortcut {
                target,
                arguments,
                icon,
                working_dir,
                description,
                app_user_model_id,
            })
        }
    }
}

/// Where the window manager keeps the apps' shortcuts.
pub struct StartMenuSetup {
    /// Who makes the apps' window programs.
    pub programs: Arc<dyn WindowPrograms>,
    /// Where they are, by app.
    pub programs_dir: PathBuf,
    /// The apps' folders in the user's DSA folder: their shortcuts' icons, what their windows
    /// remember, and the programs of earlier releases.
    pub apps_dir: PathBuf,
    pub menu: StartMenu,
    /// The desktop the apps' desktop shortcuts are on; `None` when it cannot be told.
    pub desktop: Option<crate::desktop_shortcuts::Desktop>,
    /// The folders of Windows' taskbar pins ([`crate::paths::taskbar_pins`]).
    pub pins: Vec<PathBuf>,
    /// Whether the shortcuts are in a portable folder, which other computers read too.
    pub portable: bool,
}

impl StartMenuSetup {
    /// The user's own folders, and the programs `programs` makes. `None` when they cannot be told.
    pub fn default_for_user(programs: Arc<dyn WindowPrograms>) -> Option<StartMenuSetup> {
        Some(StartMenuSetup {
            programs,
            programs_dir: crate::app_programs::window::folder_of_this_user()?,
            apps_dir: crate::paths::UserRoot::current()?.apps(),
            menu: StartMenu {
                dir: default_programs_dir()?,
                note: default_note()?,
            },
            desktop: crate::desktop_shortcuts::Desktop::default_for_user(),
            pins: crate::paths::taskbar_pins(),
            portable: crate::paths::app_shortcuts_folder().is_some(),
        })
    }

    /// Makes each app's shortcut to its window program, points every other shortcut there is to
    /// the app at it, and removes the shortcuts of the apps that are gone. Returns what went wrong,
    /// one sentence each; the rest is done anyway.
    pub fn sync(&self, apps: &[AppInfo], shortcuts: &dyn Shortcuts) -> Vec<String> {
        let apps: Vec<&AppInfo> = (apps.iter())
            .filter(|app| is_valid_package(&app.package_name))
            .collect();
        let packages: Vec<&str> = apps.iter().map(|app| &*app.package_name).collect();
        let programs = match self.programs.window_programs(&packages) {
            Ok(programs) => programs,
            // The shortcuts there are stay: the apps are not gone.
            Err(why) => return vec![format!("the apps' programs are not known: {why}")],
        };
        let mut problems = Vec::new();
        let mut entries = Vec::new();
        let mut icons = Vec::new();
        for (app, program) in apps.iter().zip(programs) {
            let program = program.unwrap_or_else(|why| {
                problems.push(format!(
                    "{} opens in DSA's own program: {why}",
                    app.package_name
                ));
                let own = crate::app_programs::window::window_host_of(&self.programs_dir);
                dsa_host_core::app_programs::WindowProgram {
                    program: own.to_string_lossy().into_owned(),
                    icon: String::new(),
                }
            });
            icons.push(program.icon);
            entries.push(MenuEntry {
                package: app.package_name.clone(),
                label: entry_label(app),
                program: program.program.into(),
            });
        }
        problems.extend(self.menu.update(&entries, shortcuts));
        problems.extend(repair_pins(&self.pins, &entries, shortcuts));
        if let Some(desktop) = &self.desktop {
            problems.extend(desktop.keep_in_step(&entries, shortcuts));
        }
        let anew = self.menu.shown(&entries, &icons, |entry| {
            let png = &apps
                .iter()
                .find(|app| app.package_name == entry.package)?
                .icon_png;
            let folder = self.apps_dir.join(&entry.package);
            let file = crate::desktop_shortcuts::write_icon(&folder, png).filter(|_| self.portable);
            file?.strip_prefix(&folder).ok().map(Path::to_path_buf)
        });
        crate::app_programs::window::tell_explorer_of_icons(&anew);
        // What runs an earlier program now is no shortcut of DSA's making.
        if problems.is_empty() {
            for entry in &entries {
                if crate::app_programs::has_older(&entry.program) {
                    problems.extend(self.programs.shortcuts_followed(&entry.package).err());
                }
            }
            self.leave_the_copies(shortcuts);
        }
        problems
    }

    /// Removes the programs that an earlier release made in the apps' folders, once each app has
    /// another: those of apps that no launcher lists as well, which only a pin can run.
    fn leave_the_copies(&self, shortcuts: &dyn Shortcuts) {
        use crate::app_programs::{earlier, window_program};
        for package in earlier::packages_in(&self.apps_dir) {
            let program = window_program(&self.programs_dir, &package);
            if let Some(program) = program {
                let entry = MenuEntry {
                    label: package.clone(),
                    package: package.clone(),
                    program,
                };
                if !repair_pins(&self.pins, &[entry], shortcuts).is_empty() {
                    continue;
                }
            } else if !crate::root_approval::is_program_key(&package) {
                continue;
            }
            earlier::remove_copies(&self.apps_dir, &package);
        }
    }

    /// Removes what the user's DSA folder has of each app in `gone`, an app that was installed and
    /// is no longer.
    pub fn remove_folders(&self, gone: &BTreeSet<String>) {
        for package in gone {
            if is_valid_package(package) {
                let _ = fs::remove_dir_all(self.apps_dir.join(package));
            }
        }
    }
}

/// The name an app's entry carries: the app's own, else its package.
fn entry_label(app: &AppInfo) -> String {
    let label = app.label.trim();
    if label.is_empty() {
        app.package_name.clone()
    } else {
        label.to_string()
    }
}

/// The entry of each app in `apps` whose window program is in `programs_dir` already.
pub fn menu_entries(programs_dir: &Path, apps: &[AppInfo]) -> Vec<MenuEntry> {
    apps.iter()
        .filter(|app| is_valid_package(&app.package_name))
        .filter_map(|app| {
            Some(MenuEntry {
                program: crate::app_programs::window_program(programs_dir, &app.package_name)?,
                package: app.package_name.clone(),
                label: entry_label(app),
            })
        })
        .collect()
}

/// `link`, a shortcut to `entry`'s app (it carries the app's AppUserModelID), made to run the
/// app's program as it is now: the program, its folder, and the program's icon where the link
/// showed the icon of a program in the app's folder. Its arguments, its own icon and its name
/// stay. `None` when it runs the program already, or is not a shortcut to the app.
pub fn retargeted(link: &Shortcut, entry: &MenuEntry) -> Option<Shortcut> {
    if link.app_user_model_id != app_user_model_id(&entry.package) {
        return None;
    }
    let folder = entry.program.parent()?;
    let same = |a: &Path, b: &Path| a.as_os_str().eq_ignore_ascii_case(b.as_os_str());
    if same(&link.target, &entry.program) {
        return None;
    }
    // Only a shortcut to a program in the app's own folder is the app's to point elsewhere: the one
    // it has now, or the one an earlier release made it, which is named after the package.
    let target = link.target.parent()?;
    let named = target.file_name()?.eq_ignore_ascii_case(&*entry.package);
    if !same(target, folder) && !named {
        return None;
    }
    let shows_a_program = (link.icon.0.parent()).is_some_and(|parent| same(parent, target))
        && link
            .icon
            .0
            .extension()
            .is_some_and(|extension| extension.eq_ignore_ascii_case("exe"));
    Some(Shortcut {
        target: entry.program.clone(),
        icon: if shows_a_program || link.icon.0.as_os_str().is_empty() {
            (entry.program.clone(), 0)
        } else {
            link.icon.clone()
        },
        working_dir: folder.to_path_buf(),
        ..link.clone()
    })
}

/// How deep below a pin folder pins are looked for: `ImplicitAppShortcuts` keeps each one in a
/// folder of its own.
const PIN_DEPTH: usize = 2;

/// Points each taskbar pin of an app in `entries`, in `dirs`, at the app's program again when
/// it runs another (one of an older name, now gone). A pin is Windows' copy of the app's
/// shortcut and keeps the app's AppUserModelID; a pin of anything else is never touched.
/// Returns what went wrong, one sentence each; the rest is done anyway.
pub fn repair_pins(
    dirs: &[PathBuf],
    entries: &[MenuEntry],
    shortcuts: &dyn Shortcuts,
) -> Vec<String> {
    let mut problems = Vec::new();
    let mut links = Vec::new();
    for dir in dirs {
        collect_links(dir, PIN_DEPTH, &mut links);
    }
    for path in links {
        let Ok(link) = shortcuts.read(&path) else {
            continue;
        };
        if !link.app_user_model_id.starts_with(APP_ID_PREFIX) {
            continue;
        }
        let Some(fixed) = entries.iter().find_map(|entry| retargeted(&link, entry)) else {
            continue;
        };
        if let Err(why) = shortcuts.write(&path, &fixed) {
            problems.push(format!(
                "could not point the taskbar pin {} at its app's program: {why}",
                path.display()
            ));
        }
    }
    problems
}

/// The `.lnk` files in `dir` and its folders, `depth` levels down.
fn collect_links(dir: &Path, depth: usize, links: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if kind.is_dir() {
            if depth > 1 {
                collect_links(&path, depth - 1, links);
            }
        } else if path
            .extension()
            .is_some_and(|extension| extension.eq_ignore_ascii_case("lnk"))
        {
            links.push(path);
        }
    }
}

/// The settings app of the installation whose window manager is `wm`
/// (`<install>\settings\DsaSettings.exe`), which Windows' list of installed apps runs to
/// uninstall an app. It is a windowed program, unlike `dsa.exe`, so no console flashes up.
pub fn uninstaller_beside(wm: &std::path::Path) -> Option<PathBuf> {
    wm.parent()
        .map(|dir| dir.join("settings").join("DsaSettings.exe"))
}

/// The settings app installed with this window manager.
pub fn default_uninstaller() -> Option<PathBuf> {
    uninstaller_beside(&std::env::current_exe().ok()?)
}

/// Keeps the Start menu, and Windows' list of installed apps, in step with each list of
/// installed apps that arrives on `installed`, until it closes. When several lists are waiting,
/// only the latest is acted on.
pub fn keep(
    installed: Receiver<Vec<AppInfo>>,
    setup: StartMenuSetup,
    logger: Option<Arc<CompositorLogger>>,
) {
    let _com = ComApartment::enter();
    let mut previous: Option<BTreeSet<String>> = None;
    // A portable installation lists nothing in Windows' installed apps, which belong to the PC.
    let uninstaller = default_uninstaller().filter(|_| !setup.portable);
    let keys = crate::installed_apps::RegistryKeys::current_user();
    // Each app's jump list follows its shortcuts, and its desktop shortcuts go with it.
    // Kept in a note, so a restart neither commits an unchanged list again nor forgets the
    // list of an app uninstalled while the window manager was not running.
    let mut jump_lists = match crate::jump_list::default_note() {
        Some(note) => crate::jump_list::Committed::in_note(note),
        None => crate::jump_list::Committed::new(),
    };
    let texts = crate::jump_list::Texts::for_user();
    while let Ok(mut apps) = installed.recv() {
        while let Ok(newer) = installed.try_recv() {
            apps = newer;
        }
        // The shell is asked only about the files that changed since they were last read.
        let kept = crate::paths::UserRoot::current().map(|root| root.shortcut_files_note());
        let links = crate::remembered_links::RememberedLinks::open(&ShellLinks, kept);
        let mut problems = setup.sync(&apps, &links);
        problems.extend(links.save().err());
        // After the Start menu, whose programs the jump lists' tasks run.
        problems.extend(
            crate::jump_list::sync_apps(
                &apps,
                &setup.programs_dir,
                &setup.apps_dir,
                &texts,
                &mut jump_lists,
                &crate::jump_list::ShellJumpLists,
            )
            .into_iter()
            .map(|why| format!("jump list: {why}")),
        );
        for problem in problems {
            note(logger.as_deref(), &format!("Start menu: {problem}"));
        }
        if let Some(uninstaller) = &uninstaller {
            let entries = crate::installed_apps::entries(&apps, &setup.programs_dir, uninstaller);
            for problem in crate::installed_apps::sync(&entries, &keys) {
                note(logger.as_deref(), &format!("Installed apps: {problem}"));
            }
        }
        let now: BTreeSet<String> = apps.iter().map(|app| app.package_name.clone()).collect();
        if let Some(desktop) = &setup.desktop {
            for problem in desktop.keep_only(&now) {
                note(logger.as_deref(), &format!("Desktop: {problem}"));
            }
        }
        if let Some(previous) = &previous {
            setup.remove_folders(&previous.difference(&now).cloned().collect());
        }
        previous = Some(now);
    }
}

/// COM, initialised on this thread for as long as it lives, as the shell's objects need.
pub use dsx_base::com_apartment::ComApartment;
