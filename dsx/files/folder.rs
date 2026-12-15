//! Folders of the host that the guest's kernel shows as a file system of its own.
//!
//! The kernel asks for a file by the folder's name and the path below it, and the host answers
//! with its own file calls: there is no server, no message and no copy kept here. What the
//! signed-in user may not open, the guest may not either.
//!
//! A path never leaves its folder. Each name on it is checked ([`check_name`]), and what was
//! opened is asked where it really is, after every link was followed. It is asked of the open
//! file and not of the path, so nothing can be put in its place in between.

use std::collections::HashMap;
use std::fs::File;
use std::io;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use crate::file_share::ninep::{check_name, errno, errno_of};

#[cfg(windows)]
#[path = "folder.mingw.rs"]
mod host;
#[cfg(target_os = "linux")]
#[path = "folder.linux.rs"]
mod host;

/// Why a call failed: one of Linux's error numbers, which is what the guest is told.
pub type Errno = u32;

/// What a file is.
pub const FILE: u32 = 1;
pub const FOLDER: u32 = 2;

/// What the host says of a file, laid out as the guest's kernel reads it.
///
/// `id` and `born` together name the file as long as it exists, whatever it is called: the
/// host gives an id again after a file is gone, but not with the same moment it was made.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[repr(C)]
pub struct About {
    pub id: u64,
    /// When the file was made, read and changed, in nanoseconds since 1970.
    pub born: i64,
    pub read: i64,
    pub changed: i64,
    pub size: u64,
    /// [`FILE`] or [`FOLDER`].
    pub kind: u32,
    /// How many names the file has.
    pub links: u32,
    /// 1 when the host lets nobody write it.
    pub read_only: u32,
    pub unused: u32,
}

/// One name in a folder.
#[derive(Debug, Clone)]
struct Entry {
    id: u64,
    kind: u32,
    name: String,
}

/// How long an entry is before its name, in what [`Folders::list`] writes.
const ENTRY: usize = 16;

struct Shared {
    name: String,
    path: PathBuf,
    /// Where the host says the folder is, as it says it of an open file.
    real: PathBuf,
}

struct Open {
    file: File,
    folder: usize,
    path: PathBuf,
    /// A folder's names as they were when the reading of them began.
    entries: Mutex<Vec<Entry>>,
}

/// The folders one kernel has, and the files it has open in them.
pub struct Folders {
    shared: Vec<Shared>,
    open: Mutex<HashMap<u64, Arc<Open>>>,
    next: AtomicU64,
}

impl Folders {
    /// `folders` are what the guest calls each folder, and where it is on the host.
    pub fn new(folders: &[(String, PathBuf)]) -> io::Result<Self> {
        let shared = folders
            .iter()
            .map(|(name, path)| {
                let path = std::path::absolute(path)?;
                let file = host::open(&path, host::For::Looking)?;
                Ok(Shared {
                    name: name.clone(),
                    real: host::real_path(&file)?,
                    path,
                })
            })
            .collect::<io::Result<_>>()?;
        Ok(Self {
            shared,
            open: Mutex::new(HashMap::new()),
            next: AtomicU64::new(1),
        })
    }

    /// The number of the folder `name`.
    pub fn find(&self, name: &str) -> Result<usize, Errno> {
        self.shared
            .iter()
            .position(|shared| shared.name == name)
            .ok_or(errno::ENOENT)
    }

    /// What the host says of the file at `path` in folder `folder`. A path is the names from
    /// the folder, each after a `/`; the folder itself is `/`.
    pub fn look(&self, folder: usize, path: &[u8]) -> Result<About, Errno> {
        let path = self.below(folder, path)?;
        self.at(folder, &path, host::For::Looking)
            .map(|(_, about)| about)
    }

    /// Opens the file or folder at `path` in `folder` to read it. The number stands for it
    /// until [`Folders::close`].
    pub fn open(&self, folder: usize, path: &[u8]) -> Result<(u64, About), Errno> {
        let path = self.below(folder, path)?;
        let (file, about) = self.at(folder, &path, host::For::Reading)?;
        let number = self.next.fetch_add(1, Ordering::Relaxed);
        let open = Open {
            file,
            folder,
            path,
            entries: Mutex::new(Vec::new()),
        };
        self.files().insert(number, Arc::new(open));
        Ok((number, about))
    }

    pub fn close(&self, open: u64) {
        let gone = self.files().remove(&open);
        // The host closes the file here, after the lock.
        drop(gone);
    }

    /// What the host says of an open file, also after its name is gone.
    pub fn about(&self, open: u64) -> Result<About, Errno> {
        host::about(&self.known(open)?.file).map_err(number_of)
    }

    /// Reads from byte `at` of an open file, until `into` is full or the file ends.
    pub fn read(&self, open: u64, at: u64, into: &mut [u8]) -> Result<usize, Errno> {
        let open = self.known(open)?;
        let mut done = 0;
        while done < into.len() {
            match host::read_at(&open.file, at + done as u64, &mut into[done..]) {
                Ok(0) => break,
                Ok(read) => done += read,
                Err(why) if why.kind() == io::ErrorKind::Interrupted => {}
                // What was read already is the guest's; it meets the error when it goes on.
                Err(_) if done > 0 => break,
                Err(why) => return Err(number_of(why)),
            }
        }
        Ok(done)
    }

    /// Writes the names of an open folder from number `from` on into `into`, as many as fit,
    /// and returns how many bytes they took: 0 after the last. Each is its id (8 bytes), its
    /// kind and the length of its name (4 bytes each), and the name, and begins at a multiple
    /// of 8. Names are read from the host when `from` is 0.
    ///
    /// Left out is what the guest could not open: a name that is not one, what leads out of
    /// the folder, and what is neither a file nor a folder.
    pub fn list(&self, open: u64, from: u64, into: &mut [u8]) -> Result<usize, Errno> {
        let open = self.known(open)?;
        let mut entries = open.entries.lock().unwrap_or_else(|held| held.into_inner());
        if from == 0 {
            *entries = host::names(&open.file, &open.path)
                .map_err(number_of)?
                .into_iter()
                .filter_map(|found| self.entry(&open, found))
                .collect();
        }
        let mut done = 0;
        for entry in entries.iter().skip(from as usize) {
            let end = done + ENTRY + entry.name.len();
            let next = end.next_multiple_of(8);
            if next > into.len() {
                if done == 0 {
                    return Err(errno::EINVAL);
                }
                break;
            }
            into[done..done + 8].copy_from_slice(&entry.id.to_ne_bytes());
            into[done + 8..done + 12].copy_from_slice(&entry.kind.to_ne_bytes());
            into[done + 12..done + 16].copy_from_slice(&(entry.name.len() as u32).to_ne_bytes());
            into[done + ENTRY..end].copy_from_slice(entry.name.as_bytes());
            into[end..next].fill(0);
            done = next;
        }
        Ok(done)
    }

    /// The size of the disk that folder `folder` is on, and what is free of it for the user.
    pub fn space(&self, folder: usize) -> Result<(u64, u64), Errno> {
        let shared = self.shared.get(folder).ok_or(errno::ENOENT)?;
        host::space(&shared.path).map_err(number_of)
    }

    fn entry(&self, open: &Open, found: host::Found) -> Option<Entry> {
        let name = found.name.to_str()?;
        check_name(name).ok()?;
        let (id, kind) = match found.is {
            Some(is) => is,
            // A link: what matters is where it leads.
            None => {
                let path = open.path.join(name);
                let (_, about) = self.at(open.folder, &path, host::For::Looking).ok()?;
                (about.id, about.kind)
            }
        };
        Some(Entry {
            id,
            kind,
            name: name.to_owned(),
        })
    }

    /// Where `path` of `folder` is on the host.
    fn below(&self, folder: usize, path: &[u8]) -> Result<PathBuf, Errno> {
        let shared = self.shared.get(folder).ok_or(errno::ENOENT)?;
        let path = std::str::from_utf8(path).map_err(|_| errno::ENOENT)?;
        let mut whole = shared.path.clone();
        for name in path.split('/').filter(|name| !name.is_empty()) {
            // The host has no file of a name it does not take.
            check_name(name).map_err(|why| match why {
                errno::ENAMETOOLONG => why,
                _ => errno::ENOENT,
            })?;
            whole.push(name);
        }
        Ok(whole)
    }

    fn at(
        &self,
        folder: usize,
        path: &std::path::Path,
        purpose: host::For,
    ) -> Result<(File, About), Errno> {
        let shared = self.shared.get(folder).ok_or(errno::ENOENT)?;
        let file = host::open(path, purpose).map_err(number_of)?;
        let real = host::real_path(&file).map_err(number_of)?;
        if !host::is_below(&real, &shared.real) {
            return Err(errno::EACCES);
        }
        let about = host::about(&file).map_err(number_of)?;
        Ok((file, about))
    }

    fn known(&self, open: u64) -> Result<Arc<Open>, Errno> {
        self.files().get(&open).cloned().ok_or(errno::EBADF)
    }

    fn files(&self) -> std::sync::MutexGuard<'_, HashMap<u64, Arc<Open>>> {
        self.open.lock().unwrap_or_else(|held| held.into_inner())
    }
}

fn number_of(why: io::Error) -> Errno {
    host::number_of(&why).unwrap_or_else(|| errno_of(why))
}
