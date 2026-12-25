# dsa

This folder holds what Android adds to the shared core's kernel. What only DSA needs otherwise
is in `subsystems/dsa/`, and the code every subsystem shares is in `dsx/`.

| Folder | Language | What it holds |
|---|---|---|
| `kernel/` | config | What Android adds to the core's kernel (`dsx/kernel/linux/`), with binder built in, and the tests of it |

The host's crates, which used to be here, are in `subsystems/dsa/host/`. They form one Rust
workspace with the guest's crates, `subsystems/dsa/Cargo.toml`. Build and test them from that
folder:

```
cd subsystems/dsa
cargo test --workspace
```
