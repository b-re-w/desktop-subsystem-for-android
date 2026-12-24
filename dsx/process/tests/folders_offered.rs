//! A kernel's process has the files of the folders that a program beside its container offers,
//! over the place that program listens at, and has them no more once they are taken away.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use dsx_files::file_share::ninep::errno;
use dsx_files::folder::{Connect, Folders, Offered, EVERY_DRIVE, FILE, FOLDER, READ, WRITE};
use dsx_process::link_listener::{connect_passing, Carries, LinkListener};

struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Scratch {
        // A socket's path is short on every host.
        let folder = std::env::temp_dir().join(format!("dsx-off-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        Scratch(std::fs::canonicalize(folder).unwrap())
    }

    fn place(&self) -> String {
        if cfg!(windows) {
            let name = self.0.file_name().unwrap().to_string_lossy();
            format!(r"\\.\pipe\{name}")
        } else {
            self.0.join("place").display().to_string()
        }
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The folders of a kernel's process that `offered` gives it.
fn followed(offered: &Arc<Offered>, scratch: &Scratch) -> Folders {
    let place = scratch.place();
    let mut listener = LinkListener::bind(&place, Carries::Bytes, None).unwrap();
    let offered = Arc::clone(offered);
    std::thread::spawn(move || {
        while let Ok(connection) = listener.accept_passing() {
            let offered = Arc::clone(&offered);
            std::thread::spawn(move || offered.serve(connection));
        }
    });
    let folders = Folders::new(&[]).unwrap();
    folders
        .follow(Connect::new(move || connect_passing(&place)))
        .unwrap();
    folders
}

#[test]
fn x_fr21_a_folder_comes_and_goes_while_the_kernel_runs() {
    let scratch = Scratch::new("live");
    let work = scratch.0.join("work");
    std::fs::create_dir(&work).unwrap();
    std::fs::write(work.join("a.txt"), "the host's").unwrap();
    let offered = Arc::new(Offered::new());
    offered.add("first", &work).unwrap();
    let folders = followed(&offered, &scratch);

    // One that was there already, and one that comes now.
    let first = folders.find("first").unwrap();
    assert_eq!(folders.find("work"), Err(errno::ENOENT));
    offered.add("work", &work).unwrap();
    let shared = folders.find("work").unwrap();
    assert_ne!(first, shared);

    let mut bytes = [0; 32];
    let (open, about) = folders.open(shared, b"/a.txt", READ | WRITE).unwrap();
    assert_eq!(about.size, 10);
    assert_eq!(folders.read(open, 0, &mut bytes), Ok(10));
    assert_eq!(&bytes[..10], b"the host's");
    assert_eq!(folders.write(open, 0, b"The"), Ok(3));
    folders.resize(open, 3).unwrap();
    assert_eq!(std::fs::read(work.join("a.txt")).unwrap(), b"The");
    folders.make(shared, b"/b.txt", FILE).unwrap();
    folders.rename(shared, b"/b.txt", b"/c.txt", true).unwrap();
    assert!(work.join("c.txt").exists());
    assert_eq!(folders.look(shared, b"/b.txt"), Err(errno::ENOENT));
    assert_eq!(folders.look(shared, b"/../a.txt"), Err(errno::ENOENT));

    // Taken away: neither the folder nor the file that was open in it is reached.
    assert!(offered.remove("work"));
    assert_eq!(folders.find("work"), Err(errno::ENOENT));
    assert_eq!(folders.look(shared, b"/a.txt"), Err(errno::EIO));
    assert_eq!(folders.open(shared, b"/a.txt", READ), Err(errno::EIO));
    assert_eq!(folders.read(open, 0, &mut bytes), Err(errno::EIO));
    assert_eq!(folders.write(open, 0, b"x"), Err(errno::EIO));
    assert!(folders.look(first, b"/a.txt").is_ok());

    // Given again, it is another folder: the guest's old mount does not come back to life.
    offered.add("work", &work).unwrap();
    assert_ne!(folders.find("work"), Ok(shared));
    assert_eq!(folders.look(shared, b"/a.txt"), Err(errno::EIO));
}

#[test]
fn x_fr21_the_drives_are_offered_as_one_folder() {
    let scratch = Scratch::new("drives");
    let offered = Arc::new(Offered::new());
    offered.add("drives", Path::new(EVERY_DRIVE)).unwrap();
    let folders = followed(&offered, &scratch);
    let drives = folders.find("drives").unwrap();
    let (open, _) = folders.open(drives, b"/", READ).unwrap();
    let mut names = vec![0; 16 << 10];
    let listed = folders.list(open, 0, &mut names).unwrap();
    // A host's own disk is a drive on Windows alone; elsewhere there may be none.
    assert!(listed > 0 || !cfg!(windows));
    assert_eq!(folders.space(drives, b"/"), Ok((0, 0)));
    assert!(folders.make(drives, b"/x", FOLDER).is_err());
}
