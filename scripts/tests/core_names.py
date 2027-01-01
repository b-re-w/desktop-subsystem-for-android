"""Keeps what belongs to one guest system out of the shared core (dsx/).

The core's protocol was DSA's, moved over whole, and for weeks every new message of Android's
was added to it, because nothing said no. This says no. It fails when:

- a definition in dsx/ has a package, a file, a message, an enum, a field or an enum's value named
  after one system (WORDS below), or the core's Rust has a public type or a package that is;
- a message of the control channel's or of the local API's definition is used by no code of the
  core. Such a message is one system's: it goes into that system's own definition
  (subsystems/<name>/protocol).

There is no list of exceptions: a name of one system is moved out of the core, not excused.

Usage: python3 scripts/tests/core_names.py [repository root]
"""

import re
import sys
from pathlib import Path

# A name is cut into words at its capitals and underscores, and a word of these is a system's.
WORDS = {
    "dsa", "dsl", "dsw", "dsg",
    "android", "apk", "apks", "adb", "gapps", "gms", "doze", "zygote", "keymint", "widevine",
    "ubuntu", "debian", "fedora", "zorin", "pylon", "galapagos",
}
# The core's two definitions that a system adds to. Each has the files of its messages, the module the
# Rust has them in, and the messages that only carry others.
CHANNELS = [
    (("control.proto", "envelope.proto"), "control", ("Envelope",)),
    (("host_api.proto", "host_api_envelope.proto"), "types", ("Envelope", "Request", "Response")),
]

COMMENT = re.compile(r"//[^\n]*|/\*.*?\*/", re.S)
TOP = re.compile(r"^(message|enum)\s+(\w+)\s*\{", re.M)
PUBLIC = re.compile(r"^\s*pub\s+(?:unsafe\s+)?(?:struct|enum|trait|type|union)\s+(\w+)", re.M)


def words(name: str) -> set[str]:
    parts = re.findall(r"[A-Z]+(?![a-z])|[A-Z]?[a-z]+", name)
    return {part.lower() for part in parts}


def blocks(text: str) -> dict[str, str]:
    """Each top-level message and enum with what is between its braces."""
    found = {}
    for match in TOP.finditer(text):
        depth, at = 1, match.end()
        while depth:
            depth += {"{": 1, "}": -1}.get(text[at], 0)
            at += 1
        found[match.group(2)] = text[match.end() : at - 1]
    return found


def protos(root: Path) -> list[Path]:
    return sorted(p for p in root.glob("dsx/**/*.proto") if "target" not in p.parts)


def rust(root: Path) -> list[Path]:
    skipped = {"target", "generated"}
    return sorted(p for p in root.glob("dsx/**/*.rs") if not skipped & set(p.parts))


def named_after_a_system(root: Path) -> dict[str, str]:
    """Every name of the core that has a system's word in it, with where it is."""
    found: dict[str, str] = {}

    def look(name: str, where: str) -> None:
        if words(name) & WORDS:
            found.setdefault(name, where)

    for path in protos(root):
        where = path.relative_to(root).as_posix()
        text = COMMENT.sub("", path.read_text(encoding="utf-8"))
        look(path.stem, where)
        for package in re.findall(r'^package\s+([\w.]+);|java_package\s*=\s*"([^"]+)"', text, re.M):
            look("".join(package), where)
        for name, inside in blocks(text).items():
            look(name, where)
            for value in re.findall(r"\b(\w+)\s*=\s*\d+\s*;", inside):
                if not words(name) & WORDS:
                    look(value, where)
    for path in rust(root):
        if "tests" in path.parts:
            continue
        text = COMMENT.sub("", path.read_text(encoding="utf-8"))
        for name in PUBLIC.findall(text):
            look(name, path.relative_to(root).as_posix())
    for path in sorted(root.glob("dsx/**/Cargo.toml")):
        if "target" in path.parts:
            continue
        package = re.search(r'^\[package\][^\[]*?^name\s*=\s*"([^"]+)"', path.read_text(encoding="utf-8"), re.M | re.S)
        if package:
            look(package.group(1).replace("-", "_"), path.relative_to(root).as_posix())
    return found


def said_by_the_core(root: Path, definitions: dict[str, str], module: str, carriers: tuple[str, ...]) -> set[str]:
    """The messages of `definitions` that the core's own code names, and what those hold."""
    variants: dict[str, set[str]] = {}
    for carrier in carriers:
        for kind, field in re.findall(r"^\s*(\w+)\s+(\w+)\s*=\s*\d+;", definitions.get(carrier, ""), re.M):
            variants.setdefault("".join(part[:1].upper() + part[1:] for part in field.split("_")), set()).add(kind)
    said: set[str] = set()
    for path in rust(root):
        text = COMMENT.sub("", path.read_text(encoding="utf-8"))
        # The vectors and the protocol's own tests name every message; that is not a use.
        if "protocol" in path.parts and "tests" in path.parts:
            continue
        # A name counts when it comes from the definition's module: others have messages of the same name.
        if module == "types" and "host_api" not in text:
            continue
        modules = "|".join({module, *re.findall(rf"\b{module} as (\w+)", text)})
        if not re.search(rf"\b(?:{modules})::", text):
            continue
        for path_of in re.findall(rf"\b(?:{modules})::((?:\w+::)*\w+)", text):
            said |= set(path_of.split("::"))
        for group in re.findall(rf"\b(?:{modules})::\{{((?:[^{{}}]|\{{[^{{}}]*\}})*)\}}", text):
            said |= set(re.findall(r"\b[A-Z]\w+", group))
        for variant in re.findall(r"\bBody::([A-Z]\w+)", text):
            if re.search(rf"\b(?:{modules})::(?:\{{[^;]*)?\b(?:envelope|request|response)\b", text):
                said |= variants.get(variant, set())
    # The core's other definitions carry some of the same messages.
    package = "control" if module == "control" else "hostapi"
    for path in protos(root):
        said |= set(
            re.findall(rf"\bdsx\.{package}\.v1\.(\w+)", COMMENT.sub("", path.read_text(encoding="utf-8")))
        )
    said &= set(definitions)
    said -= set(carriers)
    left = set(said)
    while left:
        holds = {word for name in left for word in re.findall(r"\b[A-Z]\w+", definitions[name])}
        left = (holds & set(definitions)) - said - set(carriers)
        said |= left
    return said


def check(root: Path) -> list[str]:
    problems = [
        f"{where}: {name} is named after one guest system. What every guest has gets a name that fits every "
        "guest; what one has goes under subsystems/<name>/"
        for name, where in named_after_a_system(root).items()
    ]
    for files, module, carriers in CHANNELS:
        definitions: dict[str, str] = {}
        for file in files:
            path = root / "dsx/protocol" / file
            if path.exists():
                definitions |= blocks(COMMENT.sub("", path.read_text(encoding="utf-8")))
        said = said_by_the_core(root, definitions, module, carriers)
        for name in sorted(set(definitions) - said - set(carriers)):
            problems.append(
                f"dsx/protocol/{files[0]}: no code of the core uses {name}. A message of one system goes into "
                "subsystems/<name>/protocol"
            )
    return problems


def main(root: Path) -> int:
    problems = check(root)
    for problem in problems:
        print(problem)
    if problems:
        print(f"{len(problems)} problem(s); see dsx/protocol/README.md, \"What belongs here\"")
        return 1
    print("ok    the core names no guest system, and uses every message it has")
    return 0


if __name__ == "__main__":
    sys.exit(main(Path(sys.argv[1]) if len(sys.argv) > 1 else Path(__file__).resolve().parents[2]))
