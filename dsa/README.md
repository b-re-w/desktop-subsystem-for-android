# dsa

This folder holds only the code of the VM structure: what runs Android in its own lightweight
virtual machine, which the next structure (the guest's real kernel as a host program) has no
use for. What only DSA needs otherwise is in `subsystems/dsa/`, and the code every subsystem
shares is in `dsx/`.

| Folder | Language | What it holds |
|---|---|---|
| `kernel/` | config, shell | The guest kernel of the VM: its configuration, with binder built in, the patches it takes and its build |
| `host/vm/` | Rust | `dsa-host-vm`: what the host does only for the VM, on every host: the boot plan, the boot files, the bootconfig, the idle VM trim, the VM's memory sizing and growth, the user's disk and its VHDX, the direct-mapped system disk, verified boot and the release tool (`dsa-release`) |

The host's crates, which used to be here, are in `subsystems/dsa/host/`. They form one Rust
workspace with the guest's crates and `host/vm/`, `subsystems/dsa/Cargo.toml`. Build and test them from that
folder:

```
cd subsystems/dsa
cargo test --workspace
```
