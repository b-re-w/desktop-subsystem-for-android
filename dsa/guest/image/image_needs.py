#!/usr/bin/env python3
"""What DSA's own part of the guest needs of Android, held against an Android build.

DSA's init scripts, scripts and programs name paths, services, programs and properties that come
from Android or from the kernel. A release of Android may lack one that another has: Android 17
mounts securityfs and Android 16 does not, so the su guard could be told nothing there and no app
ever got root, and nothing said so (init keeps quiet about a write to a file that is not there).

Nobody has to list what is needed: needs() reads it from the sources in this repository. What a
build has is read from its target_files (make-image.py and check-image.py) or, for the pinned
builds, from android-facts.tsv beside this file, so the test of it takes seconds and no image:

    image_needs.py record <16-x86_64=target_files.zip> ...   writes android-facts.tsv
    image_needs.py check                                     holds the sources against it
"""

import io
import json
import re
import struct
import sys
import zipfile
from collections import namedtuple
from pathlib import Path

HERE = Path(__file__).resolve().parent
FACTS = HERE / "android-facts.tsv"

# A need: what it is (path, service, program, event or property), its name, where it is named,
# and for a path in an init script the trigger it is used at.
Need = namedtuple("Need", "kind name where trigger", defaults=(None,))

# The empty folders the kernel makes for a file system of its own (sysfs_create_mount_point and
# proc_create_mount_point). Nothing is in one until somebody mounts it: a path below one needs
# a mount, where the rest of /sys and /proc is the kernel's and there on any Android.
MOUNT_POINTS = {
    "/sys/kernel/security": "securityfs",
    "/sys/kernel/debug": "debugfs",
    "/sys/kernel/tracing": "tracefs",
    "/sys/kernel/config": "configfs",
    "/sys/fs/bpf": "bpf",
    "/sys/fs/pstore": "pstore",
    "/sys/fs/fuse/connections": "fusectl",
    "/sys/fs/resctrl": "resctrl",
    "/sys/firmware/efi/efivars": "efivarfs",
    "/proc/sys/fs/binfmt_misc": "binfmt_misc",
    "/proc/fs/nfsd": "nfsd",
}
# What Android mounts from its own table of control groups (etc/cgroups.json), not from a script.
CGROUP_ROOTS = ("/sys/fs/cgroup", "/dev/cpuctl", "/dev/cpuset", "/dev/memcg", "/dev/blkio")
# init's own code mounts these before it reads a script.
INIT_MOUNTS = ("/proc", "/sys", "/dev", "/mnt", "/apex", "/metadata", "/debug_ramdisk", "/second_stage_resources")
# The nodes in /dev that are the kernel's or ueventd's on any Android.
DEVICE_NODES = ("null", "zero", "kmsg", "urandom", "random", "uinput", "ptmx", "pts", "tty", "fuse", "loop-control",
                "block", "input", "binder", "hwbinder", "vndbinder", "ashmem", "vsock", "device-mapper", "dma_heap")
# The order init runs the boot's actions in. What is not here comes after all of them.
STAGES = ("early-init", "init", "late-init", "early-fs", "fs", "post-fs", "late-fs", "post-fs-data",
          "zygote-start", "early-boot", "boot")
# The actions init starts itself.
INIT_EVENTS = {"early-init", "init", "charger", "late-init", "boot", "nonencrypted", "shutdown", "userspace-reboot-requested"}
SERVICE_COMMANDS = {"start", "stop", "restart", "enable", "exec_start", "reset"}
# Services whose script is in an APEX, which has to be in the build.
APEX_SERVICES = {"adbd": "com.android.adbd", "artd": "com.android.art", "derive_classpath": "com.android.sdkext",
                 "odsign": "com.android.art", "mediaprovider": "com.android.mediaprovider"}
PARTITIONS = {"system": "SYSTEM", "system_ext": "SYSTEM_EXT", "product": "PRODUCT", "vendor": "VENDOR", "odm": "ODM"}

ROOTS = "sys|proc|dev|system|system_ext|product|vendor|odm|apex|metadata|data|config"
PATH = re.compile(rf"(?<![\w/}}.$*)\]-])/(?:{ROOTS})(?:/[\w.@%$+,{{}}:-]+)+")
SOURCES = (".rs", ".cpp", ".cc", ".c", ".h", ".kt", ".java", ".sh")
# Folders beside this one that are in no image, or make an image's parts at build time.
NOT_IN_AN_IMAGE = {"image", "framework", "arm-translation", "aidl", "media-probe", "widget-probe", "arm-probe",
                   "gms-probe", "crash-probe", "moved-data-test", "moved-data", "build", "target", "microg"}


def sections(script):
    """[(first line, [commands])] of an init script."""
    found, held = [], ""
    for line in script.splitlines():
        line = held + line
        if line.endswith("\\"):
            held = line[:-1]
            continue
        held = ""
        words = line.strip()
        if not words or words.startswith("#"):
            continue
        if re.match(r"(on|service|import)\s", line):
            found.append((words, []))
        elif found:
            found[-1][1].append(words)
    return found


def event_of(trigger):
    """The event of an action's first line ("on post-fs && property:a=b"), or None."""
    for part in trigger[3:].split("&&"):
        if not part.strip().startswith("property:"):
            return part.strip()
    return None


def release_of(trigger):
    """The API level an action is for ("property:ro.build.version.sdk=36"), or None for any."""
    found = re.search(r"property:ro\.build\.version\.sdk=(\d+)", trigger)
    return int(found[1]) if found else None


def source_text(path):
    """A source file without its comments and its tests."""
    text = path.read_text(encoding="utf-8", errors="replace")
    if path.suffix == ".rs":
        text = re.split(r"#\[cfg\((?:all\()?test\b[^\n]*\]\s*\n\s*(?:pub )?mod ", text)[0]
    comment = ("#",) if path.suffix == ".sh" else ("//", "*", "/*")
    lines = [line for line in text.splitlines() if not line.strip().startswith(comment) or line.startswith("#!")]
    return "\n".join(line for line in lines if not line.startswith("#!"))


def init_scripts(guest):
    """DSA's init scripts, by path: those beside this file and each program's own."""
    return sorted(p for p in Path(guest).glob("*/*.rc") if p.parent.name not in NOT_IN_AN_IMAGE - {"image"})


def needs(guest=HERE.parent):
    """Everything DSA's part of the guest names of Android or of the kernel."""
    guest, found = Path(guest), set()
    for script in init_scripts(guest):
        where = script.relative_to(guest).as_posix()
        for first, commands in sections(script.read_text(encoding="utf-8")):
            words = first.split()
            trigger = first if words[0] == "on" else None
            if trigger:
                event = event_of(trigger)
                if event:
                    found.add(Need("event", event, where))
                for name in re.findall(r"property:([\w.-]+)=", trigger):
                    found.add(Need("property", name, where))
            elif words[0] == "service":
                found.add(Need("program", words[2], where))
            for command in ([first] if words[0] == "service" else []) + commands:
                parts = command.split()
                if trigger and parts[0] in SERVICE_COMMANDS and "$" not in parts[1]:
                    found.add(Need("service", parts[1], where))
                for name in re.findall(r"\$\{([\w.-]+)(?::-[^}]*)?\}", command):
                    found.add(Need("property", name, where))
                # What a mount names is its source and a place that is there; the file system is not below it yet.
                for path in PATH.findall(command):
                    found.add(Need("path", path.rstrip(".,:"), where, trigger))
    scripts = [p for p in (guest / "image").glob("*.sh")
               if not re.match(r"(fetch|make|pack|unpack|sign)", p.name)]
    for source in scripts + sorted(p for p in guest.rglob("*") if p.suffix in SOURCES and p.is_file()):
        parts = source.relative_to(guest).parts
        if source not in scripts and (parts[0] in NOT_IN_AN_IMAGE or {"test", "tests", "target", "build"} & set(parts)
                                      or "test" in source.stem.lower().split("_")
                                      or source.name.startswith("build") or source.suffix == ".sh"):
            continue
        for path in PATH.findall(source_text(source)):
            # A list of folders to look in, such as PATH's, may name one that is not there.
            if len(re.findall(r":/", path)) < 2:
                found.add(Need("path", path.rstrip(".,:"), "/".join(parts)))
    return sorted(found, key=lambda need: tuple(part or "" for part in need))


# What a build has. files: its members and their folders. mounts: (place, file system, first line
# of the action). contexts: the property names and prefixes its policy knows.
Android = namedtuple("Android", "sdk files services events mounts made contexts cgroups sockets")


def is_script(name):
    return re.fullmatch(r"[A-Z_]+/etc/init/(?:hw/)?[^/]+\.rc", name) is not None


def read_order(name):
    """init reads init.rc first, then each partition's folder by name."""
    folder = name.split("/", 1)[0]
    order = ["SYSTEM", "SYSTEM_EXT", "ODM", "VENDOR", "PRODUCT"]
    return ("/hw/" not in name, order.index(folder) if folder in order else len(order), name)


def android(names, read):
    """What a build has, from its target_files."""
    files = set()
    for name in names:
        parts = name.rstrip("/").split("/")
        files.update("/".join(parts[:end]) for end in range(1, len(parts) + 1))
    sdk = re.search(r"^ro\.(?:system\.)?build\.version\.sdk=(\d+)", read("SYSTEM/build.prop").decode(), re.M)
    services, events, mounts, made, sockets = set(), set(INIT_EVENTS), [], set(), set()
    for name in sorted(filter(is_script, names), key=read_order):
        for first, commands in sections(read(name).decode(errors="replace")):
            if first.startswith("service "):
                services.add(first.split()[1])
            for command in commands:
                words = command.split()
                if words[0] == "trigger":
                    events.add(words[1])
                elif words[0] == "mount" and len(words) > 3 and first.startswith("on "):
                    mounts.append((words[3].rstrip("/"), words[1], first))
                elif words[0] in ("mkdir", "symlink", "copy", "write") and len(words) > 1:
                    made.add(words[1 if words[0] in ("mkdir", "write") else 2].rstrip("/"))
                elif words[0] == "socket":
                    sockets.add(words[1])
    contexts = set()
    for name in names:
        if re.search(r"/etc/selinux/\w*property_contexts$", name):
            for line in read(name).decode(errors="replace").splitlines():
                words = line.split("#", 1)[0].split()
                # "ro." and the like say only who may set a property nobody declared.
                if len(words) > 1 and ":default_prop:" not in words[1]:
                    contexts.add(words[0])
    cgroups = set()
    for name in names:
        if name.endswith("/etc/cgroups.json"):
            table = json.loads(read(name))
            cgroups |= {entry["Path"] for entry in table.get("Cgroups", []) + [table.get("Cgroups2", {})] if "Path" in entry}
    return Android(int(sdk[1]) if sdk else None, files, services, events, mounts, made, contexts, cgroups, sockets)


# What make-image.py itself puts into Android's init.rc, which a pinned build does not have yet. It
# checks each of them in the image.
OWN_EVENTS = {"dsa-before-zygote"}


def with_scripts(build, guest=HERE.parent):
    """A pinned build as the image has it, with DSA's own init scripts beside Android's."""
    scripts = {f"VENDOR/etc/init/{p.name}": p.read_bytes() for p in init_scripts(guest)}
    own = android([*scripts, "SYSTEM/build.prop"], lambda name: scripts.get(name, b""))
    return build._replace(
        services=build.services | own.services, events=build.events | own.events | OWN_EVENTS, mounts=build.mounts + own.mounts,
        made=build.made | own.made, sockets=build.sockets | own.sockets)


def stage(trigger):
    """Where in the boot an action runs. One that waits for a property runs last."""
    event = event_of(trigger) if trigger else None
    return STAGES.index(event) if event in STAGES else len(STAGES)


def below(path, place):
    return path == place or path.startswith(place + "/")


def missing_path(need, build):
    """Why a path is not there on a build, or None."""
    path = need.name
    release = release_of(need.trigger) if need.trigger else None
    if release is not None and release != build.sdk:
        return None
    for place, kind in MOUNT_POINTS.items():
        # The empty folder itself is there.
        if not path.startswith(place + "/"):
            continue
        made = [trigger for at, filesystem, trigger in build.mounts
                if at == place and filesystem == kind and release_of(trigger) in (None, build.sdk)]
        if not made:
            return f"nothing mounts {kind} at {place}"
        if min(map(stage, made)) > stage(need.trigger):
            return f"{kind} is mounted at {place} only {min(made, key=stage)}"
        return None
    for root in CGROUP_ROOTS:
        if below(path, root):
            return None if root in build.cgroups else f"its table of control groups has no {root}"
    parts = path[1:].split("/")
    if parts[0] in ("proc", "sys", "metadata", "apex"):
        if parts[0] == "apex" and "$" not in parts[1] and "{" not in parts[1] and not parts[1].endswith(".xml"):
            if not any(f"{partition}/apex/{parts[1]}{kind}" in build.files
                       for partition in PARTITIONS.values() for kind in (".apex", ".capex")):
                return f"it has no APEX {parts[1]}"
        return None
    if parts[0] == "dev":
        if parts[1] == "socket":
            return None if len(parts) < 3 or parts[2] in build.sockets else f"no service has a socket {parts[2]}"
        if parts[1] in DEVICE_NODES or parts[1].startswith(("host-", "dsa")) or any(below(path, at) for at in build.made):
            return None
        return ("image_needs.py does not know who makes it: add it to DEVICE_NODES if the kernel or ueventd does on "
                "any Android")
    if parts[0] == "config":
        return None if any(at == "/config" for at, *_ in build.mounts) else "nothing mounts configfs at /config"
    if parts[0] == "data":
        top = "/" + "/".join(parts[:3 if parts[1] in ("misc", "misc_ce", "misc_de") else 2])
        ours = len(parts) > 2 and parts[2].startswith("dsa")
        known = ours or "{" in top or "$" in top or any(below(made, top) for made in build.made)
        # An app's own folder is made with the app.
        return None if known or parts[1] in ("data", "user", "user_de", "local") else f"nothing in its scripts makes {top}"
    return None if exists(path, build) else "it is not in the build"


def exists(path, build):
    """Whether a file of a partition is there. What DSA puts there itself carries its name."""
    parts = path[1:].split("/")
    if any(part.startswith(("dsa", "libdsa", "Dsa", "DSA")) for part in parts) or {"su", "arm64"} & set(parts[-1:]):
        return True
    name = "/".join([PARTITIONS[parts[0]], *parts[1:]]) if parts[0] in PARTITIONS else None
    return name is None or name in build.files or any(below(path, made) for made in build.made)


# Files the image gets from elsewhere than this folder's scripts, each with what puts it there.
ADDED = {
    "/system/lib64/libberberis_exec_region.so": "the ARM translator",
    "/system/etc/ld.config.arm64.txt": "the ARM translator",
    "/product/etc/default-permissions": "make-image.py makes the folders a user's Google apps are laid over",
    "/product/etc/preferred-apps": "as above",
    "/product/framework": "as above",
    "/system_ext/app": "as above",
    "/system_ext/etc/default-permissions": "as above",
    "/system_ext/etc/preferred-apps": "as above",
    "/system_ext/lib64": "the ARM translator's bridge, which make-image.py puts there",
    "/vendor/etc/fstab": "make-image.py writes Android's table of disks",
    "/vendor/etc/fstab.dsa": "as above",
}


def known_property(name, contexts):
    if name.startswith(("ro.boot.", "init.svc.")) or name in contexts:
        return True
    return any(name.startswith(prefix.rstrip("*")) for prefix in contexts if prefix.endswith((".", "*", "_")))


def missing(need, build):
    """Why a build lacks what a need names, or None."""
    if need.kind == "path":
        return None if need.name in ADDED else missing_path(need, build)
    if need.kind == "program":
        return None if exists(need.name, build) else "the build has no such program, so the service never starts"
    if need.kind == "service":
        if need.name in build.services:
            return None
        apex = APEX_SERVICES.get(need.name)
        if apex and any(f"SYSTEM/apex/{apex}{kind}" in build.files for kind in (".apex", ".capex")):
            return None
        return "no script of the build has such a service, and init says so only in its log"
    if need.kind == "event":
        return None if need.name in build.events else "nothing of the build triggers it, so its commands never run"
    # A property DSA's own policy names is checked with that policy when the image is made.
    if need.name.startswith(("vendor.dsa.", "ro.vendor.dsa.", "persist.vendor.dsa.", "dsa.", "sys.dsa.")) or \
            known_property(need.name, build.contexts):
        return None
    return "the build's policy does not know the property, so nothing of Android sets it"


def problems(names, read, guest=HERE.parent):
    """What DSA's part of the guest needs and an image (its target_files) does not have. Only the init
    scripts that are in the image count: one made without a part of DSA has no script of it."""
    build, scripts = android(names, read), {name.rsplit("/", 1)[1] for name in names if is_script(name)}
    return [f"{need.where} needs the {need.kind} {need.name}, which this Android (API {build.sdk}) lacks: {why}"
            for need in needs(guest) if not need.where.endswith(".rc") or need.where.rsplit("/", 1)[1] in scripts
            for why in [missing(need, build)] if why]


# What the agent calls of Android. It is built against the SDK of one release and stubs of what the SDK
# hides, so the compiler cannot say that another release has no such class or method: the call would
# throw when it is made, on that release alone.
class Dex:
    """A dex file's classes by name, each read only when it is asked for."""

    def __init__(self, data):
        self.data = data
        (self.string_ids,) = struct.unpack_from("<I", data, 60)
        self.type_count, self.type_ids, _, self.protos, self.field_count, self.fields, self.method_count, self.methods, \
            class_count, self.class_defs = struct.unpack_from("<10I", data, 64)
        self.classes = {self.type(self.word(self.class_defs + 32 * i)): i for i in range(class_count)}

    def word(self, at):
        return struct.unpack_from("<I", self.data, at)[0]

    def number(self, at):
        value = shift = 0
        while True:
            byte = self.data[at]
            at += 1
            value |= (byte & 0x7F) << shift
            shift += 7
            if byte < 0x80:
                return value, at

    def string(self, index):
        _, at = self.number(self.word(self.string_ids + 4 * index))
        return self.data[at:self.data.index(0, at)].decode("utf-8", "replace")

    def type(self, index):
        return self.string(self.word(self.type_ids + 4 * index))

    def types(self, at):
        return [self.type(i) for i in struct.unpack_from(f"<{self.word(at)}H", self.data, at + 4)] if at else []

    def method(self, index):
        owner, proto, name = struct.unpack_from("<HHI", self.data, self.methods + 8 * index)
        _, result, parameters = struct.unpack_from("<3I", self.data, self.protos + 12 * proto)
        return self.type(owner), f"{self.string(name)}({''.join(self.types(parameters))}){self.type(result)}"

    def field(self, index):
        owner, kind, name = struct.unpack_from("<HHI", self.data, self.fields + 8 * index)
        return self.type(owner), f"{self.string(name)}:{self.type(kind)}"

    def members(self, name):
        """A class's superclass and interfaces, and the names of its own methods and fields."""
        _, _, above, interfaces, _, _, at, _ = struct.unpack_from("<8I", self.data, self.class_defs + 32 * self.classes[name])
        own = set()
        if at:
            counts = []
            for _ in range(4):
                count, at = self.number(at)
                counts.append(count)
            for count, numbers, named in zip(counts, (1, 1, 2, 2), (self.field, self.field, self.method, self.method)):
                index = 0
                for _ in range(count):
                    step, at = self.number(at)
                    index += step
                    for _ in range(numbers):
                        _, at = self.number(at)
                    own.add(named(index)[1])
        return ([] if above == 0xFFFFFFFF else [self.type(above)]) + self.types(interfaces), own


def dexes(data):
    with zipfile.ZipFile(io.BytesIO(data)) as archive:
        return [Dex(archive.read(name)) for name in archive.namelist() if re.fullmatch(r"classes\d*\.dex", name)]


# Named in the APK and never called: annotations the compiler leaves, and ways the libraries in it try
# one after another.
UNUSED_CALLS = ("Ldalvik/annotation/", "Lsun/misc/Unsafe;")


def missing_calls(apk, jars):
    """The classes, methods and fields an APK (its bytes) names that neither it nor the boot class
    path's jars (each one's bytes) have."""
    own = dexes(apk)
    everything = {}
    for dex in [dex for jar in jars for dex in dexes(jar)] + own:
        everything.update(dict.fromkeys(dex.classes, dex))
    read = {}

    def has(owner, member, seen):
        """True, False, or None when part of what it inherits is not there, which is said of that class."""
        if owner not in everything:
            return None
        if owner not in read:
            read[owner] = everything[owner].members(owner)
        above, members = read[owner]
        if member in members:
            return True
        answers = [has(name, member, seen | {owner}) for name in above if name not in seen]
        return True if True in answers else None if None in answers else False

    lacking = set()
    for dex in own:
        for name in {dex.type(i).lstrip("[") for i in range(dex.type_count)}:
            if name.startswith("L") and name not in everything:
                lacking.add(name)
        for index in range(dex.method_count):
            owner, member = dex.method(index)
            if owner.startswith("L") and has(owner, member, set()) is False:
                lacking.add(f"{owner}->{member}")
        for index in range(dex.field_count):
            owner, member = dex.field(index)
            if has(owner, member, set()) is False:
                lacking.add(f"{owner}->{member}")
    return sorted(name for name in lacking if not name.startswith(UNUSED_CALLS))


# The facts of the pinned builds: a line for each thing one of them has, with the builds that have it.
def kept(name):
    """Whether a member of a build is worth a line: programs, settings, libraries' folders and APEXes."""
    parts = name.split("/")
    return parts[0] in PARTITIONS.values() and (len(parts) <= 3 or parts[1] == "apex" and len(parts) == 3
                                                or parts[1] in ("bin", "etc") and len(parts) <= 4)


def facts(build, build_id):
    lines = [("build", build_id), ("sdk", str(build.sdk))]
    lines += [("file", name) for name in build.files if kept(name) and "\t" not in name]
    for kind in ("services", "events", "made", "contexts", "cgroups", "sockets"):
        lines += [(kind, name) for name in getattr(build, kind) if "\t" not in name]
    return lines + [("mount", "|".join(mount)) for mount in build.mounts]


def record(builds):
    """Writes FACTS from {"16-x86_64": (build id, names, read)}."""
    has = {}
    for key, (build_id, names, read) in builds.items():
        for line in facts(android(names, read), build_id):
            has.setdefault(line, []).append(key)
    every = list(builds)
    text = [f"# What each pinned Android build has (image_needs.py record). The builds: {' '.join(every)}"]
    text += [f"{kind}\t{name}\t{'all' if keys == every else ' '.join(keys)}" for (kind, name), keys in sorted(has.items())]
    FACTS.write_bytes(("\n".join(text) + "\n").encode())


def recorded(path=FACTS):
    """{"16-x86_64": (build id, Android)} from FACTS."""
    lines = path.read_text(encoding="utf-8").splitlines()
    every = lines[0].split("The builds: ")[1].split()
    found = {key: {} for key in every}
    for line in lines[1:]:
        kind, name, keys = line.split("\t")
        for key in every if keys == "all" else keys.split():
            found[key].setdefault(kind, []).append(name)
    return {key: (has["build"][0], Android(
        int(has["sdk"][0]), set(has["file"]), set(has["services"]), set(has["events"]),
        [tuple(mount.split("|", 2)) for mount in has["mount"]], set(has["made"]), set(has["contexts"]),
        set(has["cgroups"]), set(has["sockets"]))) for key, has in found.items()}


def pinned_problems(guest=HERE.parent, builds=None):
    """What DSA's part of the guest needs and a pinned build does not have, for each build."""
    wanted, found = needs(guest), []
    for key, (_, build) in (builds or recorded()).items():
        build = with_scripts(build, guest)
        for need in wanted:
            why = missing(need, build)
            if why:
                found.append(f"{key}: {need.where} needs the {need.kind} {need.name}: {why}")
    return found


def main(arguments):
    if arguments[:1] == ["record"] and len(arguments) > 1:
        ids = {f"{i['android_major']}-{i['arch']}": i["build_id"]
               for i in json.loads((HERE / "inputs.json").read_text())["images"]}
        builds = {}
        for argument in arguments[1:]:
            key, path = argument.split("=", 1)
            archive = zipfile.ZipFile(path)
            builds[key] = (ids[key], archive.namelist(), archive.read)
        record(builds)
        return 0
    if arguments == ["check"]:
        found = pinned_problems()
        print("\n".join(found) or "each pinned Android build has what DSA's part of the guest needs")
        return bool(found)
    print(__doc__, file=sys.stderr)
    return 2


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
