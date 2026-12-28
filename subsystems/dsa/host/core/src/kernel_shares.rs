//! The user's shared folders where Android's kernel is a program of the host.
//!
//! The kernel's process is in a container the host lets into none of the user's folders, and
//! nothing about a folder or a file in it changes when it is shared. The service, which can act
//! as the user, offers the kernel each folder the user shares ([`Offered`]): for each file
//! Android opens there it opens the file with the user's rights, sees that it is below the
//! folder, and gives the kernel's process the open file. What is read and written goes from the
//! kernel straight to the host's file, through the host's one cache, with nothing in between.
//!
//! The setting is only noted while no kernel runs ([`KernelShares::follow`]), so making a user's
//! Android never waits for their folders. A start begins the offers ([`KernelShares::begin`]),
//! which end with the kernel.

use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;

use dsa_transport::accept_wait::{accept_each, Hold};
use dsa_transport::{Listener, Stop, TransportError};
use dsx_files::folder::{Offered, Passing};

use crate::file_share::{ShareHost, Sharing, FOLDERS};
use crate::hosted_boot::shared_folder;
use crate::kernel_boot::ComingFile;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

/// One user's shared folders, as the setting says, offered to their Android's kernel while one
/// runs.
#[derive(Default)]
pub struct KernelShares {
    now: Mutex<Now>,
    /// Held by whoever brings the offers to the setting, so an older setting never comes last.
    /// Ending the kernel's offers does not take it: that is what frees a change that waits for a
    /// kernel which no longer answers.
    turn: Mutex<()>,
}

#[derive(Default)]
struct Now {
    sharing: Sharing,
    /// What the kernel that runs is offered.
    run: Option<Arc<Run>>,
}

/// What one start of the kernel is offered.
struct Run {
    host: Arc<dyn ShareHost>,
    offered: Offered,
}

/// The offers to one start of the kernel, which end when this is dropped: every file the kernel
/// asks for from then on is refused, and nothing waits for it any more.
pub struct KernelSharing {
    shares: Arc<KernelShares>,
    run: Arc<Run>,
    stop: Stop,
}

impl KernelSharing {
    /// Has `tell` called each time a kernel has every folder that is shared, and now when one had
    /// already.
    pub fn when_followed(&self, tell: impl Fn() + Send + Sync + 'static) {
        self.run.offered.when_followed(tell);
    }

    /// Has the content of `file` brought as the kernel's process reads it, until its offers end. To be said before
    /// that process starts.
    pub fn bring(&self, file: &ComingFile) {
        (self.run.offered).bring(file.folder, &file.path, Arc::clone(&file.by));
    }
}

impl KernelShares {
    pub fn new() -> Arc<KernelShares> {
        Arc::default()
    }

    /// Shares what `sharing` says and nothing else. A kernel that runs has each folder that came
    /// when this returns, and has closed every file of one that went.
    pub fn follow(&self, sharing: &Sharing) {
        lock(&self.now).sharing = sharing.clone();
        self.apply();
    }

    /// Offers a kernel that is about to start the folders shared now, and each change after. It
    /// connects at `listener`, from which `accept` takes a connection that open files go over.
    /// `host` says where the user's folders are and acts as the user.
    pub fn begin<L: Listener + 'static>(
        self: &Arc<Self>,
        host: Arc<dyn ShareHost>,
        listener: L,
        accept: fn(&mut L) -> Result<Passing, TransportError>,
    ) -> Result<KernelSharing, String> {
        let run = Arc::new(Run {
            host,
            offered: Offered::new(),
        });
        if let Some(before) = lock(&self.now).run.replace(Arc::clone(&run)) {
            before.offered.end();
        }
        let sharing = KernelSharing {
            shares: Arc::clone(self),
            run: Arc::clone(&run),
            stop: Stop::new(),
        };
        self.apply();
        let stop = sharing.stop.clone();
        thread::Builder::new()
            .name("dsa-shares".into())
            .spawn(move || take_connections(&run, listener, accept, &stop))
            .map_err(|why| format!("nothing could offer Android the shared folders: {why}"))?;
        Ok(sharing)
    }

    fn apply(&self) {
        let _turn = lock(&self.turn);
        let (sharing, run) = {
            let now = lock(&self.now);
            (now.sharing.clone(), now.run.clone())
        };
        if let Some(run) = run {
            run.offer(&sharing);
        }
    }
}

impl Run {
    fn offer(&self, sharing: &Sharing) {
        for name in FOLDERS {
            let given = shared_folder(name);
            if !sharing.shares(name) {
                self.offered.remove(&given);
                continue;
            }
            // A user may have no such folder.
            let Some(path) = self.host.folder(name) else {
                continue;
            };
            match self.offered.add(&given, &path) {
                Err(why) if why.kind() != std::io::ErrorKind::AlreadyExists => {
                    eprintln!("{} cannot be shared with Android: {why}", path.display());
                }
                _ => {}
            }
        }
    }

    /// Answers one connection of the kernel's with the user's rights, until it ends.
    fn serve(&self, connection: Passing) {
        let mut connection = Some(connection);
        let mut answered = Ok(());
        let acted = self.host.as_user(&mut || {
            if let Some(connection) = connection.take() {
                answered = self.offered.serve(connection);
            }
        });
        // A connection the kernel's end breaks off ends as well as one it closes.
        if let Err(why) = acted.and(answered.map_err(|why| why.to_string())) {
            eprintln!("a connection for Android's shared folders ended: {why}");
        }
    }
}

fn take_connections<L: Listener>(
    run: &Arc<Run>,
    mut listener: L,
    accept: fn(&mut L) -> Result<Passing, TransportError>,
    stop: &Stop,
) {
    let ended = accept_each(
        &mut listener,
        accept,
        stop,
        |why| {
            if *why != TransportError::Closed {
                eprintln!("Android's shared folders: a connection could not be taken: {why}");
            }
        },
        |connection, hold: Hold| {
            let run = Arc::clone(run);
            let served = thread::Builder::new()
                .name("dsa-shares-files".into())
                .spawn(move || {
                    let _hold = hold;
                    run.serve(connection);
                });
            if let Err(why) = served {
                eprintln!("Android's shared folders: a connection could not be served: {why}");
            }
        },
    );
    if let Err(why) = ended {
        eprintln!("Android's shared folders take no more connections: {why}");
    }
}

impl Drop for KernelSharing {
    fn drop(&mut self) {
        self.run.offered.end();
        self.stop.stop();
        let mut now = lock(&self.shares.now);
        if now
            .run
            .as_ref()
            .is_some_and(|run| Arc::ptr_eq(run, &self.run))
        {
            now.run = None;
        }
    }
}
