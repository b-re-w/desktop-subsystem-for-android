# /// script
# requires-python = ">=3.10"
# dependencies = ["resvg-py==0.5.0"]
# ///
"""Tests of the list of an image's apps (app_list.py), with APKs that are made here."""
import io
import json
import struct
import tempfile
import unittest
import zipfile
from pathlib import Path

import app_list

HERE = Path(__file__).resolve().parent
REFERENCE, STRING, FLOAT, INT, BOOLEAN, COLOR = 0x01, 0x03, 0x04, 0x10, 0x12, 0x1C
ANY_DPI = 0xFFFE
SQUARE = "M0,0L100,0L100,100L0,100Z"


def chunk(kind, header, body):
    """A chunk whose header holds `header` after the common fields."""
    return struct.pack("<HHI", kind, 8 + len(header), 8 + len(header) + len(body)) + header + body


def pool(strings):
    """A string pool of 16-bit strings."""
    data, offsets = b"", []
    for text in strings:
        offsets.append(len(data))
        units = text.encode("utf-16-le")
        data += struct.pack("<H", len(units) // 2) + units + b"\0\0"
    data += b"\0" * (-len(data) % 4)
    start = 28 + 4 * len(strings)
    return chunk(0x0001, struct.pack("<IIIII", len(strings), 0, 0, start, 0),
                 struct.pack(f"<{len(offsets)}I", *offsets) + data)


def config(locale="", density=0, night=False):
    """A resource's configuration; `locale` is a language, or one with a region or a script."""
    raw = bytearray(64)
    struct.pack_into("<I", raw, 0, 64)
    for part in filter(None, locale.split("-")):
        at = {2: 10 if raw[8] else 8, 4: 36}[len(part)]
        raw[at:at + len(part)] = part.encode()
    struct.pack_into("<H", raw, 14, density)
    raw[29] = 0x20 if night else 0
    return bytes(raw)


def table(package, resources):
    """A resource table. `resources` is {type: {name: [(configuration, (kind, value))]}}, where the
    value of a string is its text. The number of a resource follows from its place."""
    strings, chunks = [], b""
    types, keys = list(resources), [name for names in resources.values() for name in names]
    for kind, names in enumerate(resources.values(), 1):
        for each in dict.fromkeys(it[0] for values in names.values() for it in values):
            entries, offsets = b"", []
            for name, values in names.items():
                value = next((value for at, value in values if at == each), None)
                if value is None:
                    offsets.append(0xFFFFFFFF)
                    continue
                offsets.append(len(entries))
                data = value[1]
                if value[0] == STRING:
                    strings.append(data)
                    data = len(strings) - 1
                entries += struct.pack("<HHIHBBI", 8, 0, keys.index(name), 8, 0, value[0], data)
            array = struct.pack(f"<{len(offsets)}I", *offsets)
            header = struct.pack("<BBHII", kind, 0, 0, len(offsets), 20 + len(each) + len(array)) + each
            chunks += chunk(0x0201, header, array + entries)
    type_pool, key_pool = pool(types), pool(keys)
    header = struct.pack("<I", package) + bytes(256)
    header += struct.pack("<IIIII", 288, len(types), 288 + len(type_pool), len(keys), 0)
    body = pool(strings) + chunk(0x0200, header, type_pool + key_pool + chunks)
    return chunk(0x0002, struct.pack("<I", 1), body)


def xml(element):
    """A compiled XML file of (tag, {attribute: value}, [children]). A str is a string, an int a
    number, a float one, a bool one, and (kind, data) anything."""
    strings, body = [], b""

    def index(text):
        if text not in strings:
            strings.append(text)
        return strings.index(text)

    def add(tag, attributes, children=()):
        nonlocal body
        listed = b""
        for name, value in attributes.items():
            raw, kind = 0xFFFFFFFF, INT
            if isinstance(value, str):
                raw = data = index(value)
                kind = STRING
            elif isinstance(value, bool):
                kind, data = BOOLEAN, 0xFFFFFFFF if value else 0
            elif isinstance(value, float):
                kind, data = FLOAT, struct.unpack("<I", struct.pack("<f", value))[0]
            elif isinstance(value, tuple):
                kind, data = value
            else:
                data = value
            listed += struct.pack("<IIIHBBI", 0xFFFFFFFF, index(name), raw, 8, 0, kind, data)
        node = struct.pack("<II", 1, 0xFFFFFFFF)
        fields = struct.pack("<IIHHHHHH", 0xFFFFFFFF, index(tag), 20, 20, len(attributes), 0, 0, 0)
        body += chunk(0x0102, node, fields + listed)
        for child in children:
            add(*child)
        body += chunk(0x0103, node, struct.pack("<II", 0xFFFFFFFF, index(tag)))

    add(*element)
    whole = pool(strings) + body
    return struct.pack("<HHI", 0x0003, 8, 8 + len(whole)) + whole


def zipped(files):
    out = io.BytesIO()
    with zipfile.ZipFile(out, "w") as z:
        for name, data in files.items():
            z.writestr(name, data)
    return out.getvalue()


LAUNCHER = ("intent-filter", {}, [("action", {"name": "android.intent.action.MAIN"}),
                                  ("category", {"name": "android.intent.category.LAUNCHER"})])


def apk(package, application=None, children=(), resources=None, files=None, **manifest):
    """An APK of the package with this <application> and what is in it."""
    said = {"package": package, "versionCode": 1, **manifest}
    root = ("manifest", said, [("application", application or {}, list(children))])
    parts = {"AndroidManifest.xml": xml(root), **(files or {})}
    if resources is not None:
        parts["resources.arsc"] = table(0x7F, resources)
    return zipped(parts)


FRAMEWORK = zipped({"resources.arsc": table(0x01, {
    "string": {"config_icon_mask": [(config(), (STRING, SQUARE))]},
    "color": {"accent": [(config(), (COLOR, 0xFF00FF00))]},
})})

LABEL, ICON = (REFERENCE, 0x7F010000), (REFERENCE, 0x7F020000)


def clock(**manifest):
    """An app a launcher lists, with a name in several languages and an adaptive icon."""
    names = {"": "Clock", "ko": "시계", "pt-BR": "Relógio", "zh-TW": "時鐘"}
    vector = ("vector", {"viewportWidth": 2.0, "viewportHeight": 2.0},
              [("path", {"pathData": "M0,0L1,0L1,2L0,2Z", "fillColor": (REFERENCE, 0x01020000)})])
    icon = ("adaptive-icon", {}, [("background", {"drawable": (REFERENCE, 0x7F030000)}),
                                  ("foreground", {"drawable": (REFERENCE, 0x7F020001)})])
    return apk("com.example.clock", {"label": "Not this one"},
               [("activity", {"name": ".Main", "label": LABEL, "icon": ICON}, [LAUNCHER])],
               {"string": {"name": [(config(tag), (STRING, name)) for tag, name in names.items()],
                           "other": [(config("fr"), (STRING, "Autre")), (config(), (STRING, "Other"))]},
                "drawable": {"icon": [(config(density=ANY_DPI), (STRING, "res/icon.xml")),
                                      (config(density=480), (STRING, "res/icon.png"))],
                             "front": [(config(), (STRING, "res/front.xml"))]},
                "color": {"back": [(config(night=True), (COLOR, 0xFF000000)), (config(), (COLOR, 0xFF0000FF))]}},
               {"res/icon.xml": xml(icon), "res/front.xml": xml(vector)}, **manifest)


def written(apks, **options):
    """The list of `apks`: what it says, its files and what could not be drawn."""
    with tempfile.TemporaryDirectory() as folder:
        out = Path(folder) / app_list.LIST_NAME
        problems = app_list.write_list([(str(i), lambda data=data: data) for i, data in enumerate(apks)],
                                       FRAMEWORK, out, **options)
        with zipfile.ZipFile(out) as z:
            files = {name: z.read(name) for name in z.namelist()}
        return json.loads(files["apps.json"]), files, problems


def plain(svg):
    return svg.encode()


class AppList(unittest.TestCase):
    def test_fr37_the_list_is_the_one_the_host_reads(self):
        files = apk("com.example.files", {"label": "Files"})
        listed, entries, problems = written([files, clock()], draw=plain)
        self.assertEqual(listed, json.loads((HERE / "testdata/apps.json").read_text(encoding="utf-8")))
        self.assertEqual(sorted(entries), ["apps.json", "icons/com.example.clock.png"])
        self.assertEqual(problems, {})

    def test_fr37_the_list_is_the_same_each_time_it_is_made(self):
        self.assertEqual(written([clock()])[1], written([clock()])[1])

    def test_fr37_the_apps_are_those_android_will_list(self):
        silent = {"hasCode": False}
        activity = ("activity", {"name": ".A"}, [])
        cases = [
            ("a launcher's, as Android's own user", True, dict(
                children=[("activity", {"name": ".A"}, [LAUNCHER])], sharedUserId="android.uid.system")),
            ("not a launcher's", True, dict()),
            ("no code, with an activity", True, dict(application=silent, children=[activity])),
            ("no code", False, dict(application=silent)),
            ("Android's own user", False, dict(children=[activity], sharedUserId="android.uid.phone")),
            ("a user that apps share", True, dict(sharedUserId="android.media")),
            ("a launcher's activity that is off, as Android's own user", False, dict(
                children=[("activity", {"name": ".A", "enabled": False}, [LAUNCHER])],
                sharedUserId="android.uid.system")),
        ]
        for what, is_one, made in cases:
            with self.subTest(what=what):
                self.assertEqual(app_list.app_of(apk("com.example.app", **made)) is not None, is_one)
        for package in ("android", app_list.AGENT):
            self.assertIsNone(app_list.app_of(apk(package, children=[("activity", {"name": ".A"}, [LAUNCHER])])))

    def test_fr37_an_app_without_a_name_has_its_packages(self):
        app = app_list.app_of(apk("com.example.app"))
        self.assertEqual((app.names, app.icon), ({"": "com.example.app"}, None))

    def test_fr37_of_two_of_one_package_the_newer_counts(self):
        old, new = (apk("com.example.app", {"label": label}, versionCode=version)
                    for label, version in (("Old", 1), ("New", 2)))
        for order in ([old, new], [new, old]):
            listed, _, _ = written(order)
            self.assertEqual([app["names"][""] for app in listed["apps"]], ["New"])

    def test_fr37_an_icon_is_drawn_in_the_shape_of_androids(self):
        import resvg_py  # noqa: F401  (what the image step draws with)

        _, files, problems = written([clock()])
        self.assertEqual(problems, {})
        png = files["icons/com.example.clock.png"]
        self.assertTrue(app_list.is_icon(png))
        icon = app_list.app_of(clock(), app_list.Package(FRAMEWORK))
        svg = app_list.Drawing(SQUARE).svg(icon.apk, icon.icon)
        # By day, with the framework's colour, and each layer reaching beyond the icon.
        self.assertIn('fill="#0000ff"', svg)
        self.assertIn('fill="#00ff00"', svg)
        self.assertNotIn("icon.png", svg)
        self.assertIn('x="-64.0" y="-64.0" width="384.0" height="384.0"', svg)

    def test_fr37_an_icon_only_android_can_draw_is_said_and_left_out(self):
        vector = ("vector", {"viewportWidth": 1.0, "viewportHeight": 1.0},
                  [("path", {"pathData": "M0,0L1,1Z", "fillColor": (0x02, 0x01010036)})])
        app = apk("com.example.app", {"icon": (REFERENCE, 0x7F010000)}, resources={
            "drawable": {"icon": [(config(), (STRING, "res/icon.xml"))]}}, files={"res/icon.xml": xml(vector)})
        listed, files, problems = written([app])
        self.assertEqual([app["package"] for app in listed["apps"]], ["com.example.app"])
        self.assertEqual(list(files), ["apps.json"])
        self.assertEqual(problems, {"com.example.app": "a colour of the theme's"})

    def test_fr37_the_check_finds_an_app_the_list_lacks(self):
        with tempfile.TemporaryDirectory() as folder:
            out = Path(folder) / app_list.LIST_NAME
            self.assertEqual(len(app_list.list_problems(out, [])), 1)
            app_list.write_list([("clock", clock)], FRAMEWORK, out)
            problems = app_list.list_problems(out, ["com.example.clock", "com.example.gone"])
        self.assertEqual(problems, [f"the list of apps lacks {package}" for package in
                                    ("com.android.permissioncontroller", "com.android.settings", "com.example.gone")])


if __name__ == "__main__":
    unittest.main()
