//! Where the host finds the running guest, and listening for it there: in a VM over Hyper-V
//! sockets (the VM structure's, in `dsa-host-vm-windows`), or behind a kernel process that is a
//! program of this host over named pipes (`dsa-host-windows-base`, which also has the address
//! itself).

pub use dsa_host_windows_base::guest_address::*;

#[cfg(windows)]
pub use listen::{listen, listen_as_service};

#[cfg(windows)]
mod listen {
    use dsa_transport::{Listener, TransportError};

    use super::{listen_kernel, listen_kernel_as_service, Form, GuestAddress};
    use crate::vm_listener::VmIdSlot;

    /// [`listen`] for what only the service may serve and only the guest itself may ask for.
    /// `slot` is where the guest of the user `user` is published: in a VM no other program can
    /// connect, and a kernel that is a program of this host is told by its process.
    pub fn listen_as_service(
        slot: &VmIdSlot,
        user: &str,
        guest: GuestAddress,
        port: u32,
        device: &str,
        form: Form,
    ) -> Result<Box<dyn Listener>, TransportError> {
        match guest {
            GuestAddress::Kernel(kernel, session) => {
                listen_kernel_as_service(slot, user, kernel, session, device, form)
            }
            GuestAddress::Vm(_) => listen(guest, port, device, form),
        }
    }

    /// Listens for the guest at `guest` as this process's user: on the vsock port `port` where
    /// it is in a VM, and as its device `device` (`/dev/host-<device>`) where its kernel is a
    /// program of this host.
    pub fn listen(
        guest: GuestAddress,
        port: u32,
        device: &str,
        form: Form,
    ) -> Result<Box<dyn Listener>, TransportError> {
        match guest {
            GuestAddress::Vm(vm) => crate::hvsocket::listen_vm(vm, port, form),
            GuestAddress::Kernel(kernel, session) => listen_kernel(kernel, session, device, form),
        }
    }
}
