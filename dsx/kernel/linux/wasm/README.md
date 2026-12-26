# The kernel for a browser

The kernel is a WebAssembly module here, which a Worker of a browser tab runs
(`dsx/kernel/*.wasmJs.js`). It is the same kernel as on every other host, compiled from the same
source. Its guest's programs are ARM64's, so what they see of it is ARM64's Linux
(`CONFIG_HOSTED_ARM64`), and `CONFIG_HOSTED_WASM` marks what is about its own code.

`DSX_KERNEL_ARCH=wasm build.sh` builds it, in a checkout of its own (`src-wasm`). It needs LLVM 19
or later, Binaryen and python3, and makes `vmlinux.wasm`.

- `arch/hosted` has its part in the files named `*_wasm`: how a task is switched, what stands in for
  a stack trace, vmalloc without mappings, and the host's table made of the module's imports.
- `wasm.config` turns off what WebAssembly has no way to do, each with its reason.
- Every system call is a function of six arguments here (`asm/syscall_wrapper.h`), because
  WebAssembly calls only a function of exactly the type a call names. One of ours that stands before
  the kernel's own begins with `HOSTED_WRAPS_CALL` (`asm/wraps_call.h`), which is the same for every
  host.
- The vDSO is the guest's code, so `arch/hosted/vdso` builds it with ARM64's compiler and linker.
- `link.py` does what a linker script does for other hosts. LLVM's linker for WebAssembly reads none.
- The patches change four files of the kernel where the architecture cannot reach. They change
  nothing for other hosts.

| Patch | What it changes |
|---|---|
| `0001` | `mm/Makefile`: `mm/vmalloc.c` is left out, and `arch/hosted/mm/vmalloc_wasm.c` has its calls. |
| `0002` | `usr/initramfs_data.S`: the first files are put into the kernel in the words of WebAssembly's assembler. |
| `0003` | `scripts/mod/Makefile`: the kernel's programs for modules are built although the compiler's objects are not ELF. |
| `0004` | `lib/crypto/sha256.c`: all of it is built although no symbol is exported, which it takes for a program that runs before the kernel. |

They apply to the revision in `../revision`.

The kernel's memory is as large as the host makes it, takes none of the computer's before it is
touched, and never gives any back while the tab lives, since a browser has no way to.
