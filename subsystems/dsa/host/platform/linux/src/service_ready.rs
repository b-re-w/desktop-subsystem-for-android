//! Tells the service manager that this service answers.
//!
//! systemd counts a service of `Type=notify` as started once the service says so, and starts what
//! waits for it only then. Without it a client that runs right after `systemctl start` finds no
//! socket.

use std::io;
use std::os::linux::net::SocketAddrExt;
use std::os::unix::net::{SocketAddr, UnixDatagram};

/// Says that the service answers from now on. Does nothing when no service manager asked for it.
pub fn say() -> io::Result<()> {
    match std::env::var_os("NOTIFY_SOCKET") {
        Some(socket) => say_to(socket.as_encoded_bytes()),
        None => Ok(()),
    }
}

/// `socket` is a path, or a name of the abstract namespace after an `@`.
fn say_to(socket: &[u8]) -> io::Result<()> {
    let address = match socket.strip_prefix(b"@") {
        Some(name) => SocketAddr::from_abstract_name(name)?,
        None => {
            use std::os::unix::ffi::OsStrExt;
            SocketAddr::from_pathname(std::ffi::OsStr::from_bytes(socket))?
        }
    };
    UnixDatagram::unbound()?.send_to_addr(b"READY=1", &address)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn said(listener: &UnixDatagram) -> Vec<u8> {
        let mut words = [0; 64];
        let length = listener.recv(&mut words).unwrap();
        words[..length].to_vec()
    }

    #[test]
    fn fr1_the_service_manager_hears_that_the_service_answers() {
        let folder = std::env::temp_dir().join(format!("dsa-ready-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let path = folder.join("notify");
        let _ = std::fs::remove_file(&path);
        let listener = UnixDatagram::bind(&path).unwrap();
        say_to(path.as_os_str().as_encoded_bytes()).unwrap();
        assert_eq!(said(&listener), b"READY=1");
        std::fs::remove_dir_all(&folder).unwrap();

        let name = format!("dsa-ready-{}", std::process::id());
        let address = SocketAddr::from_abstract_name(&name).unwrap();
        let listener = UnixDatagram::bind_addr(&address).unwrap();
        say_to(format!("@{name}").as_bytes()).unwrap();
        assert_eq!(said(&listener), b"READY=1");
    }

    #[test]
    fn fr1_systemd_waits_until_the_service_answers() {
        let unit = include_str!("../packaging/systemd/dsa-hostd.service");
        assert!(unit.lines().any(|line| line == "Type=notify"), "{unit}");
    }
}
