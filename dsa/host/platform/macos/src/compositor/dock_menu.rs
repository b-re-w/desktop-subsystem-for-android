//! The window host's Dock menu: the app's launcher shortcuts (a messenger's "New chat"),
//! above the Dock's own items, as a launcher shows them on a long press.
//!
//! The shortcuts are the ones the subsystem last wrote into the app's bundle, which its
//! [`DockShortcuts`] reads again each time the menu opens, rather than the copy macOS loaded
//! when the program started, so a shortcut the app published since is there. Choosing one asks
//! the subsystem to start it in the guest, whose task then opens in a window of this program.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use objc2::msg_send;
use objc2::rc::{Allocated, Retained};
use objc2::runtime::{AnyClass, AnyObject, ClassBuilder, Sel};
use objc2::sel;

use dsa_host_core::host_api::HostApiClient;
use dsa_host_unix::socket::UnixLocalConnector;

use super::window_host::BUILD;
use crate::objc::{class, ns_string, string_of};
use crate::shell::app_stubs::shortcuts_in;
use dsx_window::program_names::names;

/// One of an app's shortcuts, as its Dock menu lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DockShortcut {
    /// The guest's ID of the shortcut.
    pub id: String,
    /// What the menu says.
    pub label: String,
}

/// Where an app's shortcuts come from, and how one is started: the subsystem's part of the Dock
/// menu.
pub trait DockShortcuts: Send + Sync {
    /// The shortcuts written into the app's bundle at `bundle` (its folder) now.
    fn listed(&self, bundle: &Path) -> Vec<DockShortcut>;
    /// Starts the shortcut `id`. Called off the main thread.
    fn start(&self, id: &str) -> Result<(), String>;
}

static SOURCE: OnceLock<Box<dyn DockShortcuts>> = OnceLock::new();

/// The shortcuts the menu last showed, by their items' tags.
static SHOWN: Mutex<Vec<DockShortcut>> = Mutex::new(Vec::new());

/// The shortcuts listed in this program's bundle now.
fn shortcuts() -> Vec<DockShortcut> {
    let path = unsafe {
        let Ok(bundle_class) = class(c"NSBundle") else {
            return Vec::new();
        };
        let bundle: *mut AnyObject = msg_send![bundle_class, mainBundle];
        if bundle.is_null() {
            return Vec::new();
        }
        string_of(msg_send![bundle, bundlePath])
    };
    if path.is_empty() {
        return Vec::new();
    }
    SOURCE
        .get()
        .map(|source| source.listed(&PathBuf::from(path)))
        .unwrap_or_default()
}

/// Starts the shortcut `id` of the app, off the main thread.
fn start(id: String) {
    let _ = std::thread::Builder::new()
        .name(names().thread("shortcut"))
        .spawn(move || {
            let Some(source) = SOURCE.get() else {
                return;
            };
            if let Err(why) = source.start(&id) {
                names().log(&format!("the shortcut {id:?} did not start: {why}"));
            }
        });
}
unsafe extern "C-unwind" fn dock_menu(
    _this: &AnyObject,
    _: Sel,
    _app: *mut AnyObject,
) -> *mut AnyObject {
    let built = std::panic::catch_unwind(|| unsafe { build_menu() });
    match built {
        Ok(Some(menu)) => Retained::autorelease_return(menu),
        _ => std::ptr::null_mut(),
    }
}

unsafe extern "C-unwind" fn choose(_this: &AnyObject, _: Sel, sender: *mut AnyObject) {
    if sender.is_null() {
        return;
    }
    let tag: isize = msg_send![sender, tag];
    let chosen = SHOWN.lock().ok().and_then(|shown| {
        usize::try_from(tag)
            .ok()
            .and_then(|at| shown.get(at).cloned())
    });
    if let Some(shortcut) = chosen {
        let _ = std::panic::catch_unwind(|| start(shortcut.id));
    }
}

/// The menu of the shortcuts, or `None` when the app has none.
unsafe fn build_menu() -> Option<Retained<AnyObject>> {
    let listed = shortcuts();
    if listed.is_empty() {
        return None;
    }
    let target = DELEGATE.with(|delegate| delegate.borrow().clone())?;
    let allocated: Allocated<AnyObject> = msg_send![class(c"NSMenu").ok()?, alloc];
    let menu: Option<Retained<AnyObject>> = msg_send![allocated, initWithTitle: &*ns_string("")];
    let menu = menu?;
    for (index, shortcut) in listed.iter().enumerate() {
        let allocated: Allocated<AnyObject> = msg_send![class(c"NSMenuItem").ok()?, alloc];
        let item: Option<Retained<AnyObject>> = msg_send![
            allocated,
            initWithTitle: &*ns_string(&shortcut.label),
            action: Some(sel!(chooseShortcut:)),
            keyEquivalent: &*ns_string("")
        ];
        let Some(item) = item else { continue };
        let _: () = msg_send![&*item, setTarget: &*target];
        let _: () = msg_send![&*item, setTag: index as isize];
        let _: () = msg_send![&*menu, addItem: &*item];
    }
    if let Ok(mut shown) = SHOWN.lock() {
        *shown = listed;
    }
    Some(menu)
}

fn delegate_class() -> Result<&'static AnyClass, String> {
    static CLASS: OnceLock<Result<&'static AnyClass, String>> = OnceLock::new();
    CLASS
        .get_or_init(|| unsafe {
            let mut builder =
                ClassBuilder::new(&names().class("AppWindowDelegate"), class(c"NSObject")?)
                    .ok_or("the window host's application delegate class is already defined")?;
            builder.add_method(
                sel!(applicationDockMenu:),
                dock_menu as unsafe extern "C-unwind" fn(_, _, _) -> _,
            );
            builder.add_method(
                sel!(chooseShortcut:),
                choose as unsafe extern "C-unwind" fn(_, _, _),
            );
            Ok(builder.register())
        })
        .clone()
}

thread_local! {
    /// The application's delegate, which AppKit holds only weakly.
    static DELEGATE: std::cell::RefCell<Option<Retained<AnyObject>>> =
        const { std::cell::RefCell::new(None) };
}

/// Gives the application a delegate whose Dock menu lists the app's shortcuts from `source`,
/// which also starts them. On the main thread, before the application runs.
pub fn install(source: Box<dyn DockShortcuts>) -> Result<(), String> {
    let _ = SOURCE.set(source);
    unsafe {
        let delegate: Option<Retained<AnyObject>> = msg_send![delegate_class()?, new];
        let delegate = delegate.ok_or("no application delegate could be made")?;
        let app: *mut AnyObject = msg_send![class(c"NSApplication")?, sharedApplication];
        let _: () = msg_send![app, setDelegate: &*delegate];
        DELEGATE.with(|held| *held.borrow_mut() = Some(delegate));
    }
    Ok(())
}

/// How long the request to start a shortcut may take.
const TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

/// DSA's shortcuts of `package`: the ones the window manager last wrote into the app's bundle
/// ([`crate::shell::app_stubs::SHORTCUTS_KEY`] in its `Info.plist`), started in Android through
/// the service at `host_api`.
pub struct ServiceShortcuts {
    pub package: String,
    pub host_api: PathBuf,
}

impl DockShortcuts for ServiceShortcuts {
    fn listed(&self, bundle: &Path) -> Vec<DockShortcut> {
        std::fs::read_to_string(bundle.join("Contents/Info.plist"))
            .map(|plist| {
                shortcuts_in(&plist)
                    .into_iter()
                    .map(|shortcut| DockShortcut {
                        id: shortcut.id,
                        label: shortcut.label,
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    fn start(&self, id: &str) -> Result<(), String> {
        let mut connector = UnixLocalConnector {
            path: self.host_api.clone(),
        };
        HostApiClient::connect(&mut connector, BUILD, TIMEOUT)
            .and_then(|mut client| client.launch_shortcut(&self.package, id))
            .map_err(|e| format!("{e} (of {})", self.package))
    }
}
