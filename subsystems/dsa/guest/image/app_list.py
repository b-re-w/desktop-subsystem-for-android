"""The list of an image's apps, which is made with the image and lies beside its disks.

A host gives each app programs of its own name and icon, which have to be there before the app's
first process starts. Android says what its apps are only once it runs, which is too late for the
apps that start with it, so the image says it: the package of each app, its name in each language
and its icon, as Android's own list gives them. When Android says something else, that counts.

The list is a zip (LIST_NAME) of

- apps.json: {"format": 1, "apps": [{"package", "names": {language tag: name}, "languages": [tag]}]},
  where the tag "" is the name in every language that has none of its own, and "languages" are the
  others the app has any text in, which decide the language Android shows it in;
- icons/<package>.png: the icon, ICON_SIZE pixels wide and high. An app that names no icon has none
  here, nor has one whose icon cannot be drawn outside Android, which the image step says.

dsa_host_core::image_apps reads it, and both sides' tests share testdata/apps.json.
"""
import base64
import io
import json
import struct
import zipfile
from xml.sax.saxutils import quoteattr

from android_resources import (ARSC_ENTRY_COMPACT, ARSC_ENTRY_COMPLEX, ARSC_PACKAGE, ARSC_TABLE, ARSC_TYPE,
                               XML_END_ELEMENT, XML_FILE, XML_NO_INDEX, XML_RESOURCE_MAP,
                               XML_START_ELEMENT, XML_STRING_POOL, arsc_entry_offsets, complex_dimension,
                               xml_strings)

LIST_NAME = "apps.zip"
FORMAT = 1
# The largest a program's icon is on the host, and what the guest's agent draws a list's icons at.
ICON_SIZE = 256

TYPE_REFERENCE, TYPE_ATTRIBUTE, TYPE_STRING, TYPE_FLOAT = 0x01, 0x02, 0x03, 0x04
TYPE_DIMENSION, TYPE_FRACTION, TYPE_DYNAMIC_REFERENCE = 0x05, 0x06, 0x07
TYPE_BOOLEAN = 0x12
FIRST_INT, LAST_INT = 0x10, 0x1F
FIRST_COLOR, LAST_COLOR = 0x1C, 0x1F

# Attributes are known by their resource, as a build may drop their names.
ATTRIBUTES = {
    0x01010001: "label", 0x01010002: "icon", 0x01010003: "name", 0x0101000B: "sharedUserId",
    0x0101000C: "hasCode", 0x0101000E: "enabled", 0x0101021B: "versionCode", 0x0101052C: "roundIcon",
}

# Android's own users that a package can be, with the package named "android" itself. Their
# processes are Android's own, and no app's.
SYSTEM_USERS = {
    "android.uid.system", "android.uid.phone", "android.uid.log", "android.uid.nfc",
    "android.uid.bluetooth", "android.uid.shell", "android.uid.se", "android.uid.networkstack",
    "android.uid.uwb",
}
AGENT = "io.github.thisisthepy.dsa.agent"

# The parts of a resource's configuration, from its size field on.
CONFIG_DENSITY = 14
ANY_DENSITY = 0xFFFE
NO_DENSITY = 0xFFFF


class Undrawable(Exception):
    """An icon that cannot be drawn outside Android, and why."""


class Value:
    """A typed value of a compiled resource: `text` is that of a string."""

    def __init__(self, kind, data, text=None):
        self.kind, self.data, self.text = kind, data, text

    def is_reference(self):
        return self.kind in (TYPE_REFERENCE, TYPE_DYNAMIC_REFERENCE)


class Element:
    """An element of a compiled XML file."""

    def __init__(self, tag, attributes):
        self.tag, self.attributes, self.children = tag, attributes, []

    def named(self, *tags):
        return [child for child in self.children if child.tag in tags]


def parse_xml(data):
    """The root element of a compiled XML file."""
    if struct.unpack_from("<H", data, 0)[0] != XML_FILE:
        raise ValueError("not a compiled Android XML file")
    strings, resources, open_elements, root = [], (), [], None
    offset = struct.unpack_from("<H", data, 2)[0]
    while offset < len(data):
        chunk, header, size = struct.unpack_from("<HHI", data, offset)
        if chunk == XML_STRING_POOL:
            strings = xml_strings(data, offset)
        elif chunk == XML_RESOURCE_MAP:
            resources = struct.unpack_from(f"<{(size - header) // 4}I", data, offset + header)
        elif chunk == XML_START_ELEMENT:
            _, tag, start, each, count = struct.unpack_from("<IIHHH", data, offset + header)
            attributes = {}
            for i in range(count):
                _, name, raw, _, _, kind, value = struct.unpack_from(
                    "<IIIHBBI", data, offset + header + start + i * each)
                known = ATTRIBUTES.get(resources[name]) if name < len(resources) else None
                text = strings[value] if kind == TYPE_STRING else (strings[raw] if raw != XML_NO_INDEX else None)
                attributes[known or strings[name]] = Value(kind, value, text)
            element = Element(strings[tag], attributes)
            if open_elements:
                open_elements[-1].children.append(element)
            elif root is None:
                root = element
            open_elements.append(element)
        elif chunk == XML_END_ELEMENT:
            open_elements.pop()
        offset += size
    if root is None:
        raise ValueError("the compiled XML file has no element")
    return root


def _letters(two, base):
    """A language or region of a configuration: two letters, or three packed into 15 bits."""
    if two[0] & 0x80:
        packed = (two[1] & 0x1F, (two[1] >> 5) | ((two[0] & 0x03) << 3), (two[0] >> 2) & 0x1F)
        return "".join(chr(base + part) for part in packed)
    return two.rstrip(b"\0").decode("ascii")


class Config:
    """What a resource's value is for."""

    def __init__(self, raw):
        raw = raw.ljust(64, b"\0")
        script = raw[36:40].rstrip(b"\0").decode("ascii")
        variant = raw[40:48].rstrip(b"\0").decode("ascii")
        parts = [_letters(raw[8:10], ord("a")), script, _letters(raw[10:12], ord("0")), variant]
        self.locale = "-".join(part for part in parts if part)
        self.density = struct.unpack_from("<H", raw, CONFIG_DENSITY)[0]
        self.sdk = struct.unpack_from("<H", raw, 24)[0]
        self.night = raw[29] & 0x30 == 0x20
        # A network, a screen's size, shape or way up, a keyboard, or a kind of device.
        self.special = (any(raw[4:8]) or any(raw[12:14]) or any(raw[16:24]) or any(raw[28:29])
                        or bool(raw[29] & 0x0F) or any(raw[30:36]) or any(raw[48:50]))


class Table:
    """The resources of an APK, by their number."""

    def __init__(self, data):
        chunk, header, _ = struct.unpack_from("<HHI", data, 0)
        if chunk != ARSC_TABLE:
            raise ValueError("not a compiled resource table")
        self.values, self.names, strings = {}, {}, []
        offset = header
        while offset < len(data):
            chunk, header, size = struct.unpack_from("<HHI", data, offset)
            if chunk == XML_STRING_POOL:
                strings = xml_strings(data, offset)
            elif chunk == ARSC_PACKAGE:
                self._package(data, offset, header, size, strings)
            offset += size
        self.locales = {config.locale for values in self.values.values() for config, _ in values} - {""}

    def _package(self, data, start, header, size, strings):
        package = struct.unpack_from("<I", data, start + 8)[0]
        type_strings, _, key_strings = struct.unpack_from("<III", data, start + 8 + 4 + 256)
        types, keys = xml_strings(data, start + type_strings), xml_strings(data, start + key_strings)
        at = start + header
        while at < start + size:
            chunk, inner, length = struct.unpack_from("<HHI", data, at)
            if chunk == ARSC_TYPE:
                kind, flags, _, count, entries = struct.unpack_from("<BBHII", data, at + 8)
                config = Config(data[at + 20:at + 20 + struct.unpack_from("<I", data, at + 20)[0]])
                for index, entry in arsc_entry_offsets(data, at + inner, flags, count):
                    entry += at + entries
                    first, entry_flags = struct.unpack_from("<HH", data, entry)
                    if entry_flags & ARSC_ENTRY_COMPACT:
                        key, value_kind = first, entry_flags >> 8
                        value = struct.unpack_from("<I", data, entry + 4)[0]
                    elif entry_flags & ARSC_ENTRY_COMPLEX:
                        continue
                    else:
                        key = struct.unpack_from("<I", data, entry + 4)[0]
                        value_kind, value = struct.unpack_from("<BI", data, entry + first + 3)
                    number = (package << 24) | (kind << 16) | index
                    text = strings[value] if value_kind == TYPE_STRING else None
                    self.names[number] = f"{types[kind - 1]}/{keys[key]}"
                    self.values.setdefault(number, []).append((config, Value(value_kind, value, text)))
            at += length

    def number_of(self, name):
        """The resource `name` ("type/name"), or None."""
        return next((number for number, known in self.names.items() if known == name), None)


class Package:
    """An APK, with the resources of the framework it is on."""

    def __init__(self, apk, framework=None):
        self.zip = zipfile.ZipFile(io.BytesIO(apk) if isinstance(apk, bytes) else apk)
        names = set(self.zip.namelist())
        self.table = Table(self.zip.read("resources.arsc")) if "resources.arsc" in names else None
        self.framework = framework

    def owner(self, number):
        """The package whose resource `number` is."""
        if number >> 24 == 0x01 and self.framework:
            return self.framework
        return self

    def best(self, number):
        """The package a resource is of and its value here: in no language, by day, on the
        sharpest screen."""
        owner = self.owner(number)
        found = (owner.table.values if owner.table else {}).get(number, [])
        plain = [it for it in found if not (it[0].special or it[0].night or it[0].locale)]
        if not (plain or found):
            raise Undrawable(f"the resource 0x{number:08x} is not there")

        def rank(it):
            density = 160 if it[0].density in (0, NO_DENSITY) else it[0].density
            return density, it[0].sdk

        return owner, max(plain or found, key=rank)[1]

    def resolve(self, value):
        """The package and the value that `value` leads to."""
        owner = self
        for _ in range(20):
            if not value.is_reference() or value.data == 0:
                return owner, value
            owner, value = owner.best(value.data)
        raise Undrawable("a resource that refers to itself")

    def texts(self, value):
        """{language tag: text} of a string, "" for every other language."""
        if value is None:
            return {}
        if not value.is_reference():
            return {"": value.text} if value.text else {}
        owner = self.owner(value.data)
        found = {}
        for config, each in (owner.table.values if owner.table else {}).get(value.data, []):
            if config.special or config.night or config.locale in found:
                continue
            if each.is_reference():
                each = Value(TYPE_STRING, 0, owner.texts(each).get(""))
            if each.text and each.text.strip():
                found[config.locale] = each.text.strip()
        return found

    def truth(self, value, default):
        """What a boolean of the manifest says."""
        if value is None:
            return default
        try:
            return self.resolve(value)[1].data != 0
        except Undrawable:
            return default


# How an icon is drawn: Android's drawables as one SVG, which draws the same shapes. `per_dp` is
# how many units of the drawing a dp is.

class Drawing:
    """The SVG of one icon."""

    def __init__(self, mask):
        self.mask, self.defs, self.depth = mask, [], 0

    def define(self, element):
        """Keeps `element`, whose id is {id}, and returns how it is referred to."""
        name = f"d{len(self.defs)}"
        self.defs.append(element.replace("{id}", name))
        return f"url(#{name})"

    def svg(self, package, value):
        body = self.drawable(package, value, (0, 0, ICON_SIZE, ICON_SIZE), ICON_SIZE / 72)
        return (f'<svg xmlns="http://www.w3.org/2000/svg" width="{ICON_SIZE}" height="{ICON_SIZE}" '
                f'viewBox="0 0 {ICON_SIZE} {ICON_SIZE}"><defs>{"".join(self.defs)}</defs>{body}</svg>')

    def drawable(self, package, value, box, per_dp, tint=None):
        package, value = package.resolve(value)
        if FIRST_COLOR <= value.kind <= LAST_COLOR:
            return rectangle(box, color_of(value.data, tint))
        if value.kind != TYPE_STRING:
            raise Undrawable("a drawable that is " + ("the theme's" if value.kind == TYPE_ATTRIBUTE else "no file"))
        data = package.zip.read(value.text)
        if value.text.endswith(".xml"):
            return self.element(package, parse_xml(data), box, per_dp, tint)
        if value.text.endswith(".9.png"):
            raise Undrawable("a picture with stretching edges")
        return picture(data, value.text, box, tint)

    def element(self, package, element, box, per_dp, tint=None):
        self.depth += 1
        if self.depth > 100:
            raise Undrawable("a drawable that is within itself")
        draw = {
            "adaptive-icon": self.adaptive, "vector": self.vector, "layer-list": self.layers,
            "inset": self.inset, "shape": self.shape, "color": self.color, "bitmap": self.bitmap,
            "selector": self.selector, "ripple": self.layers, "animated-vector": self.inner,
        }.get(element.tag)
        if draw is None:
            raise Undrawable(f"a <{element.tag}>")
        return draw(package, element, box, per_dp, tint)

    def inner(self, package, element, box, per_dp, tint=None):
        """What an element shows: the drawable it names, or the one in it."""
        named = element.attributes.get("drawable")
        if named is not None:
            return self.drawable(package, named, box, per_dp, tint)
        if not element.children:
            raise Undrawable(f"a <{element.tag}> with nothing in it")
        return self.element(package, element.children[0], box, per_dp, tint)

    def adaptive(self, package, element, box, per_dp, tint):
        x, y, width, height = box
        # Each layer reaches a quarter of the icon's size beyond it on every side.
        layer = (x - width / 4, y - height / 4, width * 1.5, height * 1.5)
        body = rectangle(box, ("#000000", 1))
        layers = [child for tag in ("background", "foreground") for child in element.named(tag)[:1]]
        if not layers:
            raise Undrawable("an adaptive icon with no layer")
        for child in layers:
            body += self.inner(package, child, layer, per_dp, tint)
        clip = self.define(f'<clipPath id="{{id}}"><path d={quoteattr(self.mask)} transform="translate({x} {y}) '
                           f'scale({width / 100} {height / 100})"/></clipPath>')
        return f'<g clip-path="{clip}">{body}</g>'

    def layers(self, package, element, box, per_dp, tint):
        x, y, width, height = box
        body = ""
        for item in element.named("item"):
            if element.tag == "ripple" and resource_name(item.attributes.get("id")) == "mask":
                continue
            of = lambda name: length(package, item.attributes.get(name), per_dp, 0)
            left, top, right, bottom = of("left"), of("top"), of("right"), of("bottom")
            inside = (x + left, y + top, width - left - right, height - top - bottom)
            wide, high = of("width"), of("height")
            if wide or high:
                inside = placed(inside, wide or inside[2], high or inside[3],
                                number(package, item.attributes.get("gravity"), 0))
            body += self.inner(package, item, inside, per_dp, tint)
        return body

    def inset(self, package, element, box, per_dp, tint):
        x, y, width, height = box
        every = element.attributes.get("inset")
        of = lambda name, whole: length(package, element.attributes.get(name, every), per_dp, 0, whole)
        left, right = of("insetLeft", width), of("insetRight", width)
        top, bottom = of("insetTop", height), of("insetBottom", height)
        inside = (x + left, y + top, width - left - right, height - top - bottom)
        return self.inner(package, element, inside, per_dp, tint)

    def selector(self, package, element, box, per_dp, tint):
        """What it shows in no state at all."""
        for item in element.named("item"):
            if not any(name.startswith("state_") for name in item.attributes):
                return self.inner(package, item, box, per_dp, tint)
        raise Undrawable("a <selector> with nothing for a plain state")

    def color(self, package, element, box, per_dp, tint):
        return rectangle(box, self.solid(package, element.attributes.get("color"), tint))

    def bitmap(self, package, element, box, per_dp, tint):
        if number(package, element.attributes.get("gravity"), 0x77) != 0x77 or "tileMode" in element.attributes:
            raise Undrawable("a <bitmap> that does not fill its place")
        own = element.attributes.get("tint")
        return self.drawable(package, element.attributes["src"], box, per_dp,
                             self.solid(package, own, tint) if own else tint)

    def shape(self, package, element, box, per_dp, tint):
        kind = number(package, element.attributes.get("shape"), 0)
        x, y, width, height = box
        style = {}
        for solid in element.named("solid"):
            style["fill"] = self.solid(package, solid.attributes.get("color"), tint)
        for gradient in element.named("gradient"):
            style["fill"] = (self.shape_gradient(package, gradient, box, per_dp, tint), 1)
        for stroke in element.named("stroke"):
            thick = length(package, stroke.attributes.get("width"), per_dp, 0)
            if "dashWidth" in stroke.attributes:
                raise Undrawable("a <shape> with a dashed edge")
            style["stroke"] = self.solid(package, stroke.attributes.get("color"), tint)
            style["stroke-width"] = thick
            x, y, width, height = x + thick / 2, y + thick / 2, width - thick, height - thick
        paint = painted(style)
        if kind == 1:
            return (f'<ellipse cx="{x + width / 2}" cy="{y + height / 2}" rx="{width / 2}" '
                    f'ry="{height / 2}"{paint}/>')
        if kind != 0:
            raise Undrawable("a <shape> that is a line or a ring")
        radius = 0
        for corners in element.named("corners"):
            if set(corners.attributes) - {"radius"}:
                raise Undrawable("a <shape> with corners of several sizes")
            radius = min(length(package, corners.attributes.get("radius"), per_dp, 0), width / 2, height / 2)
        return f'<rect x="{x}" y="{y}" width="{width}" height="{height}" rx="{radius}"{paint}/>'

    def shape_gradient(self, package, element, box, per_dp, tint):
        x, y, width, height = box
        of = element.attributes.get
        stops = self.stops(package, element, tint)
        kind = number(package, of("type"), 0)
        if kind == 0:
            angle = int(number(package, of("angle"), 0)) % 360
            ends = {0: (0, 0, 1, 0), 45: (0, 1, 1, 0), 90: (0, 1, 0, 0), 135: (1, 1, 0, 0), 180: (1, 0, 0, 0),
                    225: (1, 0, 0, 1), 270: (0, 0, 0, 1), 315: (0, 0, 1, 1)}.get(angle)
            if ends is None:
                raise Undrawable(f"a gradient at {angle} degrees")
            x1, y1, x2, y2 = (x + ends[0] * width, y + ends[1] * height, x + ends[2] * width, y + ends[3] * height)
            return self.define(f'<linearGradient id="{{id}}" gradientUnits="userSpaceOnUse" x1="{x1}" y1="{y1}" '
                               f'x2="{x2}" y2="{y2}">{stops}</linearGradient>')
        if kind == 1:
            cx = x + width * number(package, of("centerX"), 0.5)
            cy = y + height * number(package, of("centerY"), 0.5)
            radius = length(package, of("gradientRadius"), per_dp, 0, min(width, height))
            return self.define(f'<radialGradient id="{{id}}" gradientUnits="userSpaceOnUse" cx="{cx}" cy="{cy}" '
                               f'r="{radius}">{stops}</radialGradient>')
        raise Undrawable("a gradient that goes around")

    def vector(self, package, element, box, per_dp, tint):
        x, y, width, height = box
        of = element.attributes.get
        own = of("tint")
        if own is not None:
            if number(package, of("tintMode"), 5) != 5:
                raise Undrawable("a <vector> with another way to tint")
            tint = self.solid(package, own, tint)
        across, down = (number(package, of(name), 0) for name in ("viewportWidth", "viewportHeight"))
        if across <= 0 or down <= 0:
            raise Undrawable("a <vector> with no size")
        body = self.group(package, element, tint)
        faded = number(package, of("alpha"), 1)
        return (f'<svg x="{x}" y="{y}" width="{width}" height="{height}" viewBox="0 0 {across} {down}" '
                f'preserveAspectRatio="none"><g opacity="{faded}">{body}</g></svg>')

    def group(self, package, element, tint):
        body, ends = "", ""
        for child in element.children:
            of = child.attributes.get
            if child.tag == "group":
                value = lambda name, default=0: number(package, of(name), default)
                px, py = value("pivotX"), value("pivotY")
                moved = (f'translate({value("translateX") + px} {value("translateY") + py}) '
                         f'rotate({value("rotation")}) scale({value("scaleX", 1)} {value("scaleY", 1)}) '
                         f'translate({-px} {-py})')
                body += f'<g transform="{moved}">{self.group(package, child, tint)}</g>'
            elif child.tag == "clip-path":
                rule = "evenodd" if number(package, of("fillType"), 0) else "nonzero"
                clip = self.define(f'<clipPath id="{{id}}"><path clip-rule="{rule}" '
                                   f'd={quoteattr(string(package, of("pathData")))}/></clipPath>')
                # It holds for all that follows it in its group.
                body += f'<g clip-path="{clip}">'
                ends += "</g>"
            elif child.tag == "path":
                body += self.path(package, child, tint)
            else:
                raise Undrawable(f"a <{child.tag}> in a <vector>")
        return body + ends

    def path(self, package, element, tint):
        of = element.attributes.get
        value = lambda name, default: number(package, of(name), default)
        trimmed = (value("trimPathStart", 0), value("trimPathEnd", 1), value("trimPathOffset", 0))
        if trimmed != (0, 1, 0):
            raise Undrawable("a <vector> with part of a path")
        style = {"fill-rule": "evenodd" if value("fillType", 0) else "nonzero"}
        for name in ("fill", "stroke"):
            paint = of(f"{name}Color")
            if paint is not None:
                color, opacity = self.paint(package, paint, tint)
                style[name] = (color, opacity * value(f"{name}Alpha", 1))
        if "stroke" in style:
            style["stroke-width"] = value("strokeWidth", 0)
            style["stroke-linecap"] = ("butt", "round", "square")[int(value("strokeLineCap", 0))]
            style["stroke-linejoin"] = ("miter", "round", "bevel")[int(value("strokeLineJoin", 0))]
            style["stroke-miterlimit"] = value("strokeMiterLimit", 4)
            if style["stroke-width"] == 0:
                del style["stroke"]
        return f'<path d={quoteattr(string(package, of("pathData")))}{painted(style)}/>'

    def paint(self, package, value, tint):
        """What a path is painted with: a colour and its opacity, or a gradient."""
        if value.kind == TYPE_ATTRIBUTE:
            raise Undrawable("a colour of the theme's")
        owner, found = package.resolve(value)
        if found.kind == TYPE_STRING and found.text.endswith(".xml"):
            element = parse_xml(owner.zip.read(found.text))
            if element.tag == "gradient":
                return self.gradient(owner, element, tint), 1
        return self.solid(package, value, tint)

    def gradient(self, package, element, tint):
        of = element.attributes.get
        value = lambda name: number(package, of(name), 0)
        spread = ("pad", "repeat", "reflect")[max(0, int(value("tileMode")))]
        stops = self.stops(package, element, tint)
        kind = value("type")
        common = f'id="{{id}}" gradientUnits="userSpaceOnUse" spreadMethod="{spread}"'
        if kind == 0:
            ends = f'x1="{value("startX")}" y1="{value("startY")}" x2="{value("endX")}" y2="{value("endY")}"'
            return self.define(f"<linearGradient {common} {ends}>{stops}</linearGradient>")
        if kind == 1:
            circle = f'cx="{value("centerX")}" cy="{value("centerY")}" r="{value("gradientRadius")}"'
            return self.define(f"<radialGradient {common} {circle}>{stops}</radialGradient>")
        raise Undrawable("a gradient that goes around")

    def stops(self, package, element, tint):
        of = element.attributes.get
        items = [(number(package, item.attributes.get("offset"), 0), item.attributes.get("color"))
                 for item in element.named("item")]
        if not items:
            named = [of(name) for name in ("startColor", "centerColor", "endColor")]
            places = (0, 0.5, 1)
            items = [(place, color) for place, color in zip(places, named) if color is not None]
        found = ""
        for place, value in items:
            color, opacity = self.solid(package, value, tint)
            found += f'<stop offset="{place}" stop-color="{color}" stop-opacity="{opacity}"/>'
        return found

    def solid(self, package, value, tint):
        """A colour and its opacity. A tint takes the colour's place and keeps its opacity."""
        if value is None:
            raise Undrawable("a colour that is not named")
        package, value = package.resolve(value)
        if value.kind == TYPE_ATTRIBUTE:
            raise Undrawable("a colour of the theme's")
        if FIRST_COLOR <= value.kind <= LAST_COLOR:
            return color_of(value.data, tint)
        if value.kind == TYPE_STRING and value.text.endswith(".xml"):
            element = parse_xml(package.zip.read(value.text))
            for item in element.named("item") if element.tag == "selector" else []:
                if any(name.startswith("state_") for name in item.attributes):
                    continue
                if "lStar" in item.attributes:
                    raise Undrawable("a colour made lighter or darker")
                color, opacity = self.solid(package, item.attributes.get("color"), tint)
                return color, opacity * number(package, item.attributes.get("alpha"), 1)
        raise Undrawable("a colour that is none")


def color_of(argb, tint=None):
    opacity = (argb >> 24) / 255
    if tint is not None:
        return tint[0], tint[1] * opacity
    return f"#{argb & 0xFFFFFF:06x}", opacity


def rectangle(box, paint):
    x, y, width, height = box
    return f'<rect x="{x}" y="{y}" width="{width}" height="{height}"{painted({"fill": paint})}/>'


def painted(style):
    """The attributes of a shape that is painted as `style` says; without a fill it has none."""
    found = ""
    for name, value in {"fill": ("none", 1), **style}.items():
        if name in ("fill", "stroke"):
            found += f' {name}="{value[0]}" {name}-opacity="{value[1]}"'
        else:
            found += f' {name}="{value}"'
    return found


def picture(data, name, box, tint):
    if tint is not None:
        raise Undrawable("a picture with a tint")
    kinds = {b"\x89PNG": "png", b"RIFF": "webp", b"\xff\xd8\xff": "jpeg"}
    kind = next((kind for start, kind in kinds.items() if data.startswith(start)), None)
    if kind is None:
        raise Undrawable(f"the picture {name}")
    x, y, width, height = box
    return (f'<image x="{x}" y="{y}" width="{width}" height="{height}" preserveAspectRatio="none" '
            f'href="data:image/{kind};base64,{base64.b64encode(data).decode()}"/>')


def placed(box, width, height, gravity):
    """Where something of a size is in `box`, by Android's gravity: 0x11 is its centre."""
    x, y, whole_width, whole_height = box
    across, down = gravity & 0x07, (gravity >> 4) & 0x07
    near = {1: 0.5, 5: 1}
    return (x + (whole_width - width) * near.get(across, 0),
            y + (whole_height - height) * near.get(down, 0), width, height)


def number(package, value, default):
    """A number, whatever kind of one it is; a dimension's without its unit."""
    if value is None:
        return default
    _, value = package.resolve(value)
    if value.kind == TYPE_FLOAT:
        return struct.unpack("<f", struct.pack("<I", value.data))[0]
    if value.kind in (TYPE_DIMENSION, TYPE_FRACTION):
        return complex_dimension(value.data)[0]
    if FIRST_INT <= value.kind <= LAST_INT:
        return struct.unpack("<i", struct.pack("<I", value.data))[0]
    raise Undrawable("a number of the theme's" if value.kind == TYPE_ATTRIBUTE else "a number that is none")


def length(package, value, per_dp, default, whole=None):
    """A length in the drawing's units. A fraction is one of `whole`."""
    if value is None:
        return default
    _, found = package.resolve(value)
    size = number(package, found, default)
    if found.kind == TYPE_FRACTION:
        if whole is None:
            raise Undrawable("a length that is a part of something")
        return size * whole
    if found.kind == TYPE_DIMENSION and complex_dimension(found.data)[1] not in (0, 1):
        raise Undrawable("a length in another unit than dp")
    return size * per_dp


def string(package, value):
    if value is None:
        raise Undrawable("a path with no shape")
    text = package.resolve(value)[1].text
    if text is None:
        raise Undrawable("a path with no shape")
    return text


def resource_name(value):
    """What an id of Android's is, of those that matter here."""
    return "mask" if value is not None and value.data == 0x0102002E else None


def render(svg):
    """`svg` as a PNG."""
    import resvg_py

    return bytes(resvg_py.svg_to_bytes(svg_string=svg, width=ICON_SIZE, height=ICON_SIZE))


# What reading an APK that is damaged, or is none, ends in.
UNREADABLE = (KeyError, IndexError, struct.error, ValueError, zipfile.BadZipFile)


class App:
    """What the list says of one app. `icon` leads to its icon, None when it names none."""

    def __init__(self, package, version, names, languages, icon, apk):
        self.package, self.version, self.names, self.languages = package, version, names, languages
        self.icon, self.apk = icon, apk


def app_of(apk, framework=None, round_icons=False):
    """What Android's list says of the app in `apk`, or None when the list does not name it. An
    app a launcher lists is one whatever user it runs as. Of the others, a program that runs as one
    of Android's own users is no app, nor is a package with nothing that could run. The agent never
    names itself."""
    package = Package(apk, framework)
    manifest = parse_xml(package.zip.read("AndroidManifest.xml"))
    name = manifest.attributes["package"].text
    shared = manifest.attributes.get("sharedUserId")
    applications = manifest.named("application")
    if name in ("android", AGENT) or not applications:
        return None
    application = applications[0]
    activities = application.named("activity", "activity-alias")
    launcher = next((activity for activity in activities if opens(package, activity)), None)
    if not package.truth(application.attributes.get("enabled"), True):
        launcher = None
    if launcher is None:
        runs = activities or package.truth(application.attributes.get("hasCode"), True)
        if not runs or (shared is not None and shared.text in SYSTEM_USERS):
            return None

    def says(attribute):
        for element in (launcher, application):
            value = element.attributes.get(attribute) if element is not None else None
            if value is not None and not (value.is_reference() and value.data == 0):
                return value
        return None

    names = package.texts(says("label"))
    # An app with a name in some languages alone has none in the others, and is its package there.
    names.setdefault("", name)
    version = manifest.attributes.get("versionCode")
    locales = package.table.locales if package.table else set()
    icon = (says("roundIcon") if round_icons else None) or says("icon")
    return App(name, version.data if version else 0, names, sorted(locales - set(names)), icon, package)


def opens(package, activity):
    """Whether a launcher lists `activity`."""
    if not package.truth(activity.attributes.get("enabled"), True):
        return False
    for each in activity.named("intent-filter"):
        said = {tag: {it.attributes["name"].text for it in each.named(tag) if "name" in it.attributes}
                for tag in ("action", "category")}
        if "android.intent.action.MAIN" in said["action"] \
                and "android.intent.category.LAUNCHER" in said["category"]:
            return True
    return False


def write_list(apks, framework_res, out, draw=render):
    """Writes the list of the apps in `apks`, each (where it is, how to read it), to `out`. Returns
    {package: why} of each icon that could not be drawn."""
    framework = Package(framework_res)
    framework.framework = framework
    number = framework.table.number_of("string/config_icon_mask")
    if number is None:
        raise ValueError("the framework has no config_icon_mask, the shape of its icons")
    mask = framework.best(number)[1].text
    rounds = framework.table.number_of("bool/config_useRoundIcon")
    round_icons = rounds is not None and framework.best(rounds)[1].data != 0
    apps, problems = {}, {}
    entries, icons = {}, {}
    for where, read in apks:
        try:
            app = app_of(read(), framework, round_icons)
        except UNREADABLE as why:
            raise ValueError(f"{where}: what app it is cannot be read: {why!r}") from why
        # Of two in one package Android takes the newer.
        if app is None or (app.package in apps and apps[app.package] >= app.version):
            continue
        apps[app.package] = app.version
        entries[app.package] = {"package": app.package, "names": app.names, "languages": app.languages}
        icons.pop(app.package, None)
        problems.pop(app.package, None)
        if app.icon is None:
            continue
        try:
            icons[app.package] = draw(Drawing(mask).svg(app.apk, app.icon))
        except (Undrawable, *UNREADABLE) as why:
            problems[app.package] = str(why) if isinstance(why, Undrawable) else repr(why)
    listed = {"format": FORMAT, "apps": [entries[package] for package in sorted(entries)]}
    with zipfile.ZipFile(out, "w") as z:
        text = json.dumps(listed, ensure_ascii=False, sort_keys=True, separators=(",", ":")).encode()
        z.writestr(member("apps.json", zipfile.ZIP_DEFLATED), text)
        for package in sorted(icons):
            z.writestr(member(f"icons/{package}.png", zipfile.ZIP_STORED), icons[package])
    return problems


def member(name, method):
    """An entry that is the same whenever the list is made."""
    info = zipfile.ZipInfo(name, (1980, 1, 1, 0, 0, 0))
    info.compress_type = method
    return info


# Apps that start before Android could say what they are, one from a partition and one from an
# APEX. Each has a name in every language and an icon that is drawn here.
STARTED_FIRST = ("com.android.settings", "com.android.permissioncontroller")


def list_problems(path, apks):
    """What is wrong with the list at `path` of an image with the apps `apks` (package names)."""
    if not path.is_file():
        return [f"the image has no {LIST_NAME}, so its apps have no programs of their own at the first start"]
    with zipfile.ZipFile(path) as z:
        listed = json.loads(z.read("apps.json"))
        icons = {name for name in z.namelist() if name != "apps.json"}
        damaged = [name for name in sorted(icons) if not is_icon(z.read(name))]
    problems = [f"{name} is no picture of {ICON_SIZE} pixels" for name in damaged]
    if listed["format"] != FORMAT:
        problems.append(f"the list of apps is of format {listed['format']}, not {FORMAT}")
    named = {app["package"] for app in listed["apps"]}
    problems += [f"the list of apps lacks {package}" for package in sorted({*apks, *STARTED_FIRST} - named)]
    problems += [f"{app['package']} has no name in the list of apps" for app in listed["apps"]
                 if not app["names"].get("")]
    whole = {app["package"] for app in listed["apps"] if "ko" in app["names"]
             and f"icons/{app['package']}.png" in icons}
    problems += [f"{package} has no icon or no name of its languages in the list of apps"
                 for package in STARTED_FIRST if package in named and package not in whole]
    problems += [f"{name} is the icon of no app in the list" for name in sorted(icons)
                 if name[len("icons/"):-len(".png")] not in named]
    return problems


def is_icon(png):
    return (png[:8] == b"\x89PNG\r\n\x1a\n" and png[12:16] == b"IHDR"
            and struct.unpack(">II", png[16:24]) == (ICON_SIZE, ICON_SIZE))
