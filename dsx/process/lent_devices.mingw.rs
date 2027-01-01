//! The host's devices that Windows opens for no program in a container, lent to the guest's kernel.
//!
//! Windows refuses a container the serial ports and the devices on USB, also one with the capabilities
//! that name their kinds. Once a device is open, what has the handle uses it, in a container or not. So the
//! process that started the container ([`Lending`]), which waits for its end anyway, opens the device with the
//! rights of the user the container is for, and puts the handle into the kernel's process. Its own goes
//! at once, so the device is let go of when the guest's program closes it or the kernel's process ends.
//!
//! The kernel's process can ask for two things of a kind of device ([`PORTS`], [`DEVICES`]): the list, and one of the
//! list by its number, which for a device on USB is what its descriptors say or one of its functions. It says no path, and a number that was not in the list opens nothing. So a kernel's process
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
use dsx_hal::serial::host::{Handles, Opened};
use dsx_hal::serial::{carry, error_number, Asked, Port, Told, EIO};
use dsx_hal::usb;
use dsx_hal::usb::host::{By, Function};
use dsx_transport::Connection;
use std::fs::File;
use std::io::{Error, ErrorKind, Result};
use std::sync::{Arc, OnceLock};

/// What the pipe is called, before the number of who serves it.
const SERVICE: &str = "devices-";

/// What the first byte of a question says it is of. The rest is as the kernel asks for it ([`Asked`]).
const PORTS: u8 = 0;
/// Devices on USB: the list as the ports', [`DESCRIBE`] and [`FUNCTION`].
const DEVICES: u8 = 1;
/// The device of a number, in a list of its own.
const DESCRIBE: u8 = 1;
/// The device of a number, and the interface whose function is to be opened, or [`ANY`]. Each
/// file of the answer has, behind the error number, the function's first interface, which driver it is by, and how
/// many files come behind it.
const FUNCTION: u8 = 2;
const ANY: u8 = u8::MAX;

/// The option of the kernel's program that says which process serves [`Lending`] for it.
pub const OPTION: &str = "--lent-by";

/// Each thread here asks Windows for a list or opens one device, and otherwise waits.
const STACK: usize = 128 << 10;

/// Says when a device comes or goes, for as long as what it gives is kept.
type Follow =
    Box<dyn Fn(Box<dyn Fn() + Send + Sync>) -> Result<Box<dyn Send + Sync>> + Send + Sync>;

/// Lends the host's devices to the kernel of a container, for as long as it is kept. The process that started
/// the container has this.
pub struct Lending {
    _beside: Beside,
}

impl Lending {
    /// Begins for the kernel of `container`, whose process is started after this with
    /// [`Lending::for_kernel`].
    pub fn start(container: &Container) -> Result<Self> {
        Self::start_with(container, Handles, |tell| {
            Ok(Box::new(dsx_hal::serial::host::follow(tell)?))
        })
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
        let ports = Lent::new(host, Box::new(follow));
        let devices = Lent::new(
            usb::host::Computer::default(),
            Box::new(|tell| Ok(Box::new(usb::host::follow(tell)?))),
        );
        let serve = move |pipe: &mut Pipe| {
            if let Err(why) = answer(pipe, &ports, &devices) {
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

/// The devices of one kind.
struct Lent<H: Host> {
    list: Arc<Plugged<H>>,
    follow: Follow,
    /// What tells of changes, once the list was asked for.
    followed: OnceLock<Option<Box<dyn Send + Sync>>>,
}

impl<H: Host> Lent<H> {
    fn new(host: H, follow: Follow) -> Self {
        Self {
            list: Plugged::new(host),
            follow,
            followed: OnceLock::new(),
        }
    }

    /// Tells `tells` of the list from now on. No thread is kept for that: the list keeps this end of the pipe
    /// open, and the next change finds the other one gone.
    fn tell(&self, mut tells: Passing) {
        self.followed.get_or_init(|| {
            (self.follow)(Box::new(self.list.teller()))
                .map_err(|why| eprintln!("a device that comes later is not seen: {why}"))
                .ok()
        });
        // Those there are now, once one that comes is told of.
        self.list.changed();
        self.list
            .follow(move |frame| tells.send(frame, None).is_ok());
    }
}

/// Answers the one thing a connection asks.
fn answer<H: Host<Given = File>>(
    pipe: &Pipe,
    ports: &Lent<H>,
    devices: &Lent<usb::host::Computer>,
) -> Result<()> {
    let client = pipe.client()?;
    let mut asks = Passing::served(ServicePipe::served(pipe.again()?)?, client)?;
    let Some((asked, _)) = asks.receive()? else {
        return Ok(());
    };
    let number = |bytes: &[u8; 4]| u32::from_le_bytes(*bytes);
    match &asked[..] {
        [PORTS, rest @ ..] => match Asked::read(rest) {
            Some(Asked::Follow) => {
                ports.tell(asks);
                return Ok(());
            }
            Some(Asked::Open(id)) => match ports.list.open(id) {
                Ok(port) => asks.send(&Told::Opened(0).frame(), Some(&port))?,
                Err(error) => asks.send(&Told::Opened(error).frame(), None)?,
            },
            // Nothing else is asked for here.
            _ => return Ok(()),
        },
        [DEVICES, 0] => {
            devices.tell(asks);
            return Ok(());
        }
        [DEVICES, DESCRIBE, a, b, c, d] => {
            let id = number(&[*a, *b, *c, *d]);
            let one = devices.list.of(id).map(|device| vec![(id, device)]);
            // None at all for a number that is no device's.
            asks.send(&usb::frame(&one.unwrap_or_default()), None)?;
        }
        [DEVICES, FUNCTION, a, b, c, d, interface] => {
            let interface = (*interface != ANY).then_some(*interface);
            let opened = (devices.list.of(number(&[*a, *b, *c, *d]))).and_then(|device| {
                usb::host::function(&device.place, interface)
                    .map_err(|why| usb::host::error_of(&why))
            });
            match opened {
                Ok(function) => {
                    let (kind, files) = match function.by {
                        By::Programs(file) => (0, vec![file]),
                        By::Reports(files) => (1, files),
                    };
                    // Each file with how many come behind it.
                    for (at, file) in files.iter().enumerate() {
                        let left = (files.len() - 1 - at) as u8;
                        let says = [&usb::opened(0)[..], &[function.first, kind, left]].concat();
                        asks.send(&says, Some(file))?;
                    }
                }
                Err(error) => asks.send(&usb::opened(error), None)?,
            }
        }
        _ => return Ok(()),
    }
    // What was written goes with this end, so the other one closes first.
    let _ = asks.receive();
    Ok(())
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
pub fn follow(by: &str, tell: impl FnMut(&[u8]) -> bool) -> Result<()> {
    follow_kind(by, PORTS, tell)
}

fn follow_kind(by: &str, kind: u8, mut tell: impl FnMut(&[u8]) -> bool) -> Result<()> {
    let mut asks = ask(by, &[kind, 0])?;
    while let Some((ports, _)) = asks.receive()? {
        if !tell(&ports) {
            break;
        }
    }
    Ok(())
}

/// The port `id` of that list, open in this process, or the kernel's error number.
pub fn open(by: &str, id: u32) -> std::result::Result<File, u32> {
    let asked = [&[PORTS, 1][..], &id.to_le_bytes()].concat();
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

/// The devices on USB that the process `by` lends, for the guest's files.
pub(crate) fn users(by: String) -> Arc<usb::Users> {
    usb::Users::new(Box::new(move |id| {
        let asked = [&[DEVICES, DESCRIBE][..], &id.to_le_bytes()].concat();
        let said = ask(&by, &asked).and_then(|mut asks| asks.receive());
        let (said, _) = said.map_err(|why| error_number(&why))?.ok_or(EIO)?;
        let interfaces = usb::Interfaces::said(&said).ok_or(dsx_hal::serial::ENODEV)?;
        let by = by.clone();
        let opened = usb::host::Opened::new(move |interface| function(&by, id, interface));
        Ok((Arc::new(opened) as Arc<dyn usb::Open>, interfaces))
    }))
}

/// The function of the device `id` with `interface`, or any, open in this process.
fn function(by: &str, id: u32, interface: Option<u8>) -> std::result::Result<Function, u32> {
    let asked = [
        &[DEVICES, FUNCTION][..],
        &id.to_le_bytes(),
        &[interface.unwrap_or(ANY)],
    ]
    .concat();
    let gone = |why: Error| error_number(&why);
    let mut asks = ask(by, &asked).map_err(gone)?;
    let mut files = Vec::new();
    loop {
        match asks.receive().map_err(gone)?.ok_or(EIO)? {
            (said, Some(file)) => {
                let &[first, kind, left] = said.get(5..8).ok_or(EIO)? else {
                    return Err(EIO);
                };
                files.push(file);
                if left != 0 {
                    continue;
                }
                let by = match kind {
                    0 => By::Programs(files.pop().ok_or(EIO)?),
                    _ => By::Reports(files),
                };
                return Ok(Function { first, by });
            }
            (said, None) => {
                return match said.split_first() {
                    Some((1, error)) => Err(error.try_into().map_or(EIO, u32::from_le_bytes)),
                    _ => Err(EIO),
                }
            }
        }
    }
}

/// Serves one connection of the guest's kernel about devices on USB, until either side ends it.
pub(crate) fn serve_usb(
    by: &str,
    users: &Arc<usb::Users>,
    mut connection: Box<dyn Connection>,
) -> Result<()> {
    let first = connection.recv(None).map_err(Error::other)?;
    match usb::Asked::read(&first) {
        Some(usb::Asked::Follow) => follow_kind(by, DEVICES, |list| connection.send(list).is_ok()),
        Some(usb::Asked::Open(id)) => {
            users.serve(id, connection);
            Ok(())
        }
        _ => Err(ErrorKind::InvalidData.into()),
    }
}
