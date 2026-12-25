//! The user's shared folders and the kernel's container: Android uses the files, and nobody's
//! access to any of them is changed.
#![cfg(windows)]

use std::collections::BTreeMap;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use dsa_host_core::file_share::{PlainShareHost, Sharing};
use dsa_host_core::hosted_boot::shared_folder;
use dsa_host_core::kernel_shares::KernelShares;
use dsa_host_windows::folder_access::access_list;
use dsa_host_windows::pipe::{current_user_sid, pipe_path, Inside, LinkForm, LinkListener};
use dsx_files::folder::{Connect, Folders, FILE, FOLDER, READ, WRITE};
use dsx_process::contain::Container;
use dsx_process::link_listener::{connect_passing, Keeper};

const TEST: &str = "fr29_sharing_changes_nobodys_access_to_the_users_files";
/// Set for the run of the test that is in the container: the pipe, and the folder on the host.
const PIPE: &str = "DSA_TEST_SHARES_PIPE";
const HOST_FOLDER: &str = "DSA_TEST_SHARES_FOLDER";

/// Who may use each file and folder at `path` and below it, as Windows says it.
fn access_lists(path: &Path, into: &mut BTreeMap<PathBuf, String>) {
    into.insert(path.to_owned(), access_list(path).unwrap());
    if path.is_dir() {
        for entry in std::fs::read_dir(path).unwrap() {
            access_lists(&entry.unwrap().path(), into);
        }
    }
}

fn all_lists(path: &Path) -> BTreeMap<PathBuf, String> {
    let mut lists = BTreeMap::new();
    access_lists(path, &mut lists);
    lists
}

/// What the kernel's process does with the folder, in the container.
fn as_the_kernel() {
    let place = std::env::var(PIPE).unwrap();
    let there = PathBuf::from(std::env::var(HOST_FOLDER).unwrap());
    let folders = Folders::new(&[]).unwrap();
    folders
        .follow(Connect::new(move || connect_passing(&place, Keeper::User)))
        .unwrap();
    let documents = folders.find(&shared_folder("Documents")).unwrap();
    assert!(folders.find(&shared_folder("Pictures")).is_err());

    let (old, about) = folders
        .open(documents, b"/deep/deeper/old.txt", READ | WRITE)
        .unwrap();
    let mut bytes = [0; 16];
    assert_eq!(folders.read(old, 0, &mut bytes), Ok(about.size as usize));
    assert_eq!(&bytes[..about.size as usize], b"old");
    assert_eq!(folders.write(old, 0, b"new"), Ok(3));
    folders.make(documents, b"/made", FOLDER).unwrap();
    folders.make(documents, b"/made/file", FILE).unwrap();
    let (made, _) = folders.open(documents, b"/made/file", WRITE).unwrap();
    assert_eq!(folders.write(made, 0, b"Android's"), Ok(9));
    folders
        .rename(documents, b"/a.txt", b"/b.txt", false)
        .unwrap();

    // Only what it is given: the folder itself is closed to it.
    let refused = std::fs::read(there.join("b.txt")).unwrap_err();
    assert_eq!(refused.kind(), ErrorKind::PermissionDenied);
}

#[test]
fn fr29_sharing_changes_nobodys_access_to_the_users_files() {
    if std::env::var_os(PIPE).is_some() {
        return as_the_kernel();
    }
    let name = format!("dsa-test-shares-{}", std::process::id());
    let container_name = format!("dsa.test.shares.{}", std::process::id());
    let root = std::env::temp_dir().join(&name);
    let (documents, beside) = (root.join("Documents"), root.join("beside"));
    std::fs::create_dir_all(documents.join("deep").join("deeper")).unwrap();
    std::fs::create_dir_all(&beside).unwrap();
    std::fs::write(documents.join("a.txt"), "a").unwrap();
    std::fs::write(documents.join("deep/deeper/old.txt"), "old").unwrap();
    let before = all_lists(&root);

    let container = Container::open(&container_name).unwrap();
    let sid = Container::identity(&container_name).unwrap();
    let listener = LinkListener::bind(
        &name,
        &current_user_sid().unwrap(),
        Some(Inside {
            session: dsa_host_windows::compositor::current_session(),
            container: &sid,
        }),
        LinkForm::Bytes,
    )
    .unwrap();
    let shares = KernelShares::new();
    shares.follow(&Sharing {
        on: true,
        folders: vec!["Documents".into()],
    });
    let host = PlainShareHost {
        folders: vec![("Documents".into(), documents.clone())],
        location: "Host".into(),
    };
    let sharing = shares
        .begin(Arc::new(host), listener, LinkListener::accept_passing)
        .unwrap();
    assert_eq!(
        all_lists(&root),
        before,
        "sharing changed who may use a file"
    );

    let program = std::env::current_exe().unwrap();
    let programs = program.parent().unwrap();
    container.admit(programs).unwrap();
    // The only test of this program, so nothing else reads the environment meanwhile.
    std::env::set_var(PIPE, pipe_path(&name));
    std::env::set_var(HOST_FOLDER, &documents);
    let ended = container
        .start(&program, &["--exact", TEST])
        .and_then(|inside| inside.wait());
    container.dismiss(programs).unwrap();
    let used = all_lists(&root);
    shares.follow(&Sharing::default());
    let after = all_lists(&root);
    drop(sharing);
    Container::remove(&container_name).unwrap();
    assert_eq!(ended.unwrap(), 0, "the run inside the container failed");

    // A file made in the folder has the list any program of the user's gives it there.
    std::fs::create_dir(beside.join("made")).unwrap();
    std::fs::write(beside.join("made/file"), "the user's").unwrap();
    let expected: BTreeMap<_, _> = (before.into_iter())
        .map(|(path, list)| match path == documents.join("a.txt") {
            true => (documents.join("b.txt"), list),
            false => (path, list),
        })
        .chain(["made", "made/file"].map(|made| {
            let list = access_list(&beside.join(made)).unwrap();
            (documents.join(made), list)
        }))
        .collect();
    assert_eq!(
        used, expected,
        "what Android wrote changed who may use a file"
    );
    assert_eq!(after, expected, "unsharing changed who may use a file");
    assert!(after.values().all(|list| !list.contains(&sid)));
    let read = |path: &str| std::fs::read(documents.join(path)).unwrap();
    assert_eq!(read("deep/deeper/old.txt"), b"new");
    assert_eq!(read("made/file"), b"Android's");
    std::fs::remove_dir_all(&root).unwrap();
}
