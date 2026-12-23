#!/usr/bin/env python3
"""Writes stream.schema: how gfxstream lays Vulkan calls out in its stream.

The guest's encoder and gfxstream's own host decoder are generated from one registry. This
script reads the host side of that output from a checkout of the pinned gfxstream (never
vendored; fetch.sh of the native renderer fetches it) and writes the layout alone, as one
line for each struct and each command. build.rs turns the lines into Rust.

    uv run --no-project dsx/hal/graphics/webgpu/extract_schema.py <gfxstream checkout> [--check]

A statement it does not know stops it, so a change of the layout upstream is never skipped.
With --check it compares with the checked-in file instead of writing it.

A kind is written in prefix form:

    u8 u16 u32 i32 i64 f32 u64     a little-endian scalar
    be32 be64                      a big-endian scalar (counts the encoder writes itself)
    handle                         a handle, 8 bytes
    S:Name                         a struct
    str, strs                      a length and bytes; a count and that many strings
    opt K                          8 bytes that are not 0 when K follows
    when COND K                    K follows only when COND holds
    vec LEN K, arr N K             LEN (an expression of other fields) or N of K
"""

import re
import subprocess
import sys
import xml.etree.ElementTree as ElementTree
from pathlib import Path

HERE = Path(__file__).resolve().parent
OUT = HERE / "stream.schema"
MARSHALING = "host/vulkan/cereal/common/goldfish_vk_reserved_marshaling.cpp"
DECODER = "host/vulkan/VkDecoder.cpp"
SUB_DECODER = "host/vulkan/VkSubDecoder.cpp"
REGISTRY = "codegen/vulkan/vulkan-docs-next/xml/vk.xml"
OPCODES = "host/vulkan/cereal/common/goldfish_vk_marshaling.h"

SCALARS = {
    "uint8_t": "u8", "char": "u8", "uint16_t": "u16", "uint32_t": "u32", "int32_t": "i32",
    "int": "i32", "float": "f32", "uint64_t": "u64", "int64_t": "i64", "size_t": "u64",
    "double": "f64", "VkSampleMask": "u32",
}


def source(tree: Path, path: str) -> str:
    """The file as the pinned commit has it, without the patches a checkout may carry."""
    done = subprocess.run(["git", "-C", str(tree), "show", f"HEAD:{path}"],
                          capture_output=True, check=True)
    return done.stdout.decode("utf-8")


class Registry:
    def __init__(self, xml: str):
        root = ElementTree.fromstring(xml)
        self.wide = {"VkFlags64", "VkDeviceSize", "VkDeviceAddress"}
        for node in root.iter("type"):
            name = node.findtext("name") or node.get("name")
            if node.findtext("type") == "VkFlags64" and name:
                self.wide.add(name)
                for key in ("bitvalues", "requires"):
                    if node.get(key):
                        self.wide.add(node.get(key))
        self.structs = {node.get("name") for node in root.iter("type")
                        if node.get("category") in ("struct", "union")}
        self.values: dict[str, int] = {}
        self.results: set[str] = set()
        aliases: dict[str, str] = {}
        for group in root.iter("enums"):
            for node in group.iter("enum"):
                self.add(node, aliases, None)
                if group.get("name") == "VkResult":
                    self.results.add(node.get("name"))
        for owner in list(root.iter("feature")) + list(root.iter("extension")):
            for node in owner.iter("enum"):
                self.add(node, aliases, owner.get("number"))
                if node.get("extends") == "VkResult":
                    self.results.add(node.get("name"))
        for name, target in aliases.items():
            while target in aliases:
                target = aliases[target]
            if target in self.values:
                self.values[name] = self.values[target]

    def add(self, node, aliases, number) -> None:
        name = node.get("name")
        if node.get("alias"):
            aliases[name] = node.get("alias")
        elif node.get("bitpos"):
            self.values[name] = 1 << int(node.get("bitpos"))
        elif node.get("offset"):
            block = int(node.get("extnumber") or number)
            value = 1000000000 + (block - 1) * 1000 + int(node.get("offset"))
            self.values[name] = -value if node.get("dir") == "-" else value
        elif re.fullmatch(r"-?\d+|0x[0-9a-fA-F]+", node.get("value") or ""):
            self.values[name] = int(node.get("value"), 0)
        elif node.get("value") == "(~0U)":
            self.values[name] = 0xFFFFFFFF

    def scalar(self, name: str) -> str:
        if name in SCALARS:
            return SCALARS[name]
        if name in self.structs:
            raise ValueError(f"{name} is a struct, not a scalar")
        return "u64" if name in self.wide else "u32"


F = r"\$(\w+)"
LEN = r"((?:(?!sizeof).)+?) \* sizeof\((?:const )?(\w+)\)"


def length(text: str) -> str:
    text = text.strip()
    text = re.sub(r"\(uint32_t\)", "", text).replace(" ", "")
    while text.startswith("(") and text.endswith(")") and balanced(text[1:-1]):
        text = text[1:-1]
    return text.replace("$", "")


def balanced(text: str) -> bool:
    depth = 0
    for char in text:
        depth += (char == "(") - (char == ")")
        if depth < 0:
            return False
    return depth == 0


def normalize(text: str) -> str:
    text = re.sub(r"//.*", "", text)
    text = re.sub(r"^#.*$", "", text, flags=re.M)
    text = re.sub(r"\s+", " ", text)
    text = re.sub(r"forUnmarshaling ?->", "$", text)
    text = text.replace("readStreamPtrPtr", "ptr").replace("vkReadStream", "vkStream")
    text = text.replace("readStream->", "vkStream->").replace("(readStream,", "(vkStream,")
    text = text.replace("( ", "(")
    # The host turns on every optional layout rule of the stream, so they always hold.
    text = re.sub(r"vkStream->getFeatureBits\(\) & VULKAN_STREAM_FEATURE_\w+", "1", text)
    text = re.sub(r"\(\(!\(1\) \|\| (.+?)\)\) \{", r"(\1) {", text)
    return text


class Parser:
    """Reads one function's statements in order."""

    def __init__(self, text: str, registry: Registry, where: str):
        self.text, self.at, self.registry, self.where = text.strip(), 0, registry, where

    def take(self, pattern: str):
        match = re.compile(pattern + r"\s*").match(self.text, self.at)
        if match:
            self.at = match.end()
        return match

    def fail(self):
        raise ValueError(f"{self.where}: not known: {self.text[self.at:self.at + 400]}")

    def done(self) -> bool:
        return self.at >= len(self.text)

    def block(self) -> "Parser":
        """The text up to the brace that closes the one just taken."""
        depth, start = 1, self.at
        while depth:
            depth += (self.text[self.at] == "{") - (self.text[self.at] == "}")
            self.at += 1
        inner = self.text[start:self.at - 1]
        while self.at < len(self.text) and self.text[self.at] == " ":
            self.at += 1
        return Parser(inner, self.registry, self.where)

    def pointee(self) -> tuple[str, str]:
        """What a pointer points at, once memory for it has been taken."""
        scalar = self.registry.scalar
        if m := self.take(r"vkStream->alloc\(\(void\*\*\)&" + F + r", sizeof\((?:const )?(\w+)\)\);"):
            name, kind = m[1], m[2]
            if self.take(r"reservedunmarshal_\w+\(vkStream, \w+, \(\w+\*\)\(\$" + name + r"\), ptr\);"):
                return name, f"S:{kind}"
            if self.take(r"memcpy\(\(\w+\*\)\$" + name + r", \*ptr, sizeof\((?:const )?\w+\)\); "
                         r"\*ptr \+= sizeof\((?:const )?\w+\);"):
                return name, scalar(kind)
            if self.take(r"memcpy\(\(size_t\*\)&\(\*\$" + name + r"\), \(\*ptr\), 8\); "
                         r"android::base::Stream::fromBe64\(\(uint8_t\*\)&\(\*\$" + name + r"\)\); \*ptr \+= 8;"):
                return name, "be64"
            if self.take(r"uint64_t (\w+); memcpy\(\(uint64_t\*\)&\w+, \*ptr, 8\); \*ptr \+= 8; "
                         r"\*\(\w+\*\)\$" + name + r" = [^;]+;"):
                return name, "handle"
            self.fail()
        if m := self.take(r"vkStream->alloc\(\(void\*\*\)&" + F + r", " + LEN + r"\);"):
            return m[1], self.elements(m[1], length(m[2]), m[3])
        self.fail()

    def elements(self, name: str, count: str, kind: str) -> str:
        if self.take(r"for \(uint32_t i = 0; i < \(uint32_t\)[^;]+; \+\+i\) \{ "
                     r"reservedunmarshal_\w+\(vkStream, \w+, \(\w+\*\)\(\$" + name + r" \+ i\), ptr\); \}"):
            return f"vec {count} S:{kind}"
        if self.take(r"memcpy\(\(\w+\*\)\$" + name + r", \*ptr, [^;]+\); \*ptr \+= [^;]+;"):
            return f"vec {count} {self.registry.scalar(kind)}"
        if self.take(r"if \([^{]+\) \{ uint8_t\* \w+ = \(uint8_t\*\)\(\*ptr\);"):
            rest = self.block()
            if not re.search(r"memcpy\(&tmpval, \w+ \+ k \* 8, sizeof\(uint64_t\)\);", rest.text):
                self.fail()
            return f"vec {count} handle"
        self.fail()

    def fields(self) -> list[tuple[str, str]]:
        out: list[tuple[str, str]] = []
        while not self.done():
            out.extend(self.field())
        return out

    def field(self) -> list[tuple[str, str]]:
        scalar = self.registry.scalar
        big = r"android::base::Stream::fromBe64\(\(uint8_t\*\)&\$?\w+\); \*ptr \+= 8;"
        if self.take(r"memcpy\(\(VkStructureType\*\)&\$sType, \*ptr, sizeof\(VkStructureType\)\); "
                     r"\*ptr \+= sizeof\(VkStructureType\); (?:\$sType = \w+; )?if \(rootType == \w+\) \{ rootType = \$sType; \}"):
            if self.take(r"uint32_t pNext_size; memcpy\(\(uint32_t\*\)&pNext_size, \*ptr, sizeof\(uint32_t\)\); "
                         r"android::base::Stream::fromBe32\(\(uint8_t\*\)&pNext_size\); "
                         r"\*ptr \+= sizeof\(uint32_t\); \$pNext = nullptr; if \(pNext_size\) \{"):
                self.block()
                return [("", "chain")]
            self.fail()
        if m := self.take(r"uint32_t (has\w+) = 1; if \(1\) \{"):
            self.block()
            return [(m[1], "be32")]
        if m := self.take(r"memcpy\(\((\w+)\*\)&" + F + r", \*ptr, sizeof\((\w+)\)\); \*ptr \+= sizeof\(\w+\);"):
            return [(m[2], scalar(m[1]))]
        # A size the encoder writes itself, or a function pointer.
        if m := self.take(r"memcpy\(\((?:size_t|PFN_\w+|VkDeferredOperationKHR)\*\)&" + F + r", \(\*ptr\), 8\); " + big):
            return [(m[1], "be64")]
        if m := self.take(r"if \(1\) \{ memcpy\(\(\w+\*\*\)&" + F + r", \(\*ptr\), 8\); " + big + r" \} if \(\$(\w+)\) \{"):
            return [self.optional(m[1], self.block())]
        if m := self.take(r"if \(1\) \{ memcpy\(\(\w+\*\*\)&" + F + r", \(\*ptr\), 8\); " + big
                          + r" if \(\$\w+\) \{ vkStream->loadStringInPlaceWithStreamPtr\([^;]+; \} \} "
                          r"else \{ vkStream->loadStringInPlaceWithStreamPtr\([^;]+; \}"):
            return [(m[1], "opt str")]
        if m := self.take(r"memcpy\(\(\w+\*\*\)&" + F + r", \(\*ptr\), 8\); " + big):
            if self.take(r"if \(\$" + m[1] + r"\) \{"):
                return [self.optional(m[1], self.block())]
            # An address the callee never follows (a callback's user data).
            return [(m[1], "be64")]
        if m := self.take(r"vkStream->loadStringInPlaceWithStreamPtr\(\(char\*\*\)&" + F + r", ptr\);"):
            return [(m[1], "str")]
        if m := self.take(r"vkStream->loadStringArrayInPlaceWithStreamPtr\(\(char\*\*\*\)&" + F + r", ptr\);"):
            return [(m[1], "strs")]
        if m := self.take(r"uint64_t (\w+); memcpy\(\(uint64_t\*\)&\w+, \*ptr, 1 \* 8\); \*ptr \+= 1 \* 8; "
                          r"\*\(\w+\*\)&" + F + r" = [^;]+;"):
            return [(m[2], "handle")]
        if m := self.take(r"reservedunmarshal_(\w+)\(vkStream, \w+, \(\w+\*\)\(&" + F + r"\), ptr\);"):
            return [(m[2], f"S:{m[1]}")]
        if m := self.take(r"memcpy\(\((\w+)\*\)" + F + r", \*ptr, (\w+) \* sizeof\((?:const )?\w+\)\); \*ptr \+= [^;]+;"):
            return [(m[2], f"arr {self.count(m[3])} {scalar(m[1])}")]
        if m := self.take(r"for \(uint32_t i = 0; i < \(uint32_t\)(\w+); \+\+i\) \{ "
                          r"reservedunmarshal_(\w+)\(vkStream, \w+, \(\w+\*\)\(" + F + r" \+ i\), ptr\); \}"):
            return [(m[3], f"arr {self.count(m[1])} S:{m[2]}")]
        if re.compile(r"vkStream->alloc").match(self.text, self.at):
            return [self.pointee()]
        if m := self.take(r"if \((\(.+?\))\) \{"):
            name, kind = self.block().pointee()
            self.take(r"else \{ \$" + name + r" = 0; \}")
            return [(name, f"when {self.condition(m[1])} {kind}")]
        self.fail()

    def count(self, text: str) -> int:
        return int(text) if text.isdigit() else self.registry.values[text]

    def condition(self, text: str) -> str:
        return re.sub(r"\bVK_\w+", lambda c: str(self.registry.values[c[0]]), length(text))

    def optional(self, name: str, body: "Parser") -> tuple[str, str]:
        if m := body.take(r"if \(((?:(?!\) \{).)+)\) \{"):
            condition, inner = m[1], body.block()
            if body.take(r"else \{ \$" + name + r" = 0; \}"):
                condition = self.condition(condition)
                found, kind = inner.pointee()
                assert found == name and inner.done()
                return name, f"opt when {condition} {kind}"
            self.fail()
        found, kind = body.pointee()
        if found != name or not body.done():
            body.fail()
        return name, f"opt {kind}"


def functions(text: str, prefix: str):
    for m in re.finditer(rf"^void {prefix}(\w+)\([^{{;]*\) \{{\n(.*?)^\}}", text, re.M | re.S):
        yield m[1], m[2]


def cases(text: str):
    """Each `case OP_x: { ... }` of a decoder's switch."""
    for m in re.finditer(r"^            case OP_(\w+): \{\n(.*?)^            \}", text, re.M | re.S):
        yield m[1], m[2]


DECLARATION = re.compile(r"\s*((?:const )?\w+)(\*{0,2}) (?!cgen_var)(\w+)(?:\[\d+\])?;")
NOISE = [
    r"for \([^{]+\{ boxed_\w+_preserve\[i\][^}]+\}",
    r'GFXSTREAM_TRACE_EVENT\([^;]+;',
    r"vkStream->unsetHandleMapping\(\);",
    r"auto \w+ = (?:dispatch|unbox)_\w+\(\$?\w+\);",
    r"auto vk = [^;]+;",
    # Destroying keeps the guest's own number beside the driver's handle.
    r"\w+\*? boxed_\w+_preserve;",
    r"vkStream->alloc\(\(void\*\*\)&boxed_\w+_preserve, [^;]+;",
    r"boxed_\w+_preserve = \$?\w+;",
    r"\$?\w+ = try_unbox_\w+\(\$?\w+\);",
]


def command(name: str, body: str, registry: Registry):
    early = 0 < body.find("seqnoPtr->fetch_add") < body.find("CC_LIKELY(vk)")
    head = re.split(r"\n\s+if \(m_logCalls\)", body)[0]
    # What changes handles into the host driver's own is between the reading and the call.
    text = normalize(head)
    for noise in NOISE:
        text = re.sub(noise, "", text)
    names: list[tuple[str, str]] = []
    text = text.strip()
    # The address a mapping gets, 8 bytes; no guest asks the host for one.
    text = text.replace("void***", "uint64_t**").replace("sizeof(void*)", "sizeof(uint64_t)")
    text = re.sub(r"memcpy\(\(void\*\*\)(\w+), \*ptr, sizeof\(uint64_t\)", r"memcpy((uint64_t*)\1, *ptr, sizeof(uint64_t)", text)
    while m := DECLARATION.match(text):
        names.append((m[3], m[1].replace("const ", "") + m[2]))
        text = text[m.end():]
    text = text.strip()
    for param, _ in names:
        text = re.sub(rf"(?<![\w$]){param}\b(?!->)", "$" + param, text)
    text = re.sub(r"\s+", " ", text)
    text = re.split(r"(?:if \(\$\w+\) \{ )+(?:for \([^{]+\{ )?(?:m_state->transform|transform_tohost_)", text)[0]
    fields = Parser(text, registry, name).fields()
    if [f[0] for f in fields] != [n[0] for n in names]:
        raise ValueError(f"{name}: read {[f[0] for f in fields]}, declared {[n[0] for n in names]}")
    # The calls no instance exists for yet have no driver to look up first.
    called = body.find("CC_LIKELY(vk)")
    if called < 0:
        called = body.find("m_state->on_")
    if called < 0:
        raise ValueError(f"{name}: nothing is called")
    tail = body[called:]
    replied = []
    writes = "commitWrite" in tail
    if writes:
        after = normalize(tail)
        for param, kind in names:
            if re.search(rf"(?:marshal_\w+\(vkStream, \w+, \(\w+\*\)\({param}(?: \+ i)?\)\)"
                         rf"|vkStream->write\(\(\w+\*\){param},"
                         rf"|\(uint64_t\)\(\*{param}\); vkStream->putBe64)", after):
                replied.append(param)
    result = "void"
    if m := re.search(rf"vkStream->write\(\s*&{name}_(\w+)_return,", tail):
        result = {"VkResult": "i32"}.get(m[1]) or registry.scalar(m[1])
    return fields, replied, result if writes else "none", early


def main() -> int:
    tree = Path(sys.argv[1])
    registry = Registry(source(tree, REGISTRY))
    marshaling = source(tree, MARSHALING)
    lines = [
        "# Written by extract_schema.py from the pinned gfxstream; do not edit.",
        "# How a Vulkan call lies in gfxstream's stream. extract_schema.py explains the kinds.",
        f"# gfxstream {subprocess.run(['git', '-C', str(tree), 'rev-parse', 'HEAD'], capture_output=True, text=True, check=True).stdout.strip()}",
        "",
    ]

    structs = {}
    for name, body in functions(marshaling, "reservedunmarshal_"):
        if name == "extension_struct":
            continue
        text = re.sub(r"\s+", " ", normalize(body)).strip()
        structs[name] = Parser(text, registry, name).fields()

    # Which struct a pNext's type names. Three of gfxstream's own share a type with a struct of
    # the registry, and what they hang from tells them apart.
    private = {}
    chained = []
    switch = marshaling[marshaling.index("case VK_STRUCTURE_TYPE", marshaling.rindex("void reservedunmarshal_extension_struct(")):]
    for m in re.finditer(r"^        case (VK_STRUCTURE_TYPE_\w+): \{\n(.*?)^        \}", switch, re.M | re.S):
        value = registry.values.get(m[1])
        if value is None:
            value = private_value(tree, m[1])
        if "switch (rootType)" in m[2]:
            for inner in re.finditer(r"(?:case (VK_STRUCTURE_TYPE_\w+)|(default)): \{\s*reservedunmarshal_(\w+)\(", m[2]):
                root = registry.values[inner[1]] if inner[1] else "-"
                chained.append((value, root, inner[3]))
        else:
            inner = re.search(r"reservedunmarshal_(\w+)\(", m[2])
            chained.append((value, "-", inner[1]))
        private[m[1]] = value

    for name, fields in structs.items():
        lines.append(f"struct {name}")
        lines += [f"  {field} {kind}" if field else f"  {kind}" for field, kind in fields]
    lines.append("")
    seen = set()
    for value, root, name in chained:
        # A root that names the default's struct again says nothing more.
        default = next((n for v, r, n in chained if v == value and r == "-"), None)
        if root != "-" and name == default or (value, root) in seen:
            continue
        seen.add((value, root))
        lines.append(f"chain {value} {root} {name}")
    lines.append("")

    opcodes = dict(re.findall(r"#define OP_(vk\w+) (\d+)", source(tree, OPCODES)))
    recorded = {name for name, _ in cases(source(tree, SUB_DECODER))}
    for name, body in cases(source(tree, DECODER)):
        fields, replied, result, early = command(name, body, registry)
        flags = " early" if early else ""
        flags += " recorded" if name in recorded else ""
        lines.append(f"command {name} {opcodes[name]} {result}{flags}")
        lines += [f"  {field} {kind}{' <' if field in replied else ''}" for field, kind in fields]
    lines.append("")

    # Only the values the Rust code names.
    wanted = set()
    for path in sorted(HERE.rglob("*.rs")):
        wanted |= set(re.findall(r"\bvk::([A-Z][A-Z0-9_]+[A-Za-z0-9_]*)\b", path.read_text(encoding="utf-8")))
    for name in sorted(wanted):
        value = registry.values.get("VK_" + name)
        if value is None:
            value = private.get("VK_" + name)
        if value is None:
            raise ValueError(f"the registry has no VK_{name}")
        kind = "result" if "VK_" + name in registry.results else "const"
        lines.append(f"{kind} {name} {value}")

    text = "\n".join(lines) + "\n"
    if "--check" in sys.argv:
        if OUT.read_text(encoding="utf-8") != text:
            print("stream.schema is not what extract_schema.py writes from this gfxstream; run it again",
                  file=sys.stderr)
            return 1
        return 0
    OUT.write_bytes(text.encode("utf-8"))
    return 0


def private_value(tree: Path, name: str) -> int:
    """The type of a struct of gfxstream's own, which has a number of its own beside the registry's."""
    def grep(pattern: str) -> str:
        return subprocess.run(["git", "-C", str(tree), "grep", "-hE", pattern, "HEAD"],
                              capture_output=True, text=True, check=True).stdout
    entry = re.search(r"_ENUM\(VkStructureType, (\d+)\)", grep(rf"define {name} VK_GOOGLE"))
    number = re.search(r"_NUMBER +(\d+)", grep(r"define VK_GOOGLE_GFXSTREAM_NUMBER +[0-9]"))
    return 1000000000 + 1000 * (int(number[1]) - 1) + int(entry[1])


if __name__ == "__main__":
    sys.exit(main())
