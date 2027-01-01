# The shared core

Every Desktop Subsystem is built on this folder. It is the same in the DSA and the DSX repository, and
changes in one are carried to the other.

## Do not add a folder here

**No new folder goes into `dsx/` without the owner's permission.** The ten below are all there are.
`scripts/tests/core-layout.test.sh` fails when there is another one, and when a folder appears inside one
of them that its list does not have.

| Folder | What is in it |
|---|---|
| `kernel` | the guest's real kernel as a host process, one folder for each kernel |
| `process` | a host process for each guest process, from its start to its end |
| `syscall` | how a system call gets from a guest process to its kernel |
| `memory` | the apps' memory, and giving it back to the host |
| `files` | files, and the host's file cache |
| `hal` | devices: sound, camera, location, graphics, network, USB and the rest |
| `window` | a host window for each guest window, and its title bar |
| `base` | small things that every layer uses |
| `protocol` | the messages between guest and host, and the generator of the code for them |
| `api` | the local API of the service on the host, and updates |

The first seven are the layers of the architecture. Every layer uses the last three.

## Where something else goes

| What it is | Where it goes |
|---|---|
| an app that the user sees, such as the settings, or a setup program | `apps/` |
| what only one subsystem needs | `subsystems/<name>/` |
| a message that only one guest speaks | that subsystem's folder |
| a patch to a library | `patches/<library>/` |

What has the name of one system in it (DSA, Android, Ubuntu) is not of the core. The core has what is
true of every guest, and a subsystem passes in what is its own.

## Testing on a Mac

macOS lets only a signed program use Hypervisor.framework. Without the signature, the tests that need it
skip themselves. Give cargo the script that signs each program before it starts:

```
export CARGO_TARGET_AARCH64_APPLE_DARWIN_RUNNER="$PWD/dsx/syscall/tools/run-signed.sh"
```
