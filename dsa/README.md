# dsa

This folder holds only the code of the VM structure: what runs Android in its own lightweight
virtual machine, which the next structure (the guest's real kernel as a host program) has no
use for. What only DSA needs otherwise is in `subsystems/dsa/`, and the code every subsystem
shares is in `dsx/`.

| Folder | Language | What it holds |
|---|---|---|
| `kernel/` | config, shell | The guest kernel of the VM: its configuration, with binder built in, the patches it takes and its build |
| `host/vm/` | Rust | `dsa-host-vm`: what the host does only for the VM, on every host: the boot plan, the boot files, the bootconfig, the idle VM trim, the VM's memory sizing and growth, the user's disk and its VHDX, the direct-mapped system disk, verified boot and the release tool (`dsa-release`) |
| `host/vm/windows/` | Rust | `dsa-host-vm-windows`: the VM on Windows: the VM made through the Host Compute Service and its configuration, its network (HCN), its Hyper-V sockets and their registration, its graphics memory device and regions, its picture and print sections, its disks (the user's VHDX, the persistent-memory disks, giving space back, the locked disk), its console pipe, its exit, and its processes' working set and priority. The Windows host (`subsystems/dsa/host/platform/windows/`) re-exports each module under its old name, and the helpers both use are in `dsa-host-windows-base` (`subsystems/dsa/host/platform/windows/base/`) |

The host's crates, which used to be here, are in `subsystems/dsa/host/`. They form one Rust
workspace with the guest's crates, `host/vm/` and `host/vm/windows/`, `subsystems/dsa/Cargo.toml`. Build and test them from that
folder:

```
cd subsystems/dsa
cargo test --workspace
```
