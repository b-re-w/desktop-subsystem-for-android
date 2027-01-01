# kernel

What Android adds to the core's kernel, which runs as a program of the computer (`dsa-kernel`).
The kernel, its architecture and its build are the shared core's: `dsx/kernel/linux/`. The
program carries it (the installers and the packages), and the Android image holds none.

| File | What it is |
|---|---|
| `hosted.config` | The options Android needs, each with its reason. The core's build merges it over its own options (`DSX_KERNEL_CONFIG`) |
| `test_android_config.py` | Tests of those options, and of the parts of the core's architecture Android rests on (`scripts/tests/kernel-config.test.sh` runs them) |
| `tests/binder.S` | The first program of a test kernel with these options: two processes call one another through binder, and it says how long a call took. "Core kernel test" runs it |

## Building

```sh
DSX_KERNEL_CONFIG="$PWD/subsystems/dsa/kernel/hosted.config" dsx/kernel/linux/build.sh vmlinux
```

`DSX_KERNEL_ARCH=arm64` makes the ARM64 one. A release makes both, and the one for macOS, through
`.github/actions/hosted-kernel`, with the source each was built from beside it.
