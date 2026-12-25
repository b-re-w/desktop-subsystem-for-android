//! The host's terminal: a shell in the user's guest that a subsystem's command line opens
//! (`dsa shell`, `dsl shell`), and the profiles that open it from the host's terminal program.
//!
//! What every subsystem and every host shares lives here; a subsystem adds only what its guest
//! is (who the shell runs as, how its messages cross to the guest), and a host only where its
//! terminal program finds the profiles (`terminal.mingw.rs`, `terminal.macos.rs`).
//!
//! - The session rules: [`ShellSpec`] says what a shell runs, with a terminal of its own or on
//!   pipes; [`ShellHub`] keeps the shells a guest has open by the id the host chose, and passes
//!   each one's output and exit code to whoever holds it; [`Shell`] sends input, size changes
//!   and the end of input as [`ShellMessage`]s, and hangs the shell up when dropped;
//!   [`wait_until_running`] starts a stopped guest and waits, on its state's changes, until it
//!   runs.
//! - The profiles: [`profile`] makes one from a product name, a label, a command and an icon;
//!   [`fragment_json`] writes them as the JSON a terminal program's fragment extension reads.
//! - The path rule between host and guest, as `wslpath` is for WSL: [`to_guest_path`] and
//!   [`to_host_path`] over the places a [`PathPlaces`] names.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use dsx_protocol::queue::{self, Bell, Receiver, Sender};

use crate::session::SessionState;

#[cfg(windows)]
#[path = "terminal.mingw.rs"]
pub mod host;
#[cfg(target_os = "macos")]
#[path = "terminal.macos.rs"]
pub mod host;

/// The exit code of a shell that could not start or lost its guest, as a shell reports a
/// command it could not run.
pub const NOT_STARTED: i32 = 127;

/// The terminal size a shell gets when the client cannot say: the classic 24 by 80.
pub const DEFAULT_ROWS: u16 = 24;
pub const DEFAULT_COLS: u16 = 80;

/// How long a shell waits for a stopped guest to start: a cold boot on a slow computer, with
/// room to spare.
pub const START_WAIT: Duration = Duration::from_secs(5 * 60);

/// What a shell runs and how.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShellSpec {
    /// The program and its arguments, run as they are with no shell syntax in between; empty
    /// for an interactive shell.
    pub command: Vec<String>,
    pub rows: u16,
    pub cols: u16,
    /// Whether the shell gets a terminal of its own (the client is a terminal). Without one,
    /// standard output and standard error stay apart and bytes pass unchanged.
    pub pty: bool,
}

impl ShellSpec {
    /// The size the guest is asked for: a size of zero (a client that could not read its
    /// own) is the default size, since a terminal of no rows shows nothing.
    pub fn size(&self) -> (u16, u16) {
        (
            if self.rows == 0 {
                DEFAULT_ROWS
            } else {
                self.rows
            },
            if self.cols == 0 {
                DEFAULT_COLS
            } else {
                self.cols
            },
        )
    }
}

/// A terminal size from the wire, in character cells.
pub fn cell_count(cells: u32) -> u16 {
    u16::try_from(cells).unwrap_or(u16::MAX)
}

/// What a shell does, as its guest says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShellEvent {
    Output {
        data: Vec<u8>,
        stderr: bool,
    },
    /// The shell ended with this code; `error` says why one never started or was lost.
    Exited {
        code: i32,
        error: Option<String>,
    },
}

/// What the host says to a running shell.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShellMessage {
    /// Bytes for its standard input, control characters included: the guest's terminal makes
    /// them its signals, as a local terminal does.
    Input(Vec<u8>),
    /// The host's terminal changed size; the guest's terminal follows.
    Resize { rows: u16, cols: u16 },
    /// Standard input ended.
    EndInput,
    /// The host's terminal went away: the shell is hung up.
    HangUp,
}

/// Sends a message to shell `id` in its guest, as the subsystem carries it.
pub type MessageSink = Box<dyn Fn(u64, ShellMessage) -> Result<(), String> + Send + Sync>;

/// The shells a guest has open.
#[derive(Default)]
pub struct ShellHub {
    next: AtomicU64,
    open: Mutex<HashMap<u64, Sender<ShellEvent>>>,
}

impl ShellHub {
    pub fn new() -> ShellHub {
        ShellHub::default()
    }

    /// Registers a new shell and returns its id and where its events arrive.
    pub fn register(&self) -> (u64, Receiver<ShellEvent>) {
        let id = self.next.fetch_add(1, Ordering::Relaxed) + 1;
        let (tx, rx) = queue::channel();
        self.lock().insert(id, tx);
        (id, rx)
    }

    /// Forgets a shell; what its guest still says about it is dropped.
    pub fn forget(&self, id: u64) {
        self.lock().remove(&id);
    }

    pub fn len(&self) -> usize {
        self.lock().len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Shell `id` wrote `data`.
    pub fn output(&self, id: u64, data: Vec<u8>, stderr: bool) {
        if let Some(tx) = self.lock().get(&id) {
            let _ = tx.send(ShellEvent::Output { data, stderr });
        }
    }

    /// Shell `id` ended.
    pub fn exited(&self, id: u64, code: i32, error: Option<String>) {
        if let Some(tx) = self.lock().remove(&id) {
            let _ = tx.send(ShellEvent::Exited { code, error });
        }
    }

    /// Ends every open shell: the guest stopped or its channel was lost.
    pub fn end_all(&self, why: &str) {
        let open: Vec<_> = self.lock().drain().collect();
        for (_, tx) in open {
            let _ = tx.send(ShellEvent::Exited {
                code: NOT_STARTED,
                error: Some(why.to_string()),
            });
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<u64, Sender<ShellEvent>>> {
        self.open.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// One shell open in a guest. Dropping it hangs the shell up, unless it has ended.
pub struct Shell {
    id: u64,
    events: Receiver<ShellEvent>,
    sink: MessageSink,
    forget: Box<dyn Fn(u64) + Send + Sync>,
    ended: bool,
}

impl Shell {
    /// A shell registered as `id` and already opened; `sink` carries its messages and `forget`
    /// takes it out of its hub.
    pub fn new(
        id: u64,
        events: Receiver<ShellEvent>,
        sink: MessageSink,
        forget: Box<dyn Fn(u64) + Send + Sync>,
    ) -> Shell {
        Shell {
            id,
            events,
            sink,
            forget,
            ended: false,
        }
    }

    pub fn id(&self) -> u64 {
        self.id
    }

    /// Where the shell's output and its end arrive.
    pub fn events(&self) -> &Receiver<ShellEvent> {
        &self.events
    }

    pub fn input(&self, data: Vec<u8>) -> Result<(), String> {
        (self.sink)(self.id, ShellMessage::Input(data))
    }

    pub fn resize(&self, rows: u16, cols: u16) -> Result<(), String> {
        (self.sink)(self.id, ShellMessage::Resize { rows, cols })
    }

    pub fn end_input(&self) -> Result<(), String> {
        (self.sink)(self.id, ShellMessage::EndInput)
    }

    /// Notes that the shell has ended (or never opened), so dropping it sends nothing.
    pub fn ended(&mut self) {
        self.ended = true;
    }
}

impl Drop for Shell {
    fn drop(&mut self) {
        (self.forget)(self.id);
        if !self.ended {
            let _ = (self.sink)(self.id, ShellMessage::HangUp);
        }
    }
}

/// A guest's lifecycle as a shell needs it: its state, a start, and a bell its state changes
/// ring.
pub trait GuestToWake {
    fn state(&self) -> SessionState;
    fn start(&self);
    fn ring_on_change(&self, bell: &Bell);
    /// Why it last stopped, if it says.
    fn last_reason(&self) -> Option<String>;
}

/// Whether a shell can be opened in a guest in `state`. A frozen guest counts: the message
/// that opens the shell thaws it.
pub fn runs(state: SessionState) -> bool {
    matches!(
        state,
        SessionState::Active | SessionState::Dozing | SessionState::Frozen
    )
}

/// Starts `guest` when it is stopped, and waits at most `limit` until it runs, waking only
/// when its state changes, never on a timer.
pub fn wait_until_running(guest: &dyn GuestToWake, limit: Duration) -> Result<(), String> {
    if runs(guest.state()) {
        return Ok(());
    }
    let bell = Bell::new();
    guest.ring_on_change(&bell);
    if guest.state() == SessionState::Stopped {
        guest.start();
    }
    let deadline = Instant::now() + limit;
    let mut seen = 0;
    let mut started = false;
    loop {
        let state = guest.state();
        if runs(state) {
            return Ok(());
        }
        if state != SessionState::Stopped {
            started = true;
        } else if started {
            return Err(guest
                .last_reason()
                .unwrap_or_else(|| "the guest stopped while it started".into()));
        }
        if Instant::now() >= deadline {
            return Err(format!(
                "the guest did not finish starting within {} seconds",
                limit.as_secs()
            ));
        }
        if !bell.wait_until(&mut seen, Some(deadline)) {
            return Err("the service is stopping".into());
        }
    }
}

/// One profile in the host's terminal program.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminalProfile {
    /// The name in the terminal's new tab list.
    pub name: String,
    /// The program and its arguments.
    pub command: Vec<String>,
    pub icon: String,
    pub starting_folder: String,
}

/// What a profile's name begins with; the other of the two follows in parentheses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NameBegins {
    /// `product (label)`, for a label that starts with a trademark that may not lead a name.
    Product,
    /// `label (product)`, for a label that is itself the name people look for.
    Label,
}

/// A profile named by `product` and `label` as `begins` says, or `product` alone for an empty
/// label.
pub fn profile(
    begins: NameBegins,
    product: &str,
    label: &str,
    command: Vec<String>,
    icon: &str,
    starting_folder: &str,
) -> TerminalProfile {
    TerminalProfile {
        name: match begins {
            _ if label.is_empty() => product.to_string(),
            NameBegins::Product => format!("{product} ({label})"),
            NameBegins::Label => format!("{label} ({product})"),
        },
        command,
        icon: icon.to_string(),
        starting_folder: starting_folder.to_string(),
    }
}

/// Quotes one argument for a command line split as the C runtime splits it: quotes around one
/// with a space, a tab or a quote, and the backslashes before a quote doubled.
pub fn quote_argument(argument: &str) -> String {
    if !argument.is_empty() && !argument.contains([' ', '\t', '"']) {
        return argument.to_string();
    }
    let mut quoted = String::from("\"");
    let mut backslashes = 0;
    for c in argument.chars() {
        match c {
            '\\' => backslashes += 1,
            '"' => {
                quoted.push_str(&"\\".repeat(backslashes * 2 + 1));
                quoted.push('"');
                backslashes = 0;
            }
            _ => {
                quoted.push_str(&"\\".repeat(backslashes));
                quoted.push(c);
                backslashes = 0;
            }
        }
    }
    quoted.push_str(&"\\".repeat(backslashes * 2));
    quoted.push('"');
    quoted
}

/// A command line from a program and its arguments, quoted by [`quote_argument`].
pub fn command_line(command: &[String]) -> String {
    command
        .iter()
        .map(|a| quote_argument(a))
        .collect::<Vec<_>>()
        .join(" ")
}

fn json_string(text: &str) -> String {
    let mut out = String::from("\"");
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// The profiles as the JSON a terminal program's fragment extension reads:
/// `{"profiles": [...]}` with `name`, `commandline`, `icon` and `startingDirectory`.
pub fn fragment_json(profiles: &[TerminalProfile]) -> String {
    let items: Vec<String> = profiles
        .iter()
        .map(|p| {
            format!(
                "    {{\n      \"name\": {},\n      \"commandline\": {},\n      \"icon\": {},\n      \"startingDirectory\": {}\n    }}",
                json_string(&p.name),
                json_string(&command_line(&p.command)),
                json_string(&p.icon),
                json_string(&p.starting_folder)
            )
        })
        .collect();
    format!("{{\n  \"profiles\": [\n{}\n  ]\n}}\n", items.join(",\n"))
}

/// A folder of the host's user that can be shared with the guest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SharedFolder {
    /// Its name as the guest shows it.
    pub name: String,
    /// Its path on the host.
    pub host: String,
    pub sharing: Sharing,
}

/// Whether the guest can reach a folder now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Sharing {
    On,
    Off,
    /// The settings that say so could not be read, and why.
    Unknown(String),
}

impl SharedFolder {
    /// An error unless the folder is shared: a path to one that is not leads nowhere on the
    /// other side.
    fn reachable(&self) -> Result<(), String> {
        match &self.sharing {
            Sharing::On => Ok(()),
            Sharing::Off => Err(format!(
                "sharing is off for the folder {} ({}), so the guest cannot reach it; turn its \
                 sharing on in the settings first",
                self.name, self.host
            )),
            Sharing::Unknown(why) => Err(format!(
                "whether the folder {} ({}) is shared with the guest cannot be read: {why}",
                self.name, self.host
            )),
        }
    }
}

/// The host's paths a guest path can be reached by.
#[derive(Debug, Clone, Default)]
pub struct PathPlaces {
    /// Where the host shows the guest's whole file tree, if it does (`\\dsx\Android`).
    pub view_root: Option<String>,
    /// Where the guest sees the host's shared folders; the first is the one paths are given
    /// in, the others are other names of the same folder.
    pub shared_roots: Vec<String>,
    /// The folders that can be shared, and whether each one is.
    pub shared: Vec<SharedFolder>,
    /// The host's path separator.
    pub separator: char,
}

/// Whether the host parts folders with a backslash, and names its files as Windows does: a slash
/// parts them too, case makes no difference, and some letters are in no name. On any other host a
/// backslash is a letter of a name like the rest.
fn as_windows(separator: char) -> bool {
    separator == '\\'
}

/// What parts folders in a path of a host with this separator.
fn separators(separator: char) -> &'static [char] {
    if as_windows(separator) {
        &['/', '\\']
    } else {
        &['/']
    }
}

/// A host path as where it starts, which is how many separators it begins with (none in `C:\a`
/// and in a relative path, two in `\\dsx\Android`), and its names.
fn split_host(path: &str, separator: char) -> (usize, Vec<&str>) {
    let parts = separators(separator);
    // Two at the start are a computer's name on Windows, and one like any other elsewhere.
    let most = if as_windows(separator) { 2 } else { 1 };
    let begins = path.chars().take_while(|c| parts.contains(c)).count();
    let names = path.split(parts).filter(|p| !p.is_empty()).collect();
    (begins.min(most), names)
}

/// `letter` as Windows compares names: a small letter and its capital are one, in any script. A
/// letter whose capital has another small letter (the long s, the dotless i) stays itself, so two
/// names that Windows keeps apart are never one here.
fn fold(letter: char) -> char {
    let only = |mut letters: std::char::ToUppercase| letters.next().filter(|_| letters.len() == 0);
    match only(letter.to_uppercase()) {
        Some(capital) if capital.to_lowercase().eq([letter]) => capital,
        _ => letter,
    }
}

fn same_name(a: &str, b: &str, fold_case: bool) -> bool {
    a == b || (fold_case && a.chars().map(fold).eq(b.chars().map(fold)))
}

fn under<'a>(path: &'a [&'a str], root: &[&str], fold_case: bool) -> Option<&'a [&'a str]> {
    (path.len() >= root.len()
        && path
            .iter()
            .zip(root)
            .all(|(a, b)| same_name(a, b, fold_case)))
    .then(|| &path[root.len()..])
}

/// The names below `root` in the host's `path`, when it is there.
fn under_host<'a>(
    path: &'a (usize, Vec<&'a str>),
    root: &str,
    separator: char,
) -> Option<&'a [&'a str]> {
    let (begins, root) = split_host(root, separator);
    (path.0 == begins)
        .then(|| under(&path.1, &root, as_windows(separator)))
        .flatten()
}

/// Refuses a path with a `..`: it can lead out of the folder the path is matched to, where the
/// other side has another file or none.
fn refuse_parent(path: &str, names: &[&str]) -> Result<(), String> {
    match names.contains(&"..") {
        true => Err(format!("{path} has a .. in it; give the path without it")),
        false => Ok(()),
    }
}

/// Refuses a guest's name that a host like Windows has no file for: it would read the name as
/// another path, or drop a part of it, and open another file.
fn allowed_on_host(path: &str, name: &str, separator: char) -> Result<(), String> {
    if !as_windows(separator) {
        return Ok(());
    }
    let letter = name
        .chars()
        .find(|c| c.is_control() || "\\:*?\"<>|".contains(*c));
    let why = if let Some(letter) = letter {
        format!("{letter:?} is in no file name there")
    } else if name.ends_with(['.', ' ']) {
        "a file name there does not end with a dot or a space".to_owned()
    } else if dsx_files::safe_paths::is_device_name(name.split('.').next().unwrap_or("").trim_end())
    {
        "that name is a device's there".to_owned()
    } else {
        return Ok(());
    };
    Err(format!("the host has no path for {path}: {name:?}: {why}"))
}

/// The guest's path for the host's `path`: a shared folder's file under the first shared
/// root, a path in the guest's tree as it is. An error says the guest cannot reach it.
pub fn to_guest_path(path: &str, places: &PathPlaces) -> Result<String, String> {
    let parts = split_host(path, places.separator);
    refuse_parent(path, &parts.1)?;
    if let Some(root) = &places.view_root {
        if let Some(rest) = under_host(&parts, root, places.separator) {
            return Ok(format!("/{}", rest.join("/")));
        }
    }
    if let Some(shared_root) = places.shared_roots.first() {
        for folder in &places.shared {
            if let Some(rest) = under_host(&parts, &folder.host, places.separator) {
                folder.reachable()?;
                let mut guest = format!("{}/{}", shared_root.trim_end_matches('/'), folder.name);
                for part in rest {
                    guest.push('/');
                    guest.push_str(part);
                }
                return Ok(guest);
            }
        }
    }
    Err(format!(
        "{path} is not in a folder the guest can reach; share the folder with it first"
    ))
}

/// The host's path for the guest's `path`: a shared folder's file in that folder on the host,
/// anything else in the guest's tree as the host shows it. An error says why the host has none,
/// also for a name that no file of the host can have.
pub fn to_host_path(path: &str, places: &PathPlaces) -> Result<String, String> {
    if !path.starts_with('/') {
        return Err(format!("{path} is not an absolute path in the guest"));
    }
    let parts: Vec<&str> = path
        .split('/')
        .filter(|p| !p.is_empty() && *p != ".")
        .collect();
    refuse_parent(path, &parts)?;
    let on_host = |root: &str, names: &[&str]| {
        let mut host = root.to_owned();
        for name in names {
            allowed_on_host(path, name, places.separator)?;
            if !host.ends_with(separators(places.separator)) {
                host.push(places.separator);
            }
            host.push_str(name);
        }
        Ok(host)
    };
    for prefix in &places.shared_roots {
        let root: Vec<&str> = prefix.split('/').filter(|p| !p.is_empty()).collect();
        if let Some((name, rest)) = under(&parts, &root, false).and_then(|rest| rest.split_first())
        {
            if let Some(folder) = places.shared.iter().find(|f| f.name == *name) {
                folder.reachable()?;
                return on_host(&folder.host, rest);
            }
        }
    }
    match &places.view_root {
        Some(root) => on_host(root, &parts),
        None => Err(format!("the host does not show {path}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn places() -> PathPlaces {
        PathPlaces {
            view_root: Some(r"\\dsx\Android".into()),
            shared_roots: vec!["/sdcard/Host".into(), "/storage/emulated/0/Host".into()],
            shared: vec![
                SharedFolder {
                    name: "Documents".into(),
                    host: r"C:\Users\me\Documents".into(),
                    sharing: Sharing::On,
                },
                SharedFolder {
                    name: "Pictures".into(),
                    host: r"C:\Users\me\Pictures".into(),
                    sharing: Sharing::Off,
                },
            ],
            separator: '\\',
        }
    }

    #[test]
    fn fr46_a_profile_names_the_product_first() {
        let name = |begins, product, label| profile(begins, product, label, vec![], "i", "~").name;
        assert_eq!(
            name(NameBegins::Product, "DSA", "Android 17"),
            "DSA (Android 17)"
        );
        assert_eq!(name(NameBegins::Product, "DSL", ""), "DSL");
        assert_eq!(name(NameBegins::Label, "DSL", ""), "DSL");
    }

    #[test]
    fn fr46_a_profile_names_the_label_first_when_the_subsystem_says_so() {
        let p = profile(
            NameBegins::Label,
            "DSL",
            "Ubuntu 24.04 LTS",
            vec![],
            "i",
            "~",
        );
        assert_eq!(p.name, "Ubuntu 24.04 LTS (DSL)");
    }

    #[test]
    fn fr46_the_fragment_names_the_profile_and_its_quoted_command() {
        let p = profile(
            NameBegins::Product,
            "DSA",
            "Android 17",
            vec![
                r"C:\Program Files\DSA\dsa.exe".into(),
                "shell".into(),
                "--android".into(),
                "17".into(),
            ],
            r"C:\Program Files\DSA\dsa.exe",
            "%USERPROFILE%",
        );
        let text = fragment_json(&[p]);
        assert!(text.contains(r#""name": "DSA (Android 17)""#));
        assert!(text.contains(
            r#""commandline": "\"C:\\Program Files\\DSA\\dsa.exe\" shell --android 17""#
        ));
        assert!(text.contains(r#""startingDirectory": "%USERPROFILE%""#));
    }

    #[test]
    fn fr46_arguments_are_quoted_as_the_c_runtime_splits_them() {
        assert_eq!(quote_argument("plain"), "plain");
        assert_eq!(quote_argument(""), "\"\"");
        assert_eq!(quote_argument(r#"a "b""#), r#""a \"b\"""#);
        assert_eq!(quote_argument(r"C:\a b\"), r#""C:\a b\\""#);
    }

    #[test]
    fn fr46_shell_events_go_to_their_shell_and_end_with_the_exit_code() {
        let hub = ShellHub::new();
        let (id, events) = hub.register();
        hub.output(id, b"hi".to_vec(), false);
        hub.exited(id, 1, None);
        assert_eq!(
            events.try_recv().unwrap(),
            ShellEvent::Output {
                data: b"hi".to_vec(),
                stderr: false
            }
        );
        assert_eq!(
            events.try_recv().unwrap(),
            ShellEvent::Exited {
                code: 1,
                error: None
            }
        );
        assert!(hub.is_empty());
    }

    #[test]
    fn fr46_a_lost_guest_ends_every_shell() {
        let hub = ShellHub::new();
        let (_, events) = hub.register();
        hub.end_all("stopped");
        assert!(matches!(
            events.try_recv().unwrap(),
            ShellEvent::Exited {
                code: NOT_STARTED,
                ..
            }
        ));
    }

    #[test]
    fn fr46_dropping_a_shell_hangs_it_up() {
        let sent = std::sync::Arc::new(Mutex::new(Vec::new()));
        let hub = std::sync::Arc::new(ShellHub::new());
        let (id, events) = hub.register();
        let shell = Shell::new(
            id,
            events,
            Box::new({
                let sent = sent.clone();
                move |_, message| {
                    sent.lock().unwrap().push(message);
                    Ok(())
                }
            }),
            Box::new({
                let hub = hub.clone();
                move |id| hub.forget(id)
            }),
        );
        shell.resize(40, 120).unwrap();
        drop(shell);
        assert_eq!(
            *sent.lock().unwrap(),
            [
                ShellMessage::Resize {
                    rows: 40,
                    cols: 120
                },
                ShellMessage::HangUp
            ]
        );
        assert!(hub.is_empty());
    }

    #[test]
    fn fr46_a_zero_size_is_the_default_terminal() {
        let spec = ShellSpec {
            command: vec![],
            rows: 0,
            cols: 0,
            pty: true,
        };
        assert_eq!(spec.size(), (DEFAULT_ROWS, DEFAULT_COLS));
    }

    struct Fake {
        state: Mutex<SessionState>,
        bell: Mutex<Option<Bell>>,
    }

    impl GuestToWake for Fake {
        fn state(&self) -> SessionState {
            *self.state.lock().unwrap()
        }
        fn start(&self) {
            *self.state.lock().unwrap() = SessionState::Active;
            if let Some(bell) = &*self.bell.lock().unwrap() {
                bell.ring();
            }
        }
        fn ring_on_change(&self, bell: &Bell) {
            *self.bell.lock().unwrap() = Some(bell.clone());
        }
        fn last_reason(&self) -> Option<String> {
            None
        }
    }

    #[test]
    fn fr46_a_stopped_guest_is_started_before_its_shell_opens() {
        let guest = Fake {
            state: Mutex::new(SessionState::Stopped),
            bell: Mutex::new(None),
        };
        wait_until_running(&guest, Duration::from_secs(5)).unwrap();
        assert_eq!(guest.state(), SessionState::Active);
    }

    #[test]
    fn fr46_host_paths_map_to_shared_folders_and_the_guest_tree() {
        let p = places();
        assert_eq!(
            to_guest_path(r"C:\Users\me\Documents\a\b.txt", &p).unwrap(),
            "/sdcard/Host/Documents/a/b.txt"
        );
        assert_eq!(
            to_guest_path(r"\\dsx\Android\data\local\tmp", &p).unwrap(),
            "/data/local/tmp"
        );
        assert!(to_guest_path(r"D:\elsewhere", &p).is_err());
    }

    #[test]
    fn fr46_a_folder_whose_sharing_is_off_has_no_path_on_the_other_side() {
        let mut p = places();
        for refused in [
            to_guest_path(r"C:\Users\me\Pictures\a.png", &p),
            to_host_path("/sdcard/Host/Pictures/a.png", &p),
        ] {
            let why = refused.unwrap_err();
            assert!(why.contains("sharing is off"), "{why}");
        }
        p.shared[1].sharing = Sharing::Unknown("no service".into());
        let why = to_guest_path(r"C:\Users\me\Pictures\a.png", &p).unwrap_err();
        assert!(why.contains("no service"), "{why}");
    }

    #[test]
    fn fr46_guest_paths_map_back_to_the_host() {
        let p = places();
        assert_eq!(
            to_host_path("/storage/emulated/0/Host/Documents/a.txt", &p).unwrap(),
            r"C:\Users\me\Documents\a.txt"
        );
        assert_eq!(
            to_host_path("/system/bin/sh", &p).unwrap(),
            r"\\dsx\Android\system\bin\sh"
        );
        assert!(to_host_path("relative", &p).is_err());
    }

    /// The places of a host whose separator is a slash, with one shared folder.
    fn posix_places(folder: &str) -> PathPlaces {
        PathPlaces {
            view_root: None,
            shared_roots: vec!["/mnt/host".into()],
            shared: vec![SharedFolder {
                name: "me".into(),
                host: folder.into(),
                sharing: Sharing::On,
            }],
            separator: '/',
        }
    }

    #[test]
    fn fr46_a_backslash_is_a_letter_of_a_name_where_the_host_has_it_so() {
        let p = posix_places("/home/me");
        assert_eq!(
            to_guest_path(r"/home/me/a\b", &p).unwrap(),
            r"/mnt/host/me/a\b"
        );
        assert_eq!(
            to_host_path(r"/mnt/host/me/a\b", &p).unwrap(),
            r"/home/me/a\b"
        );
        assert!(to_guest_path(r"/home\me/a", &p).is_err());
        // A folder's own name may end with one, and hold what Windows does not allow.
        let p = posix_places("/home/me\\");
        assert_eq!(
            to_host_path("/mnt/host/me/a:b?", &p).unwrap(),
            "/home/me\\/a:b?"
        );
        assert_eq!(
            to_guest_path("/home/me\\/a:b?", &p).unwrap(),
            "/mnt/host/me/a:b?"
        );
        assert!(to_guest_path("/home/me/a", &p).is_err());
    }

    #[test]
    fn fr46_a_slash_parts_folders_on_windows_too() {
        assert_eq!(
            to_guest_path("C:/Users/me/Documents/a/b.txt", &places()).unwrap(),
            "/sdcard/Host/Documents/a/b.txt"
        );
    }

    #[test]
    fn fr46_a_guest_name_that_windows_does_not_allow_has_no_path_there() {
        for name in [
            r"a\b", "a:b", "a*", "a?", "a\"", "<a", "a>", "a|b", "a\u{1}", "a.", "a ", "NUL",
            "con.txt",
        ] {
            for folder in ["/sdcard/Host/Documents", "/data/local/tmp"] {
                let path = format!("{folder}/{name}/file");
                let why = to_host_path(&path, &places()).unwrap_err();
                assert!(why.contains("no path for"), "{why}");
            }
        }
        assert!(to_host_path("/data/console/.hidden", &places()).is_ok());
    }

    #[test]
    fn fr46_windows_folds_case_in_every_script_and_other_hosts_in_none() {
        let mut p = places();
        p.shared[0].host = r"C:\Users\Émile\Документы".into();
        assert_eq!(
            to_guest_path(r"c:\users\éMILE\ДОКУМЕНТЫ\a.txt", &p).unwrap(),
            "/sdcard/Host/Documents/a.txt"
        );
        // The Kelvin sign and the long s are letters of their own there.
        p.shared[0].host = r"C:\ks".into();
        assert!(to_guest_path("C:\\\u{212a}s\\a", &p).is_err());
        assert!(to_guest_path("C:\\k\u{17f}\\a", &p).is_err());
        assert!(to_guest_path("/home/Me/a", &posix_places("/home/me")).is_err());
    }

    #[test]
    fn fr46_a_path_that_starts_elsewhere_or_leads_out_of_its_folder_is_refused() {
        let p = places();
        for path in [
            r"C:\Users\me\Documents\..\secret",
            r"dsx\Android\data",
            r"\Users\me\Documents\a",
        ] {
            assert!(to_guest_path(path, &p).is_err(), "{path}");
        }
        assert!(to_host_path("/sdcard/Host/Documents/../../a", &p).is_err());
        assert!(to_guest_path("home/me/a", &posix_places("/home/me")).is_err());
        assert_eq!(
            to_host_path("/sdcard/Host/Documents/./a", &p).unwrap(),
            r"C:\Users\me\Documents\a"
        );
    }

    #[test]
    fn fr46_a_shared_folder_that_is_a_whole_drive_keeps_its_separator() {
        let mut p = places();
        p.shared[0].host = r"D:\".into();
        let host = |path: &str| to_host_path(path, &p).unwrap();
        assert_eq!(host("/sdcard/Host/Documents"), r"D:\");
        assert_eq!(host("/sdcard/Host/Documents/a"), r"D:\a");
        assert_eq!(
            to_host_path("/mnt/host/me/a", &posix_places("/")).unwrap(),
            "/a"
        );
    }
}
