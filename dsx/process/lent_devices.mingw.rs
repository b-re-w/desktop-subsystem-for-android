//! The host's devices that Windows opens for no program in a container, lent to the guest's kernel.
//!
//! Windows refuses a container the serial ports and the devices on USB, also one with the capabilities
//! that name their kinds. Once a device is open, what has the handle uses it, in a container or not. So the
//! process that started the container ([`Lending`]), which waits for its end anyway, opens the device with the
//! rights of the user the container is for, and puts the handle into the kernel's process. Its own goes
//! at once, so the device is let go of when the guest's program closes it or the kernel's process ends.
//!
//! The kernel's process can ask for two things ([`dsx_hal::serial::Asked`]): the list of the devices, and one of the
//! list by its number. It says no path, and a number that was not in the list opens nothing. So a kernel's process
//! that somebody else has the better of reaches the devices the guest is shown and nothing beside them,
//! whatever it writes. What the user may not open is not opened for the guest either.
//!
//! The pipe is the one container's kernels' alone, and has the number of the process that serves it: two
//! kernels in one container have a list each, whose numbers are not the other's.
//!
//! Until the guest's kernel asks for the list nothing is read of any device, and nothing waits for one to
//! come.

use crate::beside::{self, Beside, Kind, Pipe, Place, Whose};
use crate::contain::Container;
use crate::service_pipe::ServicePipe;
use dsx_files::passing::Passing;
use dsx_hal::plugged::{Host, Plugged};
use dsx_hal::serial::host::{Changes, Handles, Opened};
use dsx_hal::serial::{carry, error_number, Asked, Port, Told, EIO};
use dsx_transport::Connection;
use std::fs::File;
use std::io::{Error, ErrorKind, Result};
use std::sync::{Arc, OnceLock};

/// What the pipe is called, before the number of who serves it.
const SERVICE: &str = "devices-";

/// The option of the kernel's program that says which process serves [`Lending`] for it.
pub const OPTION: &str = "--lent-by";

/// Each thread here asks Windows for a list or opens one device, and otherwise waits.
const STACK: usize = 128 << 10;

/// Says when a device comes or goes, for as long as what it gives is kept.
type Follow = dyn Fn(Box<dyn Fn() + Send + Sync>) -> Result<Box<dyn Send + Sync>> + Send + Sync;

/// Lends the host's devices to the kernel of a container, for as long as it is kept. The process that started
/// the container has this.
pub struct Lending {
    _beside: Beside,
}

impl Lending {
    /// Begins for the kernel of `container`, whose process is started after this with
    /// [`Lending::for_kernel`].
    pub fn start(container: &Container) -> Result<Self> {
        Self::start_with(container, Handles, |tell| Ok(Box::new(Changes::new(tell)?)))
    }

    /// As [`Lending::start`], with the ports of `host`, of whose changes `follow` has somebody told.
    pub fn start_with(
        container: &Container,
        host: impl Host<Item = Port, Given = File>,
        follow: impl Fn(Box<dyn Fn() + Send + Sync>) -> Result<Box<dyn Send + Sync>>
            + Send
            + Sync
            + 'static,
    ) -> Result<Self> {
        let place = Place::of(
            container,
            &format!("{SERVICE}{}", std::process::id()),
            Whose::Kernels,
            Kind::Bytes,
        )?;
        let lends = Lends {
            ports: Plugged::new(host),
            follow: Box::new(follow),
            followed: OnceLock::new(),
        };
        let serve = move |pipe: &mut Pipe| {
            if let Err(why) = lends.answer(pipe) {
                eprintln!("a device of the host's was not lent: {why}");
            }
        };
        Ok(Self {
            _beside: Beside::serve(place, "devices lent", STACK, Arc::new(serve))?,
        })
    }

    /// The value of the option [`OPTION`] for a kernel's process that this one starts.
    pub fn for_kernel() -> String {
        std::process::id().to_string()
    }
}

struct Lends<H: Host> {
    ports: Arc<Plugged<H>>,
    follow: Box<Follow>,
    /// What tells of changes, once the list was asked for.
    followed: OnceLock<Option<Box<dyn Send + Sync>>>,
}

impl<H: Host<Given = File>> Lends<H> {
    /// Answers the one thing a connection asks.
    fn answer(&self, pipe: &Pipe) -> Result<()> {
        let client = pipe.client()?;
        let end = || Passing::served(ServicePipe::served(pipe.again()?)?, client);
        let mut asks = end()?;
        let Some((asked, _)) = asks.receive()? else {
            return Ok(());
        };
        match Asked::read(&asked) {
            Some(Asked::Follow) => {
                self.followed.get_or_init(|| {
                    let followed = (self.follow)(Box::new(self.ports.teller()));
                    followed
                        .map_err(|why| eprintln!("a device that comes later is not seen: {why}"))
                        .ok()
                });
                // Those there are now, once one that comes is told of.
                self.ports.changed();
                let mut tells = end()?;
                self.ports
                    .follow(move |ports| tells.send(ports, None).is_ok());
                // The list keeps this end of the pipe open, and the next change finds the other one
                // gone. So no thread waits for that.
                return Ok(());
            }
            Some(Asked::Open(id)) => match self.ports.open(id) {
                Ok(port) => asks.send(&Told::Opened(0).frame(), Some(&port))?,
                Err(error) => asks.send(&Told::Opened(error).frame(), None)?,
            },
            // Nothing else is asked for here.
            _ => return Ok(()),
        }
        // What was written goes with this end, so the other one closes first.
        let _ = asks.receive();
        Ok(())
    }
}

/// Asks the process `by`, which is outside the calling one's container.
fn ask(by: &str, asked: &[u8]) -> Result<Passing> {
    let container =
        beside::container().ok_or_else(|| Error::other("this process is in no container"))?;
    let pipe = Pipe::open(&format!("{SERVICE}{by}"), &container)?.into_handle();
    let mut asks = Passing::connected(ServicePipe::served(pipe)?);
    asks.send(asked, None)?;
    Ok(asks)
}

/// Calls `tell` with every list of the ports the process `by` lends, as [`Told::Ports`] has it, now and at each
/// change, until it says that nobody hears it or that process is gone.
pub fn follow(by: &str, mut tell: impl FnMut(&[u8]) -> bool) -> Result<()> {
    let mut asks = ask(by, &[0])?;
    while let Some((ports, _)) = asks.receive()? {
        if !tell(&ports) {
            break;
        }
    }
    Ok(())
}

/// The port `id` of that list, open in this process, or the kernel's error number.
pub fn open(by: &str, id: u32) -> std::result::Result<File, u32> {
    let asked = [&[1][..], &id.to_le_bytes()].concat();
    let answer = ask(by, &asked).and_then(|mut asks| asks.receive());
    match answer.map_err(|why| error_number(&why))? {
        Some((_, Some(port))) => Ok(port),
        Some((told, None)) => match told.split_first() {
            Some((1, error)) => Err(error.try_into().map_or(EIO, u32::from_le_bytes)),
            _ => Err(EIO),
        },
        None => Err(EIO),
    }
}

/// Serves one connection of the guest's kernel with what the process `by` lends, until either side ends it.
pub(crate) fn serve(by: &str, mut connection: Box<dyn Connection>) -> Result<()> {
    let first = connection.recv(None).map_err(Error::other)?;
    match Asked::read(&first) {
        Some(Asked::Follow) => follow(by, |ports| connection.send(ports).is_ok()),
        Some(Asked::Open(id)) => {
            let port =
                open(by, id).and_then(|port| Opened::over(port).map_err(|why| error_number(&why)));
            match port {
                Ok(port) => carry(connection, &port),
                // The guest's kernel may be gone by now.
                Err(error) => drop(connection.send(&Told::Opened(error).frame())),
            }
            Ok(())
        }
        _ => Err(ErrorKind::InvalidData.into()),
    }
}
