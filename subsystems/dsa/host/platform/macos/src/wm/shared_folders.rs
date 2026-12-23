//! The user's folders that their Android shows, held by the window manager.
//!
//! macOS asks the user before a program opens Documents, Downloads or Desktop, and what they
//! answer is for that program alone. So one program opens these folders, for as long as the user is
//! signed in: this one, which has a bundle of its own that the question and System Settings name.
//! It opens the files for Android's kernel ([`dsa_host_core::kernel_shares`]), and tells the service
//! which folders it may open ([`dsa_host_core::folder_keeper`]).
//!
//! macOS asks once. What the user allows after they refused, they allow in System Settings, so the
//! folders are looked at again when the user leaves it: no notice says what changed there.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread;

use dsa_host_core::folder_keeper::{serve, FolderKeeper};
use dsa_host_core::kernel_shares::KernelSharing;
use dsa_host_unix::socket::UnixLocalConnector;
use dsa_host_unix::socket_starts::SocketStarts;
use dsa_transport::{AcceptAgain, Closer, Connection, Listener, Stop, TransportError};
use dsx_files::folder::Passing;
use dsx_kernel::links::{listening_again, Listening};
use dsx_process::link_listener::{Carries, LinkListener};

use super::hosts::connect;
use super::log;
use super::workspace::{observe, News, Observer};
use crate::devices::shared_folders::MacFolders;

/// The build the window manager names itself by on the local API for the folders.
const BUILD: &str = concat!("dsa-wm folders ", env!("CARGO_PKG_VERSION"));

/// System Settings, by the name it has had since it was System Preferences.
const SYSTEM_SETTINGS: &str = "com.apple.systempreferences";

/// Whether macOS lets this program into the folder at `path`. Where macOS has not asked the user
/// yet, it asks now, and this returns once they answered.
fn allowed(path: &Path) -> bool {
    let read = std::fs::read_dir(path).and_then(|mut names| names.next().transpose());
    // EPERM is the consent's own answer; the file's rights say EACCES.
    !matches!(read, Err(why) if why.raw_os_error() == Some(libc::EPERM))
}

/// Takes the connections of the kernel that runs now alone: the service says which process it is.
struct KernelOnly {
    listener: LinkListener,
    host_api: PathBuf,
}

impl KernelOnly {
    fn accept_files(&mut self) -> Result<Passing, TransportError> {
        let host_api = &self.host_api;
        self.listener.accept_passing_of(&mut |process| {
            let known = connect(host_api).and_then(|mut service| {
                let known = service.is_kernel_process(process);
                known.map_err(|why| why.to_string())
            });
            known.unwrap_or_else(|why| {
                log(&format!(
                    "shared folders: whether process {process} is Android's kernel cannot be \
                     told, so it is given nothing: {why}"
                ));
                false
            })
        })
    }
}

impl Listener for KernelOnly {
    fn accept(
        &mut self,
        timeout: Option<std::time::Duration>,
    ) -> Result<Box<dyn Connection>, TransportError> {
        self.listener.accept(timeout)
    }

    fn closer(&self) -> Closer {
        self.listener.closer()
    }

    fn watch_accept_again(&mut self, again: Closer) -> AcceptAgain {
        self.listener.watch_accept_again(again)
    }
}

/// What the folders are offered with, for as long as they are.
struct Offers {
    _sharing: KernelSharing,
    /// Says to the kernel's process that this program is there.
    _listening: Option<Listening>,
}

/// Offers `keeper`'s folders at `place` to each kernel that runs from now on, and to one that runs
/// already.
fn offer(
    keeper: &FolderKeeper,
    home: &Path,
    place: &Path,
    host_api: PathBuf,
) -> Result<Offers, String> {
    if let Some(folder) = place.parent() {
        std::fs::create_dir_all(folder)
            .map_err(|why| format!("creating {}: {why}", folder.display()))?;
    }
    let name = place.to_str().ok_or("the socket's path is not text")?;
    let listener = LinkListener::bind(name, Carries::Bytes, None)
        .map_err(|why| format!("{name} cannot be listened at: {why}"))?;
    let host = MacFolders {
        home: home.to_owned(),
    };
    let sharing = keeper.shares().begin(
        Arc::new(host),
        KernelOnly { listener, host_api },
        KernelOnly::accept_files,
    )?;
    let ready = keeper.clone();
    let listening = match listening_again(name) {
        // A kernel that runs comes for the folders now, and has them once it followed.
        Ok(listening) => {
            sharing.when_followed(move || ready.ready());
            Some(listening)
        }
        // None runs. The next one has the folders before Android looks for them.
        Err(_) => {
            ready.ready();
            None
        }
    };
    Ok(Offers {
        _sharing: sharing,
        _listening: listening,
    })
}

/// Holds the folders of the user whose home is `home` until `stop`, from threads of its own.
/// Without them the rest of the window manager goes on, and Android shows none.
pub fn hold(home: PathBuf, place: PathBuf, host_api: PathBuf, stop: Stop) {
    let host = MacFolders { home: home.clone() };
    let keeper = FolderKeeper::new(Arc::new(host), Arc::new(allowed));
    let offers = match offer(&keeper, &home, &place, host_api.clone()) {
        Ok(offers) => offers,
        Err(why) => {
            log(&format!("Android shows no shared folder: {why}"));
            return;
        }
    };
    let left: Vec<Observer> = [News::Deactivated, News::Terminated]
        .into_iter()
        .filter_map(|news| {
            let keeper = keeper.clone();
            let observed = observe(news, move |app| {
                if app == Some(SYSTEM_SETTINGS) {
                    keeper.look_again();
                }
            });
            let unheard = |why| {
                log(&format!(
                    "a folder the user allows in System Settings is shared only when the \
                     settings are saved again: {why}"
                ))
            };
            observed.map_err(unheard).ok()
        })
        .collect();
    let started = thread::Builder::new()
        .name("dsa-wm-folders".into())
        .spawn(move || {
            let _held = (offers, left);
            serve(
                &mut UnixLocalConnector {
                    path: host_api.clone(),
                },
                &mut SocketStarts::new(host_api),
                BUILD,
                &keeper,
                &stop,
                Arc::new(log),
            );
        });
    if let Err(why) = started {
        log(&format!(
            "could not start the shared folders' thread: {why}"
        ));
    }
}
