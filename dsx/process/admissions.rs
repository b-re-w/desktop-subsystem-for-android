//! The folders that a user's service has a kernel's container let into while it runs.
//!
//! Who may let a container into a folder is the program that made it: the kernel's program outside
//! the container, which waits there for the run inside to end. The user's service started it and
//! knows of each folder, so it listens at a place of its own ([`Admissions`]) that this program
//! connects to before it starts the run inside, and says over that one connection what comes and
//! goes. Each word is answered once it is so.
//!
//! No program inside the container can reach the place: it is never among those the container is let
//! connect to. Such a program could else say that a folder was let in, and hear of the user's folders.

use std::io::{Error, ErrorKind, Result};
use std::path::Path;
use std::sync::{Mutex, PoisonError};

use dsx_transport::{Closer, Connection, Listener};

use crate::link_listener::{Carries, LinkListener};

/// What the service says of a folder: the container is to be let into it, or out.
const IN: u8 = 1;
const OUT: u8 = 2;

/// How an answer begins: it is so, it cannot be done in a container that runs, the folder is still in
/// use, or something else failed. The host's words follow.
const DONE: u8 = 0;
const NOT_NOW: u8 = 1;
const BUSY: u8 = 2;
const FAILED: u8 = 3;

/// The service's side.
pub struct Admissions {
    talk: Mutex<Talk>,
    closer: Closer,
}

struct Talk {
    listener: LinkListener,
    /// The kernel's program, once it was waited for.
    connection: Option<Box<dyn Connection>>,
}

impl Admissions {
    /// Listens at `place`, which the kernel's program is started with. Before it is started. A socket
    /// is in a folder of its own: the container is shown the whole folder of each it connects to.
    pub fn bind(place: &str) -> Result<Admissions> {
        let listener = LinkListener::bind(place, Carries::Frames, None)?;
        Ok(Admissions {
            closer: listener.closer(),
            talk: Mutex::new(Talk {
                listener,
                connection: None,
            }),
        })
    }

    /// Has the container let into `folder`, for reading and writing. What runs inside reaches it when
    /// this returns. [`ErrorKind::Unsupported`] says that this host lets a container that runs into no
    /// folder there: another program has to open the files of it then.
    pub fn let_in(&self, folder: &Path) -> Result<()> {
        self.ask(IN, folder)
    }

    /// Has the container out of `folder`, which goes away or is moved.
    pub fn let_out(&self, folder: &Path) -> Result<()> {
        self.ask(OUT, folder)
    }

    /// Ends what waits for the kernel's program, when that ended.
    pub fn closer(&self) -> Closer {
        self.closer.clone()
    }

    fn ask(&self, what: u8, folder: &Path) -> Result<()> {
        let folder = folder.to_str().ok_or(ErrorKind::InvalidFilename)?;
        let mut talk = self.talk.lock().unwrap_or_else(PoisonError::into_inner);
        let Talk {
            listener,
            connection,
        } = &mut *talk;
        let connection = match connection {
            Some(connection) => connection,
            None => connection.insert(listener.accept(None).map_err(Error::other)?),
        };
        let ended = |_| Error::new(ErrorKind::BrokenPipe, "the kernel's program ended");
        (connection.send(&[&[what][..], folder.as_bytes()].concat())).map_err(ended)?;
        let answer = connection.recv(None).map_err(ended)?;
        let words = String::from_utf8_lossy(answer.get(1..).unwrap_or_default()).into_owned();
        match answer.first() {
            Some(&DONE) => Ok(()),
            Some(&NOT_NOW) => Err(Error::new(ErrorKind::Unsupported, words)),
            Some(&BUSY) => Err(Error::new(ErrorKind::ResourceBusy, words)),
            _ => Err(Error::other(words)),
        }
    }
}

/// The side of the kernel's program: does what the service says over `connection` with `change`, which
/// is given a folder and whether the container is let into it, until the service is gone.
pub(crate) fn serve(
    mut connection: Box<dyn Connection>,
    change: impl Fn(&Path, bool) -> Result<()>,
) {
    while let Ok(asked) = connection.recv(None) {
        let folder = std::str::from_utf8(asked.get(1..).unwrap_or_default());
        let done = match (asked.first(), folder) {
            (Some(&IN), Ok(folder)) => change(Path::new(folder), true),
            (Some(&OUT), Ok(folder)) => change(Path::new(folder), false),
            _ => Err(ErrorKind::InvalidData.into()),
        };
        let mut answer = vec![match &done {
            Ok(()) => DONE,
            Err(why) if why.kind() == ErrorKind::Unsupported => NOT_NOW,
            Err(why) if why.kind() == ErrorKind::ResourceBusy => BUSY,
            Err(_) => FAILED,
        }];
        if let Err(why) = done {
            answer.extend(why.to_string().as_bytes());
        }
        if connection.send(&answer).is_err() {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn x_fr21_the_service_lets_the_container_into_a_folder_and_hears_when_it_is_so() {
        let id = std::process::id();
        let place = if cfg!(windows) {
            format!(r"\\.\pipe\dsx-admissions-{id}")
        } else {
            let folder = std::env::temp_dir();
            folder.join(format!("dsx-in-{id}")).display().to_string()
        };
        let admissions = Admissions::bind(&place).unwrap();
        let kernel = std::thread::spawn(move || {
            let connection = crate::link_listener::connect(&place).unwrap();
            let said = Mutex::new(Vec::new());
            serve(connection, |folder, comes| {
                said.lock().unwrap().push((folder.to_owned(), comes));
                match folder.to_str() {
                    Some("elsewhere") => Err(ErrorKind::Unsupported.into()),
                    Some("busy") => Err(ErrorKind::ResourceBusy.into()),
                    _ => Ok(()),
                }
            });
            said.into_inner().unwrap()
        });
        admissions.let_in(Path::new("a")).unwrap();
        admissions.let_out(Path::new("a")).unwrap();
        let elsewhere = admissions.let_in(Path::new("elsewhere")).unwrap_err();
        assert_eq!(elsewhere.kind(), ErrorKind::Unsupported);
        let busy = admissions.let_out(Path::new("busy")).unwrap_err();
        assert_eq!(busy.kind(), ErrorKind::ResourceBusy);
        // The kernel's program ends with the service's side.
        drop(admissions);
        let said = kernel.join().unwrap();
        let a = PathBuf::from("a");
        assert_eq!(said[..2], [(a.clone(), true), (a, false)]);
    }

    #[test]
    fn x_fr21_a_kernel_that_ended_before_it_came_is_not_waited_for() {
        let id = std::process::id();
        let place = if cfg!(windows) {
            format!(r"\\.\pipe\dsx-admissions-none-{id}")
        } else {
            let folder = std::env::temp_dir();
            folder.join(format!("dsx-no-{id}")).display().to_string()
        };
        let admissions = Admissions::bind(&place).unwrap();
        admissions.closer().close();
        assert!(admissions.let_in(Path::new("a")).is_err());
    }
}
