"""Keeps what belongs to one guest system out of the shared core (dsx/).

The core's protocol was DSA's, moved over whole, and for weeks every new message of Android's
was added to it, because nothing said no. This says no. It fails when:

- a definition in dsx/ has a package, a file, a message, an enum or an enum's value named after one
  system (WORDS below), or the core's Rust has a public type or a package that is;
- a message of the control channel's definition is used by no code of the core. Such a message is
  one system's: it goes into that system's own definition (subsystems/<name>/protocol).

What is still there is in core-names.txt, each with its reason. That list only gets shorter: a name
that is gone must leave it, and LIMIT is how many it has.

Usage: uv run scripts/tests/core_names.py [repository root]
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
# How many names core-names.txt has. It goes down with the list and never up: a new name of one
# system in the core is moved out, not listed.
LIMIT = 17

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
            for value in re.findall(r"^\s*([A-Z][A-Z0-9_]+)\s*=\s*\d+", inside, re.M):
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


def said_by_the_core(root: Path, definitions: dict[str, str]) -> set[str]:
    """The control channel's messages that the core's own code names, and what those hold."""
    variants = {
        "".join(part[:1].upper() + part[1:] for part in field.split("_")): kind
        for kind, field in re.findall(r"^\s*(\w+)\s+(\w+)\s*=\s*\d+;", definitions.get("Envelope", ""), re.M)
    }
    said: set[str] = set()
    for path in rust(root):
        text = COMMENT.sub("", path.read_text(encoding="utf-8"))
        # The vectors and the protocol's own tests name every message; that is not a use.
        if "protocol" in path.parts and "tests" in path.parts or "control" not in text:
            continue
        # A name counts when it comes from `control`: other definitions have messages of the same name.
        for path_of in re.findall(r"\bcontrol::((?:\w+::)*\w+)", text):
            said |= set(path_of.split("::"))
        for group in re.findall(r"\bcontrol::\{((?:[^{}]|\{[^{}]*\})*)\}", text):
            said |= set(re.findall(r"\b[A-Z]\w+", group))
        if re.search(r"\bcontrol::(?:\{[^;]*)?\benvelope\b", text):
            said |= {variants[v] for v in re.findall(r"\bBody::([A-Z]\w+)", text) if v in variants}
    # The core's other definitions carry some of the same messages.
    for path in protos(root):
        said |= set(re.findall(r"\bdsx\.control\.v1\.(\w+)", COMMENT.sub("", path.read_text(encoding="utf-8"))))
    said &= set(definitions)
    left = set(said)
    while left:
        holds = {word for name in left for word in re.findall(r"\b[A-Z]\w+", definitions[name])}
        left = (holds & set(definitions)) - said
        said |= left
    return said


def listed(path: Path) -> dict[str, str]:
    found = {}
    if path.exists():
        for line in path.read_text(encoding="utf-8").splitlines():
            if line.strip() and not line.startswith("#"):
                name, _, why = line.partition(" ")
                found[name] = why.strip()
    return found


def check(root: Path, exceptions: dict[str, str], limit: int) -> list[str]:
    problems = []
    found = named_after_a_system(root)
    for name, where in found.items():
        if name not in exceptions:
            problems.append(
                f"{where}: {name} is named after one guest system. What every guest has gets a name that fits "
                "every guest; what one has goes under subsystems/<name>/"
            )
    for name, why in exceptions.items():
        if name not in found:
            problems.append(f"core-names.txt: {name} is not in the core any more; take it off and lower LIMIT")
        elif not why:
            problems.append(f"core-names.txt: {name} has no reason")
    if len(exceptions) != limit:
        problems.append(
            f"core-names.txt has {len(exceptions)} names and LIMIT is {limit}; the list only gets shorter"
        )
    definitions: dict[str, str] = {}
    for file in ("control.proto", "envelope.proto"):
        path = root / "dsx/protocol" / file
        definitions |= blocks(COMMENT.sub("", path.read_text(encoding="utf-8")))
    spare = set(definitions) - said_by_the_core(root, definitions) - {"Envelope", "SystemMessage"}
    for name in sorted(spare):
        problems.append(
            f"dsx/protocol/control.proto: no code of the core uses {name}. A message of one system goes into "
            "subsystems/<name>/protocol"
        )
    return problems


def main(root: Path) -> int:
    problems = check(root, listed(root / "scripts/tests/core-names.txt"), LIMIT)
    for problem in problems:
        print(problem)
    if problems:
        print(f"{len(problems)} problem(s); see dsx/protocol/README.md, \"What belongs here\"")
        return 1
    print(f"ok    the core names no guest system ({LIMIT} known exceptions)")
    return 0


if __name__ == "__main__":
    sys.exit(main(Path(sys.argv[1]) if len(sys.argv) > 1 else Path(__file__).resolve().parents[2]))
