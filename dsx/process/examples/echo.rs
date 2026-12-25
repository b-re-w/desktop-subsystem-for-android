//! Runs a command with a program of the host beside it that sends back what it is sent. For the
//! tests of what a guest has to do with such a program.
//!
//!     echo <pipe> <command> [argument...]
//!
//! While the command runs, whoever opens the named pipe `\\.\pipe\<pipe>` hears itself, one at
//! a time. Programs in a container may open it too. On Linux `<pipe>` is the path of a Unix
//! socket. Ends with the command's status.
//!
//! Whoever sends exactly `again!!!` is let go of, and the pipe is made anew, as by a program that
//! started again; the kernel's process is told that it listens again then. With
//! `KERNEL_CONTAINER` in the environment, the kernel runs in the host's container of that name.
//!
//! With `PEER_ADDRESS` in the environment, the same is to be had over TCP and UDP at an address this
//! computer has in its network. The file of that name gets the address, one where nobody listens
//! and one that calls back, each as a program of the guest hands it to its kernel. Whoever sends
//! the last one the numbers of two ports is connected to at the first, hears `calling` and then
//! itself there, and gets `calling` as a datagram at the second.

#[cfg(any(windows, target_os = "linux"))]
fn main() {
    use std::process::{exit, Command};
    let mut arguments = std::env::args_os().skip(1);
    let (Some(pipe), Some(command)) = (arguments.next(), arguments.next()) else {
        eprintln!("usage: echo <pipe> <command> [argument...]");
        exit(64);
    };
    let name = pipe.to_string_lossy().into_owned();
    let mut pipe = echo::Pipe::new(&name).expect("the pipe could not be made");
    // It ends with this process.
    std::thread::spawn(move || loop {
        if pipe.serve() {
            drop(pipe);
            pipe = echo::Pipe::new(&name).expect("the pipe could not be made again");
            pipe.listens_again(&name);
        }
    });
    // The address where nobody listens is held until this process ends.
    let _nobody = std::env::var_os("PEER_ADDRESS")
        .map(|file| network::serve(file.as_ref()).expect("nothing can listen on the network"));
    let status = Command::new(command).args(arguments).status().unwrap();
    exit(status.code().unwrap_or(1));
}

#[cfg(not(any(windows, target_os = "linux")))]
fn main() {
    eprintln!("only a guest on Windows or Linux reaches programs of the host here");
}

#[cfg(any(windows, target_os = "linux"))]
mod network {
    use std::io::{copy, Read, Result, Write};
    use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream, UdpSocket};
    use std::path::Path;

    /// `struct sockaddr_in`.
    fn bytes(address: SocketAddr) -> [u8; 16] {
        let mut bytes = [0; 16];
        bytes[0] = 2;
        bytes[2..4].copy_from_slice(&address.port().to_be_bytes());
        if let IpAddr::V4(ip) = address.ip() {
            bytes[4..8].copy_from_slice(&ip.octets());
        }
        bytes
    }

    fn back(stream: &TcpStream) -> Result<u64> {
        stream.set_nodelay(true)?;
        copy(&mut &*stream, &mut &*stream)
    }

    /// The guest sees only that nobody comes, so why is said here. `own` are the ports this program
    /// listens at.
    fn call(mut who: TcpStream, own: [u16; 2]) -> Result<u64> {
        let mut ports = [0; 4];
        who.read_exact(&mut ports)?;
        let [a, b, c, d] = ports;
        let ip = who.peer_addr()?.ip();
        let datagrams = UdpSocket::bind((who.local_addr()?.ip(), 0))?;
        datagrams.send_to(b"calling\n", (ip, u16::from_be_bytes([c, d])))?;
        let port = u16::from_be_bytes([a, b]);
        if own.contains(&port) {
            eprintln!(
                "the guest listens at port {port}, and so does this program: it hears itself"
            );
        }
        let mut there = TcpStream::connect((ip, port)).inspect_err(|error| {
            eprintln!("the guest was not called back at {ip}:{port}: {error}");
        })?;
        there.write_all(b"calling\n")?;
        back(&there)
    }

    /// A port for both. Windows keeps some ports for itself in one of the two only, so the first
    /// port it gives for TCP may be refused for UDP.
    fn both(here: IpAddr) -> Result<(TcpListener, UdpSocket)> {
        // Held until the end, so that the host gives another port each time.
        let mut refused = Vec::new();
        loop {
            let listener = TcpListener::bind((here, 0))?;
            match UdpSocket::bind(listener.local_addr()?) {
                Ok(datagrams) => return Ok((listener, datagrams)),
                Err(error) if refused.len() == 1000 => return Err(error),
                Err(_) => refused.push(listener),
            }
        }
    }

    /// The first of `ports` at `here` where nobody listens and nobody takes datagrams, for as long
    /// as what this gives back is kept. A connection there is refused, as the port is held and not
    /// listened at. For datagrams a port cannot be held so: to whoever sends to one that somebody
    /// has, the host says nothing. So `ports` are to be those that no host gives to a socket that
    /// asks for any.
    fn nobody(here: IpAddr, ports: impl IntoIterator<Item = u16>) -> Result<TcpListener> {
        // Windows lets a port be taken at one address while somebody has it at every one.
        let everywhere = IpAddr::from(Ipv4Addr::UNSPECIFIED);
        for port in ports {
            if TcpListener::bind((everywhere, port)).is_err() {
                continue;
            }
            let Ok(held) = held((here, port).into()) else {
                continue;
            };
            if [here, everywhere]
                .iter()
                .all(|&at| UdpSocket::bind((at, port)).is_ok())
            {
                return Ok(held);
            }
        }
        Err(std::io::ErrorKind::AddrInUse.into())
    }

    /// A TCP port that is held and not listened at.
    fn held(at: SocketAddr) -> Result<TcpListener> {
        // As aligned as any address the host reads.
        let at = u128::from_ne_bytes(bytes(at));
        let socket = socket()?;
        #[cfg(windows)]
        // SAFETY: the socket is open, and the address is as long as is said.
        let bound = unsafe {
            use std::os::windows::io::AsRawSocket;
            let socket = socket.as_raw_socket() as usize;
            windows_sys::Win32::Networking::WinSock::bind(socket, (&raw const at).cast(), 16)
        };
        #[cfg(target_os = "linux")]
        // SAFETY: as above.
        let bound = unsafe {
            use std::os::fd::AsRawFd;
            libc::bind(socket.as_raw_fd(), (&raw const at).cast(), 16)
        };
        if bound != 0 {
            return Err(std::io::Error::last_os_error());
        }
        // It listens only when it is told to, which nobody does.
        Ok(socket.into())
    }

    /// A TCP socket that the command does not get. The host is ready for it: another was made.
    #[cfg(windows)]
    fn socket() -> Result<std::os::windows::io::OwnedSocket> {
        use std::os::windows::io::{FromRawSocket, OwnedSocket, RawSocket};
        use windows_sys::Win32::Networking::WinSock::{
            WSASocketW, AF_INET, INVALID_SOCKET, IPPROTO_TCP, SOCK_STREAM,
            WSA_FLAG_NO_HANDLE_INHERIT, WSA_FLAG_OVERLAPPED,
        };
        let flags = WSA_FLAG_OVERLAPPED | WSA_FLAG_NO_HANDLE_INHERIT;
        // SAFETY: the call takes values only.
        let socket = unsafe {
            WSASocketW(
                AF_INET.into(),
                SOCK_STREAM,
                IPPROTO_TCP,
                std::ptr::null(),
                0,
                flags,
            )
        };
        if socket == INVALID_SOCKET {
            return Err(std::io::Error::last_os_error());
        }
        // SAFETY: made just now, and this function's own.
        Ok(unsafe { OwnedSocket::from_raw_socket(socket as RawSocket) })
    }

    /// A TCP socket that the command does not get.
    #[cfg(target_os = "linux")]
    fn socket() -> Result<std::os::fd::OwnedFd> {
        use std::os::fd::{FromRawFd, OwnedFd};
        // SAFETY: plain values.
        let socket =
            unsafe { libc::socket(libc::AF_INET, libc::SOCK_STREAM | libc::SOCK_CLOEXEC, 0) };
        if socket == -1 {
            return Err(std::io::Error::last_os_error());
        }
        // SAFETY: made just now, and this function's own.
        Ok(unsafe { OwnedFd::from_raw_fd(socket) })
    }

    /// Sends everybody back what they send, and says where in `file`. The address in it where
    /// nobody listens stays so for as long as what this gives back is kept.
    pub fn serve(file: &Path) -> Result<TcpListener> {
        // No packet leaves for this: the host only says from where one would. The address is one
        // for documents.
        let ask = UdpSocket::bind("0.0.0.0:0")?;
        ask.connect("192.0.2.1:9")?;
        let here = ask.local_addr()?.ip();
        // Linux gives a socket that asks for any port one from 32768 on, Windows from 49152 on.
        let nobody = nobody(here, 20000..32768)?;
        let (listener, datagrams) = both(here)?;
        let place = listener.local_addr()?;
        let caller = TcpListener::bind((here, 0))?;
        let own = [place.port(), caller.local_addr()?.port()];
        let places = [
            bytes(place),
            bytes(nobody.local_addr()?),
            bytes(caller.local_addr()?),
        ];
        std::fs::write(file, places.concat())?;
        std::thread::spawn(move || {
            for who in caller.incoming().flatten() {
                std::thread::spawn(move || call(who, own));
            }
        });
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                std::thread::spawn(move || back(&stream));
            }
        });
        std::thread::spawn(move || {
            let mut bytes = vec![0; 65535];
            loop {
                // One who is gone already is told of as an error, which is nobody's here.
                if let Ok((count, from)) = datagrams.recv_from(&mut bytes) {
                    let _ = datagrams.send_to(&bytes[..count], from);
                }
            }
        });
        Ok(nobody)
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        const HERE: IpAddr = IpAddr::V4(Ipv4Addr::LOCALHOST);

        #[test]
        fn fr28_a_port_that_somebody_takes_datagrams_at_is_not_nobodys() {
            // Both are free for TCP, which is all that was asked of the port before.
            let everywhere = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).unwrap();
            let one = UdpSocket::bind((HERE, 0)).unwrap();
            let taken = [&everywhere, &one].map(|it| it.local_addr().unwrap().port());
            let found = nobody(HERE, taken);
            assert!(found.is_err(), "{found:?} of {taken:?} has somebody");
            let found = nobody(HERE, taken.into_iter().chain(20000..32768)).unwrap();
            let port = found.local_addr().unwrap().port();
            assert!((20000..32768).contains(&port), "{port}");
        }

        #[test]
        fn fr28_who_goes_to_the_port_of_nobody_is_refused() {
            let held = nobody(HERE, 20000..32768).unwrap();
            let at = held.local_addr().unwrap();
            let refused = std::io::ErrorKind::ConnectionRefused;
            assert_eq!(TcpStream::connect(at).unwrap_err().kind(), refused);
            // Another that looks for one finds another.
            assert_ne!(
                nobody(HERE, 20000..32768).unwrap().local_addr().unwrap(),
                at
            );
        }
    }
}

#[cfg(target_os = "linux")]
mod echo {
    use dsx_kernel::links::Listening;
    use std::io::{ErrorKind, Read, Result, Write};
    use std::os::unix::net::UnixListener;

    pub struct Pipe {
        listener: UnixListener,
        /// What told the kernel's process that the socket listens, which stays open for as long
        /// as it does.
        said: Option<Listening>,
    }

    impl Pipe {
        pub fn new(name: &str) -> Result<Self> {
            match std::fs::remove_file(name) {
                Err(why) if why.kind() != ErrorKind::NotFound => return Err(why),
                _ => {}
            }
            Ok(Self {
                listener: UnixListener::bind(name)?,
                said: None,
            })
        }

        /// Answers the next one who connects, until it closes the connection. True when it asked
        /// for the socket to be made again.
        pub fn serve(&self) -> bool {
            let (mut stream, _) = self
                .listener
                .accept()
                .expect("nobody can connect to the socket");
            let mut bytes = vec![0; 65536];
            while let Ok(count @ 1..) = stream.read(&mut bytes) {
                if bytes[..count] == *AGAIN {
                    return true;
                }
                if stream.write_all(&bytes[..count]).is_err() {
                    break;
                }
            }
            false
        }

        /// Tells the kernel's process that the socket `name` listens again.
        pub fn listens_again(&mut self, name: &str) {
            match dsx_kernel::links::listening_again(name) {
                Ok(said) => self.said = Some(said),
                Err(why) => eprintln!("the kernel was not told that {name} listens again: {why}"),
            }
        }
    }

    /// What asks for the socket to be made again.
    const AGAIN: &[u8] = b"again!!!";
}

#[cfg(windows)]
mod echo {
    use std::fs::File;
    use std::io::{Error, Read, Result, Write};
    use std::os::windows::io::{AsRawHandle, FromRawHandle};
    use std::ptr::null_mut;

    use windows_sys::Win32::Foundation::{
        GetLastError, LocalFree, ERROR_PIPE_CONNECTED, INVALID_HANDLE_VALUE,
    };
    use windows_sys::Win32::Security::Authorization::{
        ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
    };
    use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_FLAG_FIRST_PIPE_INSTANCE, PIPE_ACCESS_DUPLEX,
    };
    use windows_sys::Win32::System::Pipes::{
        ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_REJECT_REMOTE_CLIENTS,
        PIPE_TYPE_BYTE, PIPE_WAIT,
    };

    /// Its owner, and any program in a container.
    const WHO: &str = "D:P(A;;GA;;;OW)(A;;GRGW;;;AC)";

    pub struct Pipe(File);

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain([0]).collect()
    }

    impl Pipe {
        pub fn new(name: &str) -> Result<Self> {
            let mut security = SECURITY_ATTRIBUTES {
                nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: null_mut(),
                bInheritHandle: 0,
            };
            // SAFETY: both names end with a zero, and what the host allocates is freed once.
            let pipe = unsafe {
                if ConvertStringSecurityDescriptorToSecurityDescriptorW(
                    wide(WHO).as_ptr(),
                    SDDL_REVISION_1,
                    &mut security.lpSecurityDescriptor,
                    null_mut(),
                ) == 0
                {
                    return Err(Error::last_os_error());
                }
                let pipe = CreateNamedPipeW(
                    wide(&format!(r"\\.\pipe\{name}")).as_ptr(),
                    PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE,
                    PIPE_TYPE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                    1,
                    65536,
                    65536,
                    0,
                    &security,
                );
                LocalFree(security.lpSecurityDescriptor);
                pipe
            };
            if pipe == INVALID_HANDLE_VALUE {
                return Err(Error::last_os_error());
            }
            // SAFETY: the handle is open and this file's alone.
            Ok(Self(unsafe { File::from_raw_handle(pipe) }))
        }

        /// Answers the next one who opens the pipe, until it closes it. True when it asked for the
        /// pipe to be made again.
        pub fn serve(&self) -> bool {
            let handle = self.0.as_raw_handle();
            // SAFETY: the file's handle.
            if unsafe { ConnectNamedPipe(handle, null_mut()) } == 0
                // SAFETY: nothing was called since.
                && unsafe { GetLastError() } != ERROR_PIPE_CONNECTED
            {
                panic!("nobody can open the pipe: {}", Error::last_os_error());
            }
            let mut bytes = vec![0; 65536];
            let mut again = false;
            while let Ok(count @ 1..) = (&self.0).read(&mut bytes) {
                again = bytes[..count] == *AGAIN;
                if again || (&self.0).write_all(&bytes[..count]).is_err() {
                    break;
                }
            }
            // SAFETY: as above.
            unsafe { DisconnectNamedPipe(handle) };
            again
        }

        /// Tells the kernel's process that the pipe `name` listens again.
        pub fn listens_again(&mut self, name: &str) {
            listening_again(name);
        }
    }

    /// What asks for the pipe to be made again.
    const AGAIN: &[u8] = b"again!!!";

    /// Tells the kernel's process that the pipe `name` listens again.
    fn listening_again(name: &str) {
        use dsx_kernel::links::{listening_again, Inside};
        use dsx_process::contain::Container;
        use windows_sys::Win32::System::RemoteDesktop::ProcessIdToSessionId;
        use windows_sys::Win32::System::Threading::GetCurrentProcessId;

        let container = std::env::var("KERNEL_CONTAINER")
            .ok()
            .map(|container| Container::identity(&container).expect("the container has no SID"));
        let mut session = 0;
        // SAFETY: this process's own ID and a local to write to.
        unsafe { ProcessIdToSessionId(GetCurrentProcessId(), &mut session) };
        let inside = container
            .as_deref()
            .map(|container| Inside { session, container });
        if let Err(why) = listening_again(&format!(r"\\.\pipe\{name}"), inside) {
            eprintln!("the kernel was not told that {name} listens again: {why}");
        }
    }
}
