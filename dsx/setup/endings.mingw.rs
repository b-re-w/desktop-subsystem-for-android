//! Has Windows start a subsystem's own program before it lets a guest process be ended
//! (`dsx_process::told_ends`), and takes that back.
//!
//! Windows looks for the file name of a program that ends in two places of the computer's own settings
//! (silent process exit). They hold for every program of that name, wherever it is, so a subsystem's guest
//! processes run from files whose names nobody else gives ([`file_name`]).
//!
//! What is written is found again by the program it names, not by a list: a subsystem adds names as the
//! user installs apps, and a removal takes them all. An entry of the same name that somebody else made is
//! left as it is.

use std::path::{Path, PathBuf};

use windows_sys::Win32::Foundation::{
    ERROR_FILE_NOT_FOUND, ERROR_MORE_DATA, ERROR_NO_MORE_ITEMS, ERROR_SUCCESS,
};
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteKeyExW, RegDeleteValueW, RegEnumKeyExW, RegGetValueW,
    RegOpenKeyExW, RegQueryInfoKeyW, RegSetValueExW, HKEY, HKEY_LOCAL_MACHINE, KEY_READ,
    KEY_WOW64_64KEY, KEY_WRITE, REG_DWORD, REG_SZ, RRF_RT_REG_DWORD, RRF_RT_REG_SZ,
};
use windows_sys::Win32::System::Services::{
    CloseServiceHandle, OpenSCManagerW, OpenServiceW, QueryServiceConfigW, QUERY_SERVICE_CONFIGW,
    SC_MANAGER_CONNECT, SERVICE_DISABLED, SERVICE_QUERY_CONFIG,
};

/// Where Windows has what it does as a program begins or ends, by the program's file name.
const OPTIONS: &str = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\Image File Execution Options";
const EXITS: &str = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\SilentProcessExit";

const FLAG: &str = "GlobalFlag";
/// The bit of [`FLAG`] that has a program's end looked at (`FLG_MONITOR_SILENT_PROCESS_EXIT`).
const WATCHED: u32 = 0x200;
const MODE: &str = "ReportingMode";
/// Of [`MODE`]: a program is started.
const STARTS: u32 = 1;
const OWN: &str = "IgnoreSelfExits";
const PROGRAM: &str = "MonitorProcess";

/// The file name of a guest process's program that shows as `shown`, of the subsystem `subsystem`, such as
/// `Clock (DSA).exe`. The part in brackets keeps what is written here from another program of the same name.
/// What the user sees in the lists of programs is the description in the file, which stays `shown`.
pub fn file_name(shown: &str, subsystem: &str) -> String {
    format!("{shown}{}.exe", mark(subsystem))
}

/// What [`file_name`] puts behind the name that is shown, for who has to leave room for it.
pub fn mark(subsystem: &str) -> String {
    format!(" ({subsystem})")
}

/// Beside [`PROGRAM`], a value of our own: the build of Windows that was seen to wait for the program that it
/// starts ([`note_tried`]). No document of Microsoft's promises that, so another build is to be seen too.
const SEEN: &str = "WaitsInBuild";
const BUILD: &str = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion";

/// The settings, by their paths below the computer's own.
trait Settings {
    fn keys(&self, at: &str) -> Result<Vec<String>, String>;
    fn number(&self, at: &str, name: &str) -> Option<u32>;
    fn text(&self, at: &str, name: &str) -> Option<String>;
    fn set_number(&self, at: &str, name: &str, value: u32) -> Result<(), String>;
    fn set_text(&self, at: &str, name: &str, value: &str) -> Result<(), String>;
    fn forget(&self, at: &str, name: &str) -> Result<(), String>;
    /// Removes the key, which has no key below it.
    fn remove(&self, at: &str) -> Result<(), String>;
    /// Removes the key if nothing is in it.
    fn remove_empty(&self, at: &str) -> Result<(), String>;
}

/// Has Windows start `notice` before a program with one of the file names `files` is ended. `notice` is
/// where only administrators may write: it runs with the rights of whoever ends the program. Either all are
/// set, or those that this set are taken back.
pub fn set(files: &[&str], notice: &Path) -> Result<(), String> {
    set_in(&Computer, files, notice)
}

/// Takes back all that [`set`] did for `notice`, whichever file names it was for.
pub fn clear(notice: &Path) -> Result<(), String> {
    clear_in(&Computer, notice, |_| true)
}

/// Takes it back for one file name, as its app is removed.
pub fn clear_one(file: &str, notice: &Path) -> Result<(), String> {
    clear_in(&Computer, notice, |it| it.eq_ignore_ascii_case(file))
}

/// Takes it back for every file name that is not among `files`.
pub fn clear_others(files: &[&str], notice: &Path) -> Result<(), String> {
    let kept = |it: &str| files.iter().any(|file| it.eq_ignore_ascii_case(file));
    clear_in(&Computer, notice, |it| !kept(it))
}

/// Why nobody hears of an end of the program with the file name `file`, or nothing when `notice` is
/// started before it.
pub fn unheard(file: &str, notice: &Path) -> Option<String> {
    unheard_in(&Computer, file, notice).or_else(|| {
        // The service that starts the program. It starts when it is needed, unless it may not.
        service_is_off("WerSvc")
            .then(|| "the service Windows Error Reporting is turned off".to_owned())
    })
}

/// The program that is started before the program at `program` is ended, or why there is none. Only one in
/// the same folder counts: another is of a subsystem elsewhere on the computer.
pub fn notice_of(program: &Path) -> Result<PathBuf, String> {
    let file = file_of(program)?;
    let notice = notice_in(&Computer, file, program)?;
    unheard(file, &notice).map_or(Ok(notice), Err)
}

/// Notes that this build of Windows waits for the program that it starts before the one at `program` is
/// ended.
pub fn note_tried(program: &Path) -> Result<(), String> {
    let at = format!(r"{EXITS}\{}", file_of(program)?);
    Computer.set_text(&at, SEEN, &build(&Computer))
}

/// Whether [`note_tried`] was called in this build of Windows.
pub fn is_tried(program: &Path) -> bool {
    file_of(program).is_ok_and(|file| is_tried_in(&Computer, file))
}

fn is_tried_in(settings: &dyn Settings, file: &str) -> bool {
    settings.text(&format!(r"{EXITS}\{file}"), SEEN) == Some(build(settings))
}

/// With the number of its last update.
fn build(settings: &dyn Settings) -> String {
    let number = settings.text(BUILD, "CurrentBuildNumber");
    let update = settings.number(BUILD, "UBR").unwrap_or(0);
    format!("{}.{update}", number.unwrap_or_default())
}

fn file_of(program: &Path) -> Result<&str, String> {
    (program.file_name().and_then(|it| it.to_str()))
        .ok_or_else(|| format!("{} has no file name", program.display()))
}

fn notice_in(settings: &dyn Settings, file: &str, program: &Path) -> Result<PathBuf, String> {
    let line = settings.text(&format!(r"{EXITS}\{file}"), PROGRAM);
    let plain = |folder: Option<&Path>| {
        folder.map(|it| it.to_string_lossy().replace('/', "\\").to_lowercase())
    };
    (line.as_deref())
        .and_then(|it| it.strip_prefix('"')?.strip_suffix("\" %e"))
        .map(PathBuf::from)
        .filter(|notice| plain(notice.parent()) == plain(program.parent()))
        .ok_or_else(|| format!("setup did not have Windows tell of the end of {file}"))
}

/// The value that has Windows start `notice` with the number of the process that is to end.
fn command(notice: &Path) -> String {
    format!("\"{}\" %e", notice.display())
}

fn is_ours(command_line: &str, notice: &Path) -> bool {
    command_line.eq_ignore_ascii_case(&command(notice))
}

fn set_in(settings: &dyn Settings, files: &[&str], notice: &Path) -> Result<(), String> {
    let mut made = Vec::new();
    for &file in files {
        match set_one(settings, file, notice) {
            Ok(true) => made.push(file),
            Ok(false) => {}
            Err(why) => {
                made.push(file);
                let back = clear_in(settings, notice, |it| {
                    made.iter().any(|file| it.eq_ignore_ascii_case(file))
                });
                return Err(match back {
                    Ok(()) => why,
                    Err(left) => format!("{why}; {left}"),
                });
            }
        }
    }
    Ok(())
}

/// Whether it was not set before.
fn set_one(settings: &dyn Settings, file: &str, notice: &Path) -> Result<bool, String> {
    let (exits, options) = (format!(r"{EXITS}\{file}"), format!(r"{OPTIONS}\{file}"));
    let before = settings.text(&exits, PROGRAM);
    if let Some(theirs) = before.as_deref().filter(|it| !is_ours(it, notice)) {
        return Err(format!(
            "another program is started already before {file} is ended: {theirs}"
        ));
    }
    settings.set_text(&exits, PROGRAM, &command(notice))?;
    settings.set_number(&exits, MODE, STARTS)?;
    settings.set_number(&exits, OWN, 1)?;
    // Last: Windows looks at the others only with this.
    let flags = settings.number(&options, FLAG).unwrap_or(0);
    settings.set_number(&options, FLAG, flags | WATCHED)?;
    Ok(before.is_none())
}

fn clear_in(
    settings: &dyn Settings,
    notice: &Path,
    which: impl Fn(&str) -> bool,
) -> Result<(), String> {
    let mut left = Vec::new();
    for file in settings.keys(EXITS)? {
        let exits = format!(r"{EXITS}\{file}");
        let ours = (settings.text(&exits, PROGRAM)).is_some_and(|it| is_ours(&it, notice));
        if !ours || !which(&file) {
            continue;
        }
        let options = format!(r"{OPTIONS}\{file}");
        // The flag first, and the entry that it is found by last.
        let cleared = clear_flag(settings, &options).and_then(|()| settings.remove(&exits));
        left.extend(cleared.err());
    }
    match left.is_empty() {
        true => Ok(()),
        false => Err(left.join("; ")),
    }
}

/// Leaves what else is said of the program.
fn clear_flag(settings: &dyn Settings, options: &str) -> Result<(), String> {
    match settings.number(options, FLAG).map(|it| it & !WATCHED) {
        None => {}
        Some(0) => settings.forget(options, FLAG)?,
        Some(rest) => settings.set_number(options, FLAG, rest)?,
    }
    settings.remove_empty(options)
}

fn unheard_in(settings: &dyn Settings, file: &str, notice: &Path) -> Option<String> {
    let flags = settings.number(&format!(r"{OPTIONS}\{file}"), FLAG);
    let exits = format!(r"{EXITS}\{file}");
    let ours = (settings.text(&exits, PROGRAM)).is_some_and(|it| is_ours(&it, notice));
    if flags.unwrap_or(0) & WATCHED == 0 || !ours {
        return Some(format!(
            "setup did not have Windows tell of the end of {file}"
        ));
    }
    let mode = settings.number(&exits, MODE).unwrap_or(0);
    if mode & STARTS == 0 {
        return Some(format!(
            "Windows starts nothing before {file} is ended, as somebody changed what setup set"
        ));
    }
    (!notice.is_file()).then(|| format!("{} is not there", notice.display()))
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

fn service_is_off(name: &str) -> bool {
    // SAFETY: the texts end with a zero, the room is as large as said and aligned for the structure it
    // begins with, and both handles are closed once.
    unsafe {
        let manager = OpenSCManagerW(std::ptr::null(), std::ptr::null(), SC_MANAGER_CONNECT);
        if manager.is_null() {
            return false;
        }
        let service = OpenServiceW(manager, wide(name).as_ptr(), SERVICE_QUERY_CONFIG);
        let mut room = [0u64; 1024];
        let mut needed = 0;
        let config = room.as_mut_ptr().cast::<QUERY_SERVICE_CONFIGW>();
        let known = !service.is_null()
            && QueryServiceConfigW(service, config, size_of_val(&room) as u32, &mut needed) != 0;
        let off = known && (*config).dwStartType == SERVICE_DISABLED;
        if !service.is_null() {
            CloseServiceHandle(service);
        }
        CloseServiceHandle(manager);
        off
    }
}

/// The computer's own settings.
struct Computer;

/// An open key, closed when it goes.
struct Key(HKEY);

impl Drop for Key {
    fn drop(&mut self) {
        // SAFETY: the key is this value's own.
        unsafe { RegCloseKey(self.0) };
    }
}

fn check(done: u32, what: &str, at: &str) -> Result<(), String> {
    match done {
        ERROR_SUCCESS => Ok(()),
        error => Err(format!(
            "{at} could not be {what}: {}",
            std::io::Error::from_raw_os_error(error as i32)
        )),
    }
}

impl Computer {
    /// `None` when there is none.
    fn open(at: &str, rights: u32) -> Result<Option<Key>, String> {
        let mut key = std::ptr::null_mut();
        // SAFETY: the path ends with a zero, and the key is owned by what is returned.
        let done = unsafe {
            RegOpenKeyExW(
                HKEY_LOCAL_MACHINE,
                wide(at).as_ptr(),
                0,
                rights | KEY_WOW64_64KEY,
                &mut key,
            )
        };
        if done == ERROR_FILE_NOT_FOUND {
            return Ok(None);
        }
        check(done, "opened", at)?;
        Ok(Some(Key(key)))
    }

    fn write(at: &str, name: &str, kind: u32, bytes: &[u8]) -> Result<(), String> {
        let mut key = std::ptr::null_mut();
        // SAFETY: the texts end with a zero, the bytes are as long as said, and the key is owned.
        unsafe {
            let made = RegCreateKeyExW(
                HKEY_LOCAL_MACHINE,
                wide(at).as_ptr(),
                0,
                std::ptr::null(),
                0,
                KEY_WRITE | KEY_WOW64_64KEY,
                std::ptr::null(),
                &mut key,
                std::ptr::null_mut(),
            );
            check(made, "made", at)?;
            let key = Key(key);
            let length = bytes.len() as u32;
            let done = RegSetValueExW(key.0, wide(name).as_ptr(), 0, kind, bytes.as_ptr(), length);
            check(done, "written", at)
        }
    }

    fn read(at: &str, name: &str, kind: u32, room: &mut [u16]) -> Option<usize> {
        let key = Self::open(at, KEY_READ).ok()??;
        let mut length = size_of_val(room) as u32;
        // SAFETY: the name ends with a zero, and the room is as large as said.
        let done = unsafe {
            RegGetValueW(
                key.0,
                std::ptr::null(),
                wide(name).as_ptr(),
                kind,
                std::ptr::null_mut(),
                room.as_mut_ptr().cast(),
                &mut length,
            )
        };
        (done == ERROR_SUCCESS).then_some(length as usize / 2)
    }
}

impl Settings for Computer {
    fn keys(&self, at: &str) -> Result<Vec<String>, String> {
        let Some(key) = Self::open(at, KEY_READ)? else {
            return Ok(Vec::new());
        };
        let mut keys = Vec::new();
        for index in 0.. {
            // No key's name is longer.
            let mut name = [0u16; 256];
            let mut length = name.len() as u32;
            // SAFETY: room for as many letters as said.
            let done = unsafe {
                RegEnumKeyExW(
                    key.0,
                    index,
                    name.as_mut_ptr(),
                    &mut length,
                    std::ptr::null(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                )
            };
            match done {
                ERROR_NO_MORE_ITEMS => break,
                ERROR_MORE_DATA => {}
                done => {
                    check(done, "read", at)?;
                    keys.push(String::from_utf16_lossy(&name[..length as usize]));
                }
            }
        }
        Ok(keys)
    }

    fn number(&self, at: &str, name: &str) -> Option<u32> {
        let mut room = [0; 2];
        Self::read(at, name, RRF_RT_REG_DWORD, &mut room)?;
        Some(u32::from(room[0]) | u32::from(room[1]) << 16)
    }

    fn text(&self, at: &str, name: &str) -> Option<String> {
        let mut room = vec![0; 33_000];
        let length = Self::read(at, name, RRF_RT_REG_SZ, &mut room)?;
        let text = &room[..length];
        let end = text.iter().position(|&it| it == 0).unwrap_or(length);
        Some(String::from_utf16_lossy(&text[..end]))
    }

    fn set_number(&self, at: &str, name: &str, value: u32) -> Result<(), String> {
        Self::write(at, name, REG_DWORD, &value.to_le_bytes())
    }

    fn set_text(&self, at: &str, name: &str, value: &str) -> Result<(), String> {
        let bytes: Vec<u8> = (wide(value).iter())
            .flat_map(|it| it.to_le_bytes())
            .collect();
        Self::write(at, name, REG_SZ, &bytes)
    }

    fn forget(&self, at: &str, name: &str) -> Result<(), String> {
        let Some(key) = Self::open(at, KEY_WRITE)? else {
            return Ok(());
        };
        // SAFETY: the name ends with a zero.
        match unsafe { RegDeleteValueW(key.0, wide(name).as_ptr()) } {
            ERROR_FILE_NOT_FOUND => Ok(()),
            done => check(done, "changed", at),
        }
    }

    fn remove(&self, at: &str) -> Result<(), String> {
        // SAFETY: the path ends with a zero.
        let done =
            unsafe { RegDeleteKeyExW(HKEY_LOCAL_MACHINE, wide(at).as_ptr(), KEY_WOW64_64KEY, 0) };
        match done {
            ERROR_FILE_NOT_FOUND => Ok(()),
            done => check(done, "removed", at),
        }
    }

    fn remove_empty(&self, at: &str) -> Result<(), String> {
        let Some(key) = Self::open(at, KEY_READ)? else {
            return Ok(());
        };
        let (mut keys, mut values) = (0, 0);
        let none = std::ptr::null_mut;
        // SAFETY: what is not asked for is null, and the two numbers are this function's.
        let done = unsafe {
            RegQueryInfoKeyW(
                key.0,
                none(),
                std::ptr::null_mut(),
                std::ptr::null(),
                &mut keys,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut values,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        check(done, "read", at)?;
        drop(key);
        match (keys, values) {
            (0, 0) => self.remove(at),
            _ => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};
    use std::collections::BTreeMap;

    #[derive(Debug, Clone, PartialEq)]
    enum Value {
        Number(u32),
        Text(String),
    }

    /// Settings that no computer has.
    #[derive(Default)]
    struct Made {
        keys: RefCell<BTreeMap<String, BTreeMap<String, Value>>>,
        /// How many more writes succeed.
        writes: Cell<Option<u32>>,
    }

    impl Made {
        fn write(&self, at: &str, name: &str, value: Value) -> Result<(), String> {
            if let Some(left) = self.writes.get() {
                self.writes.set(left.checked_sub(1));
                if left == 0 {
                    return Err("access is denied".into());
                }
            }
            let mut keys = self.keys.borrow_mut();
            let key = keys.entry(at.to_owned()).or_default();
            key.insert(name.to_owned(), value);
            Ok(())
        }

        fn get(&self, at: &str, name: &str) -> Option<Value> {
            self.keys.borrow().get(at)?.get(name).cloned()
        }
    }

    impl Settings for Made {
        fn keys(&self, at: &str) -> Result<Vec<String>, String> {
            let below = format!("{at}\\");
            let keys = self.keys.borrow();
            Ok((keys.keys())
                .filter_map(|key| key.strip_prefix(&below).map(str::to_owned))
                .collect())
        }

        fn number(&self, at: &str, name: &str) -> Option<u32> {
            match self.get(at, name)? {
                Value::Number(value) => Some(value),
                Value::Text(_) => None,
            }
        }

        fn text(&self, at: &str, name: &str) -> Option<String> {
            match self.get(at, name)? {
                Value::Text(value) => Some(value),
                Value::Number(_) => None,
            }
        }

        fn set_number(&self, at: &str, name: &str, value: u32) -> Result<(), String> {
            self.write(at, name, Value::Number(value))
        }

        fn set_text(&self, at: &str, name: &str, value: &str) -> Result<(), String> {
            self.write(at, name, Value::Text(value.to_owned()))
        }

        fn forget(&self, at: &str, name: &str) -> Result<(), String> {
            if let Some(key) = self.keys.borrow_mut().get_mut(at) {
                key.remove(name);
            }
            Ok(())
        }

        fn remove(&self, at: &str) -> Result<(), String> {
            self.keys.borrow_mut().remove(at);
            Ok(())
        }

        fn remove_empty(&self, at: &str) -> Result<(), String> {
            self.keys
                .borrow_mut()
                .retain(|key, values| key != at || !values.is_empty());
            Ok(())
        }
    }

    const CLOCK: &str = "Clock (DSA).exe";
    const NOTES: &str = "Notes (DSA).exe";

    fn notice() -> &'static Path {
        Path::new(r"C:\Program Files\DSA\dsa-notice.exe")
    }

    #[test]
    fn x_fr35_a_file_name_says_whose_the_program_is() {
        assert_eq!(file_name("Clock", "DSA"), CLOCK);
        assert_eq!(file_name("시계", "DSL"), "시계 (DSL).exe");
    }

    #[test]
    fn x_fr35_what_setup_sets_goes_with_the_removal_and_nothing_else_does() {
        let made = Made::default();
        // Somebody's own: one of another program, and other flags of one of ours.
        let theirs = format!(r"{EXITS}\theirs.exe");
        made.set_text(&theirs, PROGRAM, "theirs-too.exe").unwrap();
        let notes = format!(r"{OPTIONS}\{NOTES}");
        made.set_number(&notes, FLAG, 2).unwrap();
        let before = made.keys.borrow().clone();

        set_in(&made, &[CLOCK, NOTES], notice()).unwrap();
        assert_eq!(made.number(&notes, FLAG), Some(WATCHED | 2));
        let clock = format!(r"{EXITS}\{CLOCK}");
        assert_eq!(made.number(&clock, MODE), Some(STARTS));
        assert_eq!(
            made.text(&clock, PROGRAM).unwrap(),
            r#""C:\Program Files\DSA\dsa-notice.exe" %e"#
        );
        // Again, as an update or a repair does.
        set_in(&made, &[CLOCK, NOTES], notice()).unwrap();

        // Another place of the subsystem's has none of these.
        clear_in(&made, Path::new(r"D:\dsa-notice.exe"), |_| true).unwrap();
        assert!(made.text(&clock, PROGRAM).is_some());
        clear_in(&made, notice(), |it| it == CLOCK).unwrap();
        assert!(made.text(&clock, PROGRAM).is_none());
        assert_eq!(made.number(&notes, FLAG), Some(WATCHED | 2));
        clear_in(&made, notice(), |_| true).unwrap();
        assert_eq!(*made.keys.borrow(), before);
    }

    #[test]
    fn x_fr35_a_setup_that_fails_leaves_nothing_of_it() {
        for writes in 0..8 {
            let made = Made::default();
            made.writes.set(Some(writes));
            assert!(set_in(&made, &[CLOCK, NOTES], notice()).is_err());
            assert!(made.keys.borrow().is_empty(), "after {writes} writes");
        }
        // One that is somebody else's stays, and the other does not come.
        let made = Made::default();
        let notes = format!(r"{EXITS}\{NOTES}");
        made.set_text(&notes, PROGRAM, "theirs.exe").unwrap();
        let before = made.keys.borrow().clone();
        let why = set_in(&made, &[CLOCK, NOTES], notice()).unwrap_err();
        assert!(why.contains("theirs.exe"), "{why}");
        assert_eq!(*made.keys.borrow(), before);
    }

    #[test]
    fn x_fr35_another_build_of_windows_is_to_be_tried_again() {
        let made = Made::default();
        let place = |file: &str| notice().with_file_name(file);
        assert!(notice_in(&made, CLOCK, &place(CLOCK)).is_err());
        set_in(&made, &[CLOCK], notice()).unwrap();
        assert_eq!(
            notice_in(&made, CLOCK, &place(CLOCK)).as_deref(),
            Ok(notice())
        );
        // As Windows' own calls write it.
        let other = Path::new(r"c:\program files\dsa").join(CLOCK);
        assert_eq!(notice_in(&made, CLOCK, &other).as_deref(), Ok(notice()));
        let elsewhere = Path::new(r"D:\DSA").join(CLOCK);
        assert!(notice_in(&made, CLOCK, &elsewhere).is_err());

        made.set_text(BUILD, "CurrentBuildNumber", "26100").unwrap();
        made.set_number(BUILD, "UBR", 34034).unwrap();
        assert!(!is_tried_in(&made, CLOCK));
        let clock = format!(r"{EXITS}\{CLOCK}");
        made.set_text(&clock, SEEN, &build(&made)).unwrap();
        assert!(is_tried_in(&made, CLOCK));
        // A repair keeps it, and an update of Windows does not.
        set_in(&made, &[CLOCK], notice()).unwrap();
        assert!(is_tried_in(&made, CLOCK));
        made.set_number(BUILD, "UBR", 34035).unwrap();
        assert!(!is_tried_in(&made, CLOCK));
    }

    #[test]
    fn x_fr35_why_nobody_hears_of_an_end_is_said() {
        let made = Made::default();
        // A file that is there.
        let there = std::env::current_exe().unwrap();
        let why = |notice: &Path| unheard_in(&made, CLOCK, notice);
        assert!(why(&there).unwrap().contains("setup did not"));
        set_in(&made, &[CLOCK], &there).unwrap();
        assert_eq!(why(&there), None);
        assert!(why(notice()).unwrap().contains("setup did not"));
        let clock = format!(r"{EXITS}\{CLOCK}");
        made.set_number(&clock, MODE, 2).unwrap();
        assert!(why(&there).unwrap().contains("somebody changed"));
        clear_in(&made, &there, |_| true).unwrap();
        set_in(&made, &[CLOCK], notice()).unwrap();
        assert!(why(notice()).unwrap().contains("is not there"));
    }
}
