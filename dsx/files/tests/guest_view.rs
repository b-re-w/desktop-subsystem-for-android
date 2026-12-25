//! The guest's file tree as the host sees it: the host's requests are made with the serving
//! program's own rights, so the kernel refuses what that user may not do, and what the host
//! makes keeps the guest's owner and mode.

#![cfg(target_os = "linux")]

use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use dsx_files::guest_view::{
    errno, open, serve, Change, Client, Guests, Places, REMOVE_FOLDER, ROOT,
};

/// A guest's tree in a folder of its own: a system folder only its owner could change, an app
/// data folder its user cannot open, and shared storage it reads and writes.
struct Tree {
    root: PathBuf,
}

impl Tree {
    fn new(name: &str) -> Tree {
        let root =
            std::env::temp_dir().join(format!("dsx-guest-view-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for folder in ["system/etc", "data/data/app", "media/0/Download"] {
            std::fs::create_dir_all(root.join(folder)).unwrap();
        }
        std::fs::write(root.join("system/etc/hosts"), "127.0.0.1 localhost\n").unwrap();
        std::fs::write(root.join("data/data/app/secret"), "no").unwrap();
        mode(&root.join("system/etc/hosts"), 0o444);
        mode(&root.join("system/etc"), 0o555);
        mode(&root.join("system"), 0o555);
        mode(&root.join("data"), 0o000);
        Tree { root }
    }

    fn places(&self) -> Places {
        Places {
            root: self.root.clone(),
            instead: vec![("sdcard".into(), self.root.join("media/0"))],
        }
    }

    fn client(&self) -> Client<UnixStream> {
        let (host, guest) = UnixStream::pair().unwrap();
        let places = self.places();
        std::thread::spawn(move || serve(guest, places));
        Client::connect(host, "test").unwrap()
    }
}

impl Drop for Tree {
    fn drop(&mut self) {
        for folder in ["system", "system/etc", "data"] {
            mode(&self.root.join(folder), 0o755);
        }
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn mode(path: &Path, bits: u32) {
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(bits)).unwrap();
}

/// The kernel lets its superuser past every mode, so these hold only for another user, as the
/// guest's serving program is.
fn as_superuser() -> bool {
    // SAFETY: no arguments, no failure.
    unsafe { libc::geteuid() == 0 }
}

#[test]
fn fr29_guest_files_open_by_path_with_the_guests_rules() {
    if as_superuser() {
        eprintln!("skipped: the superuser passes every mode, and the guest's program is not one");
        return;
    }
    let tree = Tree::new("rules");
    let mut guest = tree.client();

    // The system is read: its file opens and gives its content.
    let hosts = guest.walk(&["system", "etc", "hosts"]).unwrap();
    guest.open(hosts, open::READ).unwrap();
    assert_eq!(
        guest.read(hosts, 0, 4096).unwrap(),
        b"127.0.0.1 localhost\n"
    );
    guest.clunk(hosts).unwrap();
    // It is not written, changed or added to.
    let hosts = guest.walk(&["system", "etc", "hosts"]).unwrap();
    assert_eq!(guest.open(hosts, open::WRITE), Err(errno::EACCES));
    guest.clunk(hosts).unwrap();
    let etc = guest.walk(&["system", "etc"]).unwrap();
    assert_eq!(
        guest.create(etc, "new", open::WRITE, 0o644),
        Err(errno::EACCES)
    );
    assert_eq!(guest.unlink(etc, "hosts", 0), Err(errno::EACCES));
    guest.clunk(etc).unwrap();

    // App data does not open, not even to be listed or walked into.
    let data = guest.walk(&["data"]).unwrap();
    assert_eq!(guest.open(data, open::READ), Err(errno::EACCES));
    guest.clunk(data).unwrap();
    assert_eq!(
        guest.walk(&["data", "data", "app", "secret"]),
        Err(errno::EACCES)
    );

    // Shared storage is read and written, and what is made there is the guest's user's, with
    // the mode the host asked for.
    let download = guest.walk(&["sdcard", "Download"]).unwrap();
    guest
        .create(download, "note.txt", open::WRITE, 0o660)
        .unwrap();
    assert_eq!(
        guest.write(download, 0, b"saved from the host").unwrap(),
        19
    );
    guest.clunk(download).unwrap();
    let saved = tree.root.join("media/0/Download/note.txt");
    assert_eq!(std::fs::read(&saved).unwrap(), b"saved from the host");
    let metadata = std::fs::metadata(&saved).unwrap();
    // SAFETY: no arguments, no failure.
    assert_eq!(metadata.uid(), unsafe { libc::geteuid() });
    assert_eq!(metadata.mode() & 0o777 & 0o660, metadata.mode() & 0o777);

    // The host sees the same owner and mode the guest does.
    let note = guest.walk(&["sdcard", "Download", "note.txt"]).unwrap();
    let attr = guest.getattr(note).unwrap();
    assert_eq!((attr.uid, attr.mode), (metadata.uid(), metadata.mode()));
    assert_eq!(attr.size, 19);
    guest
        .setattr(
            note,
            Change {
                mode: Some(0o600),
                ..Change::default()
            },
        )
        .unwrap();
    assert_eq!(std::fs::metadata(&saved).unwrap().mode() & 0o777, 0o600);
    guest.clunk(note).unwrap();
}

#[test]
fn fr29_the_top_lists_the_whole_tree_and_the_places_that_stand_for_another() {
    let tree = Tree::new("top");
    let mut guest = tree.client();
    let top = guest.clone_fid(dsx_files::guest_view::ROOT).unwrap();
    guest.open(top, open::READ).unwrap();
    let mut names = Vec::new();
    let mut offset = 0;
    loop {
        let entries = guest.readdir(top, offset).unwrap();
        let Some(last) = entries.last() else { break };
        offset = last.next;
        names.extend(entries.into_iter().map(|e| (e.name, e.folder)));
    }
    names.sort();
    assert_eq!(
        names,
        [
            ("data".to_string(), true),
            ("media".to_string(), true),
            ("sdcard".to_string(), true),
            ("system".to_string(), true),
        ]
    );
}

#[test]
fn fr29_folders_are_made_moved_and_removed_in_shared_storage() {
    let tree = Tree::new("folders");
    let mut guest = tree.client();
    let storage = guest.walk(&["sdcard"]).unwrap();
    guest.mkdir(storage, "Album", 0o770).unwrap();
    guest.rename(storage, "Album", storage, "Trip").unwrap();
    assert!(tree.root.join("media/0/Trip").is_dir());
    // A folder removed as a file is refused: Linux says EISDIR, POSIX allows EPERM.
    assert!(matches!(
        guest.unlink(storage, "Download", 0),
        Err(errno::EISDIR | errno::EPERM)
    ));
    guest.unlink(storage, "Trip", REMOVE_FOLDER).unwrap();
    assert!(!tree.root.join("media/0/Trip").exists());
    let space = guest.statfs(storage).unwrap();
    assert!(space.block > 0 && space.blocks > 0);
}

#[test]
fn fr29_a_name_that_leaves_its_folder_is_refused() {
    let tree = Tree::new("names");
    let mut guest = tree.client();
    assert_eq!(guest.walk(&[".."]), Err(errno::EINVAL));
    assert_eq!(guest.walk(&["sdcard", "a/b"]), Err(errno::EINVAL));
    let storage = guest.walk(&["sdcard"]).unwrap();
    assert_eq!(
        guest.create(storage, "..", open::WRITE, 0o644),
        Err(errno::EINVAL)
    );
}

#[test]
fn fr29_the_host_is_told_when_the_guest_is_gone() {
    let (host, guest) = UnixStream::pair().unwrap();
    let tree = Tree::new("gone");
    let places = tree.places();
    let server = std::thread::spawn(move || serve(guest, places));
    let mut client = Client::connect(host.try_clone().unwrap(), "test").unwrap();
    host.shutdown(std::net::Shutdown::Both).unwrap();
    let _ = server.join();
    assert_eq!(client.walk(&["sdcard"]), Err(errno::ENOTCONN));
}

#[test]
fn fr29_a_request_for_a_starting_guests_files_waits_for_its_server() {
    let tree = Tree::new("start");
    let guests = Guests::new(Box::new(|_| true), Duration::from_secs(30));
    // The guest's server connects once it booted, while the request waits.
    let connect = |guests: &Arc<Guests>| {
        let (host, guest) = UnixStream::pair().unwrap();
        let places = tree.places();
        std::thread::spawn(move || serve(guest, places));
        let guests = Arc::clone(guests);
        std::thread::spawn(move || guests.offer("S-1-5-21-1", Box::new(host)).unwrap());
    };
    connect(&guests);
    let server = guests.of("S-1-5-21-1").unwrap();
    let space = server.lock().unwrap().statfs(ROOT).unwrap();
    assert!(space.block > 0);
    let again = guests.of("S-1-5-21-1").unwrap();
    assert!(Arc::ptr_eq(&server, &again));
    assert!(guests
        .latest()
        .is_some_and(|latest| Arc::ptr_eq(&latest, &server)));

    // A guest that is gone is forgotten, and its next server takes its place.
    guests.gone("S-1-5-21-1", &server);
    connect(&guests);
    let next = guests.of("S-1-5-21-1").unwrap();
    assert!(!Arc::ptr_eq(&server, &next));
}

#[test]
fn x_fr22_a_server_that_runs_on_demand_ends_when_nothing_is_open() {
    let tree = Tree::new("demand");
    let (ended, ends) = std::sync::mpsc::channel();
    let guests = Guests::on_demand(Box::new(|_| true), Duration::from_secs(30));
    let (host, guest) = UnixStream::pair().unwrap();
    let places = tree.places();
    std::thread::spawn(move || {
        let _ = serve(guest, places);
        ended.send(()).unwrap();
    });
    guests.offer("S-1-5-21-3", Box::new(host)).unwrap();
    let (one, two) = (
        guests.of("S-1-5-21-3").unwrap(),
        guests.of("S-1-5-21-3").unwrap(),
    );
    drop(one);
    guests.unused("S-1-5-21-3");
    assert!(guests.latest().is_some());
    drop(two);
    guests.unused("S-1-5-21-3");
    ends.recv().unwrap();
    assert!(guests.latest().is_none());
}

#[test]
fn nfr1_a_server_nothing_uses_ends_at_rest_and_the_next_request_has_it_start_again() {
    let tree = Tree::new("rest");
    let (ended, ends) = std::sync::mpsc::channel();
    let start = {
        let places = tree.places();
        move |guests: &Arc<Guests>| {
            let (host, guest) = UnixStream::pair().unwrap();
            let (places, ended) = (places.clone(), ended.clone());
            std::thread::spawn(move || {
                let _ = serve(guest, places);
                let _ = ended.send(());
            });
            guests.offer("S-1-5-21-4", Box::new(host)).unwrap();
        }
    };
    let asked = Arc::new(Mutex::new(0));
    let slot = Arc::new(std::sync::OnceLock::<std::sync::Weak<Guests>>::new());
    let guests = {
        let (asked, slot, start) = (Arc::clone(&asked), Arc::clone(&slot), start.clone());
        Guests::until_rest(
            Box::new(|_| true),
            Box::new(move |_| {
                *asked.lock().unwrap() += 1;
                start(&slot.get().unwrap().upgrade().unwrap());
            }),
            Duration::from_secs(30),
        )
    };
    slot.set(Arc::downgrade(&guests)).unwrap();

    // It starts with the guest, unasked, and stays when a file is closed.
    start(&guests);
    let open = guests.of("S-1-5-21-4").unwrap();
    guests.unused("S-1-5-21-4");
    // Something of the guest's is open, so a rest leaves it.
    guests.at_rest("S-1-5-21-4");
    assert!(guests.latest().is_some());
    assert_eq!(*asked.lock().unwrap(), 0);

    drop(open);
    guests.at_rest("S-1-5-21-4");
    ends.recv().unwrap();
    assert!(guests.latest().is_none());

    let next = guests.of("S-1-5-21-4").unwrap();
    assert!(next.lock().unwrap().statfs(ROOT).unwrap().block > 0);
    guests.of("S-1-5-21-4").unwrap();
    assert_eq!(*asked.lock().unwrap(), 1, "once for each rest");
}

#[test]
fn nfr1_a_server_that_does_not_come_after_a_rest_is_asked_for_again() {
    let tree = Tree::new("asked");
    let asked = Arc::new(Mutex::new(0));
    let guests = {
        let asked = Arc::clone(&asked);
        Guests::until_rest(
            Box::new(|_| true),
            Box::new(move |_| *asked.lock().unwrap() += 1),
            Duration::from_millis(20),
        )
    };
    let (host, guest) = UnixStream::pair().unwrap();
    let places = tree.places();
    std::thread::spawn(move || serve(guest, places));
    guests.offer("S-1-5-21-5", Box::new(host)).unwrap();
    guests.at_rest("S-1-5-21-5");
    for times in 1..=2 {
        assert_eq!(guests.of("S-1-5-21-5").err(), Some(errno::ENOTCONN));
        assert_eq!(*asked.lock().unwrap(), times);
    }
}

#[test]
fn fr29_reaching_a_stopped_guests_files_does_not_start_it() {
    let asked = Arc::new(Mutex::new(Vec::<String>::new()));
    let seen = Arc::clone(&asked);
    let guests = Guests::new(
        Box::new(move |user| {
            seen.lock().unwrap().push(user.to_string());
            false
        }),
        Duration::from_secs(30),
    );
    assert_eq!(guests.of("S-1-5-21-2").err(), Some(errno::ENOTCONN));
    assert_eq!(*asked.lock().unwrap(), ["S-1-5-21-2"]);
}
