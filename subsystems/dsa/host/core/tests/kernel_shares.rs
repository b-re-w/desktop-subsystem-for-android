//! The user's shared folders where Android's kernel is a program of the host: noted while none
//! runs, and offered to one that does.
#![cfg(any(windows, target_os = "linux", target_os = "macos"))]

use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;

use dsa_host_core::file_share::ninep::errno;
use dsa_host_core::file_share::{PlainShareHost, Sharing};
use dsa_host_core::hosted_boot::shared_folder;
use dsa_host_core::kernel_shares::{KernelShares, KernelSharing};
use dsx_files::folder::{Connect, Folders, READ, WRITE};
use dsx_process::link_listener::{connect_passing, Carries, Keeper, LinkListener};

/// The user's folders in a folder of the test's own, which goes with it.
struct User {
    root: PathBuf,
    starts: AtomicU32,
}

impl User {
    fn new(name: &str) -> User {
        // A socket's path is short on every host.
        let root = std::env::temp_dir().join(format!("dsa-ks-{}-{name}", std::process::id()));
        for folder in ["Documents", "Pictures"] {
            std::fs::create_dir_all(root.join(folder)).unwrap();
            std::fs::write(root.join(folder).join("a.txt"), folder).unwrap();
        }
        User {
            root,
            starts: AtomicU32::new(0),
        }
    }

    fn host(&self) -> PlainShareHost {
        PlainShareHost {
            folders: ["Documents", "Pictures"]
                .map(|name| (name.to_owned(), self.root.join(name)))
                .into(),
            location: "Host".into(),
        }
    }

    /// Starts a kernel's process as far as its folders go.
    fn start(&self, shares: &Arc<KernelShares>) -> (KernelSharing, Folders) {
        let number = self.starts.fetch_add(1, Ordering::Relaxed);
        let place = match cfg!(windows) {
            true => {
                let name = self.root.file_name().unwrap().to_string_lossy();
                format!(r"\\.\pipe\{name}-{number}")
            }
            false => self.root.join(format!("s{number}")).display().to_string(),
        };
        let listener = LinkListener::bind(&place, Carries::Bytes, None).unwrap();
        let sharing = shares
            .begin(
                Arc::new(self.host()),
                listener,
                LinkListener::accept_passing,
            )
            .unwrap();
        let folders = Folders::new(&[]).unwrap();
        folders
            .follow(Connect::new(move || connect_passing(&place, Keeper::User)))
            .unwrap();
        (sharing, folders)
    }
}

impl Drop for User {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn sharing(folders: &[&str]) -> Sharing {
    Sharing {
        on: !folders.is_empty(),
        folders: folders.iter().map(|name| name.to_string()).collect(),
    }
}

/// The folders the guest can mount.
fn mountable(folders: &Folders) -> Vec<&'static str> {
    dsa_host_core::file_share::FOLDERS
        .into_iter()
        .filter(|name| folders.find(&shared_folder(name)).is_ok())
        .collect()
}

#[test]
fn fr29_the_kernel_has_the_folders_that_are_shared_as_they_come_and_go() {
    let user = User::new("live");
    let shares = KernelShares::new();
    // What the setting said before the kernel started, and no kernel to wait for.
    shares.follow(&sharing(&["Pictures"]));
    shares.follow(&sharing(&["Documents", "Music"]));
    let (_sharing, folders) = user.start(&shares);
    // This user has no Music.
    assert_eq!(mountable(&folders), ["Documents"]);

    let documents = folders.find(&shared_folder("Documents")).unwrap();
    let (open, _) = folders.open(documents, b"/a.txt", READ | WRITE).unwrap();
    assert_eq!(folders.write(open, 0, b"d"), Ok(1));
    assert_eq!(
        std::fs::read(user.root.join("Documents/a.txt")).unwrap(),
        b"documents"
    );

    shares.follow(&sharing(&["Documents", "Pictures"]));
    assert_eq!(mountable(&folders), ["Documents", "Pictures"]);
    // What stays shared is not disturbed.
    assert_eq!(folders.write(open, 0, b"D"), Ok(1));

    shares.follow(&sharing(&["Pictures"]));
    assert_eq!(mountable(&folders), ["Pictures"]);
    assert_eq!(folders.write(open, 0, b"x"), Err(errno::EIO));
    shares.follow(&sharing(&[]));
    assert!(mountable(&folders).is_empty());
}

#[test]
fn fr29_the_folders_end_with_the_kernel_and_the_next_one_has_them() {
    let user = User::new("next");
    let shares = KernelShares::new();
    shares.follow(&sharing(&["Documents"]));
    let (first, folders) = user.start(&shares);
    let documents = folders.find(&shared_folder("Documents")).unwrap();
    drop(first);
    assert!(folders.open(documents, b"/a.txt", READ).is_err());
    // Nobody is there to wait for.
    shares.follow(&sharing(&["Pictures"]));
    let (_second, folders) = user.start(&shares);
    assert_eq!(mountable(&folders), ["Pictures"]);
}

/// Starting a kernel opens none of the folders: one on a computer that is off holds nothing up
/// but who asks for a file there, and one that comes later is there from then on.
#[test]
fn fr29_a_shared_folder_is_looked_at_first_when_android_opens_a_file_there() {
    let user = User::new("late");
    std::fs::rename(user.root.join("Documents"), user.root.join("away")).unwrap();
    let shares = KernelShares::new();
    shares.follow(&sharing(&["Documents"]));
    let (_sharing, folders) = user.start(&shares);
    let documents = folders.find(&shared_folder("Documents")).unwrap();
    assert_eq!(folders.look(documents, b"/a.txt"), Err(errno::ENOENT));
    std::fs::rename(user.root.join("away"), user.root.join("Documents")).unwrap();
    assert_eq!(folders.look(documents, b"/a.txt").unwrap().size, 9);
}

/// A program that begins to hold the folders while Android runs says that one is shared only once
/// the kernel has it: the guest mounts it when it hears so.
#[test]
fn fr29_a_folder_is_shared_only_once_the_kernel_that_runs_has_it() {
    use dsa_host_core::folder_keeper::FolderKeeper;
    use dsa_host_core::held_folders::FolderState::{Refused, Shared, Waiting};
    use std::sync::mpsc::channel;

    let user = User::new("keeper");
    let (looks, looked) = channel();
    let look = Arc::new(move |path: &std::path::Path| {
        let _ = looks.send(());
        path.ends_with("Documents")
    });
    let keeper = FolderKeeper::new(Arc::new(user.host()), look);
    keeper.want(vec!["Documents".into(), "Pictures".into()]);
    for _ in 0..2 {
        looked.recv().unwrap();
    }
    let of = |documents, pictures| {
        vec![
            ("Documents".to_string(), documents),
            ("Pictures".to_string(), pictures),
        ]
    };
    let until = |wanted| {
        while keeper.states() != wanted {
            std::thread::yield_now();
        }
    };
    until(of(Waiting, Refused));

    let (sharing, folders) = user.start(keeper.shares());
    let (told, followed) = channel();
    let ready = keeper.clone();
    sharing.when_followed(move || {
        ready.ready();
        let _ = told.send(());
    });
    followed.recv().unwrap();
    assert_eq!(keeper.states(), of(Shared, Refused));
    assert_eq!(mountable(&folders), ["Documents"]);

    // No longer shared, the kernel has it no more.
    keeper.want(vec!["Pictures".into()]);
    assert!(mountable(&folders).is_empty());
}
