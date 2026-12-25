//! The host's container for a guest's processes.
//!
//! A compartment keeps a guest's code away from the host, and the guest's kernel keeps its
//! processes away from each other. The container is what is left when one of those fails: the
//! kernel's process and every guest process run inside it, and the host refuses a program
//! inside it the user's files and whatever else the container was not let into. A program
//! started inside starts its own programs inside too, so only the kernel's process is started
//! through this.

#[cfg_attr(windows, path = "contain.mingw.rs")]
#[cfg_attr(target_os = "linux", path = "contain.linux.rs")]
#[cfg_attr(target_os = "macos", path = "contain.macos.rs")]
pub(crate) mod host;
#[cfg(target_os = "linux")]
pub use host::KERNEL_MEMORY;

use std::fs::File;
use std::io::Result;
use std::path::Path;

/// A container, known to the host by its name. Programs inside it can make compartments.
pub struct Container(host::Container);

impl Container {
    /// The container `name`, made if the host does not know it yet. The host keeps it until
    /// [`Container::remove`].
    pub fn open(name: &str) -> Result<Self> {
        host::Container::open(name).map(Self)
    }

    /// The container `name` of the user the host knows as `user`, who is signed in. Programs
    /// started inside run as that user, where this process does: a service can, for one of the
    /// users it serves. For this process's own user it is [`Container::open`].
    pub fn open_for(name: &str, user: &str) -> Result<Self> {
        host::Container::open_for(name, user).map(Self)
    }

    /// Has the host forget the container `name`. Programs still running inside go on.
    pub fn remove(name: &str) -> Result<()> {
        host::Container::remove(name)
    }

    /// What the host calls the container `name` where it says who may reach something, such as
    /// the owner of a named pipe. It is the same whether or not the container was made yet.
    pub fn identity(name: &str) -> Result<String> {
        host::Container::identity(name)
    }

    /// Lets programs inside read and run what is in `folder` and below it, which is where the
    /// programs themselves are.
    pub fn admit(&self, folder: &Path) -> Result<()> {
        self.0.admit(folder, host::Right::Read)
    }

    /// Lets programs inside also make, write and remove what is below `folder`, but not remove
    /// the folder itself.
    pub fn admit_writing(&self, folder: &Path) -> Result<()> {
        self.0.admit(folder, host::Right::Write)
    }

    /// Says that folders below `above` are let in and taken out while programs run
    /// ([`Container::let_in_now`], [`Container::let_out_now`]), before the first program is started.
    /// One below it that is let in before the start can be taken out as well.
    ///
    /// A program on Linux sees only what its mount namespace holds when it starts. So that
    /// namespace holds `above` too, in a folder that no program inside can enter: only one of this
    /// program's, which joins the namespace, shows a folder from there in its place.
    pub fn comes_and_goes(&self, above: &Path) -> Result<()> {
        self.0.comes_and_goes(above)
    }

    /// As [`Container::admit_writing`], for the programs that run already too: they reach `folder`
    /// when this returns. On Linux that is a folder below the one [`Container::comes_and_goes`] was
    /// told, and another is [`ErrorKind::Unsupported`](std::io::ErrorKind::Unsupported).
    pub fn let_in_now(&self, folder: &Path) -> Result<()> {
        self.0.let_in_now(folder)
    }

    /// Ends what [`Container::let_in_now`] began, or [`Container::admit_writing`] before the start,
    /// for a folder that goes. The programs inside have let go of it before: on Linux one that is in
    /// use stays, and this fails. A folder that a program was started with and that is not below the one
    /// of [`Container::comes_and_goes`] is let out of the programs started from now on, and those that
    /// run keep it until they end. Windows keeps who is let in on the folder itself and on each file below it, so there
    /// it goes when the folder does, and goes along when it is moved: nothing is written here.
    pub fn let_out_now(&self, folder: &Path) -> Result<()> {
        self.0.let_out_now(folder)
    }

    /// Says that the guest processes of the kernel started inside run `program`. A thread of a
    /// process that runs it, and no other, can be given a debugger's breakpoints from then on:
    /// Linux gives them only from outside the container, and this program does it. On the other
    /// hosts the kernel's process gives them itself, and nothing is asked of the container.
    pub fn guests_run(&self, program: &Path) -> Result<()> {
        self.0.guests_run(program)
    }

    /// Lets programs inside connect to the host's program at the Unix socket `place`. To be let into
    /// a folder is not to be let connect there on macOS, and on Linux the socket is not there at all
    /// before. A named pipe of Windows says itself which container it lets in.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub fn admit_connecting(&self, place: &Path) -> Result<()> {
        self.0.admit_connecting(place)
    }

    /// Takes back what [`Container::admit`] or [`Container::admit_writing`] gave for `folder`.
    pub fn dismiss(&self, folder: &Path) -> Result<()> {
        self.0.admit(folder, host::Right::None)
    }

    /// Lets programs of the host connect to what programs inside listen on over the host's own
    /// addresses (127.0.0.1, ::1 and its addresses on its networks), for as long as what is
    /// returned is kept. Programs inside still reach no program of the host that way, and
    /// connections from other computers are the host firewall's to allow or block by program, as
    /// before.
    ///
    /// Windows drops what comes over those addresses to a program in a container from a program
    /// outside it, and the rule that lets it through is the computer's: only an administrator,
    /// such as the host's service, may add it. It goes when what is returned does, and when this
    /// process ends.
    #[cfg(windows)]
    pub fn reachable_from_host(&self) -> Result<Reachable> {
        self.0.reachable().map(|rule| Reachable { _rule: rule })
    }

    /// Whom programs inside run as, for another thread to act as, where that is not this
    /// process's user.
    #[cfg(windows)]
    pub(crate) fn acting(&self) -> Result<Option<host::User>> {
        self.0.acting()
    }

    /// The container's identifier, as the host writes it.
    #[cfg(windows)]
    pub(crate) fn sid(&self) -> Result<String> {
        self.0.sid()
    }

    /// Whom programs inside run as, as the host writes a user's identifier.
    #[cfg(windows)]
    pub(crate) fn user(&self) -> Result<String> {
        self.0.user()
    }

    /// Starts `program` inside with `arguments`. It is given this process's environment, its
    /// input and its two outputs, and no other handle. The host ends it when this process ends
    /// or lets go of what is returned.
    pub fn start(&self, program: &Path, arguments: &[&str]) -> Result<Contained> {
        self.0.start(program, arguments, None).map(Contained)
    }

    /// Starts `program` as a child of `above`, if there is one, for others to be children of
    /// ([`Above`](crate::above::Above)). Its input is what is returned with it. It is tied to
    /// nothing else: whoever has that ends it by letting go, and so does their own end.
    #[cfg(windows)]
    pub fn start_above(
        &self,
        program: &Path,
        above: Option<&crate::above::Above>,
    ) -> Result<(crate::child::Child, File)> {
        (self.0).start_loose(program, above.map(|above| &above.0))
    }

    /// [`Container::start`] for a program that reads `input` and whose two outputs go to
    /// `output`.
    pub fn start_into(
        &self,
        program: &Path,
        arguments: &[&str],
        input: &File,
        output: &File,
    ) -> Result<Contained> {
        self.0
            .start(program, arguments, Some((input, output)))
            .map(Contained)
    }
}

/// Ends this process when the program that started it in a container ends, on a host that ends
/// no program with another by itself (macOS), and lets this process into and out of the folders
/// the container is let into and out of while it runs. A program not started in a container goes
/// on.
#[cfg(target_os = "macos")]
pub fn follow_starter() -> Result<()> {
    host::follow_starter()
}

/// Whether this process runs in a container, on a host where its programs themselves keep the
/// guest from the host's own services (macOS, whose sandbox cannot name the host's addresses).
#[cfg(target_os = "macos")]
pub fn contained() -> bool {
    host::contained()
}

/// Programs of the host reach programs inside a container over the host's own addresses while
/// this is kept ([`Container::reachable_from_host`]).
#[cfg(windows)]
pub struct Reachable {
    _rule: host::Reachable,
}

/// What a program of the user's shares of their session with the container that the host's
/// service runs for them ([`Container::open_for`]): the desktop's proxy settings, which only the
/// session's own programs can read. They are kept for as long as this is, and follow the desktop.
#[cfg(target_os = "linux")]
pub struct SharedSession {
    _shared: host::SharedSession,
}

/// Shares this program's session with the container `name` ([`SharedSession`]).
#[cfg(target_os = "linux")]
pub fn share_session(name: &str) -> Result<SharedSession> {
    host::share_session(name).map(|shared| SharedSession { _shared: shared })
}

/// A program running inside a container.
pub struct Contained(pub(crate) host::Contained);

impl Contained {
    /// Waits for the program to end and gives the code it ended with.
    pub fn wait(&self) -> Result<u32> {
        self.0.wait()
    }

    /// The number the host knows the program's own process by, which its connections to the
    /// host's programs come from. No other process has it while the program runs.
    pub fn id(&self) -> u32 {
        self.0.id()
    }

    /// Ends the program where it is, and the programs it started with it. [`Contained::wait`]
    /// says when it has ended.
    pub fn end(&self) -> Result<()> {
        self.0.end()
    }
}
