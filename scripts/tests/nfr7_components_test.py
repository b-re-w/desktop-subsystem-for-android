# /// script
# requires-python = ">=3.11"
# ///
"""Tests for the licence rule on the components Cargo does not list (subsystems/dsa/third-party.toml).

They load installer/generate-licenses.py and check its rule on made-up components, then
check the real subsystems/dsa/third-party.toml against the real .csproj and Gradle files.
"""

import importlib.util
import json
import tempfile
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
SCRIPT = REPO / "subsystems/dsa/host/platform/windows/installer/generate-licenses.py"
spec = importlib.util.spec_from_file_location("generate_licenses", SCRIPT)
gl = importlib.util.module_from_spec(spec)
spec.loader.exec_module(gl)

POLICY = {"allow": ["MIT", "Apache-2.0", "BSD-3-Clause"], "weak_copyleft": ["MS-RL"],
          "separate_program": ["GPL-2.0-only"]}


def component(**over):
    c = {"name": "thing", "license": "MIT", "part": "settings", "distribution": "linked",
         "source": "https://example.invalid/thing"}
    c.update(over)
    return c


MANIFEST = """\
[policy]
allow = ["MIT"]
weak_copyleft = []
separate_program = []

[[component]]
name = "WPF UI"
package = "WPF-UI"
version = "3.0.5"
license = "MIT"
part = "settings"
distribution = "linked"
source = "https://github.com/lepoco/wpfui"
"""


def crates(**licences):
    """Cargo.lock's list and cargo metadata's answer for made-up crates of these licences."""
    return ([(name, "1.0.0") for name in licences],
            {"packages": [{"name": name, "version": "1.0.0", "license": licence}
                          for name, licence in licences.items()]})


class CrateRule(unittest.TestCase):
    """Cargo.lock lists the crates of every host, so the rule is one for all of them."""

    def test_nfr7_crates_with_an_allowed_licence_ship(self):
        locked, metadata = crates(one="MIT", either="MIT OR GPL-2.0-only", old="MIT/Apache-2.0",
                                  both="(MIT OR GPL-3.0-only) AND BSD-3-Clause")
        self.assertEqual(gl.crate_problems(locked, metadata, set(POLICY["allow"])), [])

    def test_nfr7_a_crate_under_the_gpl_lgpl_or_agpl_is_refused(self):
        for licence in ["GPL-2.0-only", "LGPL-2.1-or-later", "AGPL-3.0-only", "MIT AND GPL-3.0-or-later",
                        "GPL-2.0-only WITH Classpath-exception-2.0"]:
            locked, metadata = crates(thing=licence, fine="MIT")
            problems = gl.crate_problems(locked, metadata, set(POLICY["allow"]))
            self.assertEqual(len(problems), 1, licence)
            self.assertIn(f"thing 1.0.0 has license '{licence}'", problems[0])

    def test_nfr7_a_crate_that_names_no_licence_is_refused(self):
        for licence in [None, ""]:
            locked, metadata = crates(mystery=licence)
            self.assertIn("mystery 1.0.0", gl.crate_problems(locked, metadata, set(POLICY["allow"]))[0])

    def test_nfr7_a_crate_of_the_lock_that_cargo_does_not_describe_is_refused(self):
        locked, _ = crates(gone="MIT")
        self.assertIn("gone 1.0.0", gl.crate_problems(locked, {"packages": []}, set(POLICY["allow"]))[0])

    def test_nfr7_the_projects_own_policy_allows_no_copyleft_for_a_crate(self):
        allowed = gl.load_deny_allow_list(REPO / "subsystems/dsa")
        self.assertIn("MIT", allowed)
        self.assertEqual([licence for licence in allowed if "GPL" in licence], [])


class ComponentRule(unittest.TestCase):
    def test_nfr7_permissive_licence_is_allowed(self):
        self.assertEqual(gl.component_problems(component(), POLICY), [])

    def test_nfr7_dual_licence_with_one_allowed_side_is_allowed(self):
        self.assertEqual(gl.component_problems(component(license="MIT OR GPL-3.0-only"), POLICY), [])

    def test_nfr7_licence_off_the_allow_list_is_rejected(self):
        problems = gl.component_problems(component(license="GPL-3.0-only"), POLICY)
        self.assertEqual(len(problems), 1)
        self.assertIn("not on the allow list", problems[0])

    def test_nfr7_gpl_linked_into_a_dsa_program_is_rejected(self):
        problems = gl.component_problems(component(license="GPL-2.0-only"), POLICY)
        self.assertIn("separate program", problems[0])

    def test_nfr7_gpl_separate_program_without_shipped_source_is_rejected(self):
        problems = gl.component_problems(
            component(license="GPL-2.0-only", distribution="separate-program"), POLICY)
        self.assertIn("source is shipped beside it", problems[0])

    def test_nfr7_gpl_separate_program_with_shipped_source_is_allowed(self):
        c = component(license="GPL-2.0-only", distribution="separate-program", shipped_source="notice.txt")
        self.assertEqual(gl.component_problems(c, POLICY), [])

    def test_nfr7_weak_copyleft_needs_an_unmodified_component(self):
        self.assertIn("unmodified", gl.component_problems(component(license="MS-RL"), POLICY)[0])
        self.assertEqual(gl.component_problems(component(license="MS-RL", modified=False), POLICY), [])

    def test_nfr7_a_library_under_the_lgpl_needs_its_source_and_a_way_to_change_it(self):
        policy = dict(POLICY, relinkable=["LGPL-2.1-or-later"])
        library = component(license="LGPL-2.1-or-later", modified=False, shipped_source="source.tar",
                            relink="cargo rustc")
        self.assertEqual(gl.component_problems(library, policy), [])
        for missing in ("modified", "shipped_source", "relink"):
            without = {key: value for key, value in library.items() if key != missing}
            self.assertIn("changed one", gl.component_problems(without, policy)[0], missing)
        self.assertIn("not on the allow list", gl.component_problems(library, POLICY)[0])

    def test_fr36_map_data_licences_are_only_for_data_with_its_attribution(self):
        policy = dict(POLICY, data=["CC-BY-4.0"])
        data = component(license="CC-BY-4.0", part="data", distribution="data", notice="Data by someone")
        self.assertEqual(gl.component_problems(data, policy), [])
        # Without the attribution the licence asks for.
        problems = gl.component_problems(dict(data, notice=""), policy)
        self.assertIn("attribution", problems[0])
        # Linked into a program.
        problems = gl.component_problems(dict(data, distribution="linked"), policy)
        self.assertIn("only for data", problems[0])

    def test_nfr7_component_without_a_source_is_rejected(self):
        problems = gl.component_problems(component(source=""), POLICY)
        self.assertIn("has no source", problems[0])


class ListedPackages(unittest.TestCase):
    def make(self, csproj: str) -> Path:
        root = Path(self.tmp.name)
        (root / "third-party.toml").write_text(MANIFEST, encoding="utf-8")
        (root / "app").mkdir()
        (root / "app/App.csproj").write_text(csproj, encoding="utf-8")
        return root

    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()

    def tearDown(self):
        self.tmp.cleanup()

    def test_nfr7_listed_package_passes(self):
        root = self.make('<PackageReference Include="WPF-UI" Version="3.0.5" />')
        self.assertEqual(gl.check_components(root), [])

    def test_nfr7_unlisted_package_fails(self):
        root = self.make('<PackageReference Include="Newtonsoft.Json" Version="13.0.3" />')
        problems = gl.check_components(root)
        self.assertEqual(len(problems), 1)
        self.assertIn("Newtonsoft.Json 13.0.3 is not listed", problems[0])

    def test_nfr7_package_at_another_version_fails(self):
        root = self.make('<PackageReference Include="WPF-UI" Version="4.0.0" />')
        self.assertEqual(len(gl.check_components(root)), 1)

    def test_nfr7_test_projects_are_left_out(self):
        root = self.make("")
        (root / "app/App.Tests.csproj").write_text(
            '<PackageReference Include="xunit" Version="2.9.2" />', encoding="utf-8")
        self.assertEqual(gl.check_components(root), [])

    def test_nfr7_module_yaml_dependencies_are_checked_and_compile_only_or_test_left_out(self):
        root = self.make('<PackageReference Include="WPF-UI" Version="3.0.5" />')
        (root / "agent").mkdir()
        (root / "agent/module.yaml").write_text(
            "product: jvm/lib\n"
            "dependencies:\n"
            "  - ./hidden-api: compile-only\n"
            "  - io.github.thisisthepy.dsa:android-sdk:36: compile-only\n"
            "test-dependencies:\n"
            "  - junit:junit:4.13.2\n",
            encoding="utf-8",
        )
        self.assertEqual(gl.check_components(root), [])
        (root / "agent/module.yaml").write_text(
            "product: jvm/lib\n"
            "dependencies:\n"
            "  - com.example:unlisted:1.0.0\n",
            encoding="utf-8",
        )
        problems = gl.check_components(root)
        self.assertEqual(len(problems), 1)
        self.assertIn("com.example:unlisted 1.0.0 is not listed", problems[0])


class RealManifest(unittest.TestCase):
    def test_nfr6_master_notice_carries_the_trademark_notice(self):
        source = SCRIPT.read_text(encoding="utf-8")
        self.assertIn('"Android is a trademark of Google LLC."', source)
        self.assertIn("not affiliated with", source.replace('",\n        "', " "))

    def test_fr7_notices_carry_the_android_robot_attribution(self):
        attribution = ("The Android robot is reproduced or modified from work created and shared "
                       "by Google and used according to terms described in the Creative Commons 3.0 "
                       "Attribution License.")
        source = SCRIPT.read_text(encoding="utf-8")
        self.assertIn(attribution, " ".join(line.strip().strip('",') for line in source.splitlines()))
        robot = [c for c in gl.load_components(REPO / "subsystems" / "dsa")["component"] if c["name"] == "Android robot"]
        self.assertEqual(len(robot), 1)
        self.assertEqual(robot[0]["license"], "CC-BY-3.0")
        self.assertEqual(robot[0]["notice"], attribution)
        self.assertIn(attribution, gl.components_notice(REPO / "subsystems" / "dsa"))
        for readme in ("README.md", "docs/locales/README_ko.md"):
            text = " ".join((REPO / readme).read_text(encoding="utf-8").split())
            self.assertIn(attribution, text, readme)
        # The settings apps' About pages show it word for word, from core's text or their
        # string tables, as one paragraph that the page wraps by its width.
        settings = REPO / "subsystems/dsa/host/platform/windows/settings/DsaSettings"
        tables = sorted(settings.glob("Strings*.resx"))
        self.assertEqual(len(tables), 14)
        for table in tables:
            # A checkout with Windows line endings keeps the text the same.
            text = table.read_text(encoding="utf-8").replace("\r\n", "\n")
            self.assertIn(f"<value>{attribution}</value>", text, table.name)
        self.assertIn("AboutRobotAttribution.Text",
                      (settings / "Pages/AboutPage.xaml").read_text(encoding="utf-8"))
        mac = REPO / "subsystems/dsa/host/platform/macos/settings"
        self.assertIn('T("AboutRobotAttribution.Text")',
                      (mac / "Sources/DsaSettings/SystemPages.swift").read_text(encoding="utf-8"))
        catalog = json.loads((mac / "Resources/Localizable.xcstrings").read_text(encoding="utf-8"))
        texts = catalog["strings"]["AboutRobotAttribution.Text"]["localizations"]
        self.assertEqual(len(texts), 14)
        self.assertTrue(all(t["stringUnit"]["value"] == attribution for t in texts.values()))
        self.assertIn("robot_head::ATTRIBUTION", (REPO / "subsystems/dsa/host/platform/linux/settings/src/ui/status.rs")
                      .read_text(encoding="utf-8"))
        core = (REPO / "subsystems/dsa/host/core/src/compositor/robot_head.rs").read_text(encoding="utf-8")
        self.assertIn("shared by Google and used", core)

    def test_nfr7_every_shipped_component_follows_the_licence_rule(self):
        self.assertEqual(gl.check_components(REPO / "subsystems" / "dsa"), [])

    def test_nfr7_the_kernel_process_kernels_source_notice_names_its_own_asset(self):
        revision = [l for l in (REPO / "dsx/kernel/linux/revision").read_text(encoding="utf-8").splitlines()
                    if l.strip() and not l.startswith("#")][0].strip()
        for arch, asset in (("x86_64", "hosted-kernel-source.tar.gz"),
                            ("arm64", "hosted-kernel-source-arm64.tar.gz")):
            notice = gl.hosted_kernel_source_notice(REPO / "subsystems" / "dsa", arch, "v1.2.3")
            self.assertIn(revision, notice)
            self.assertIn(f"/releases/download/v1.2.3/{asset}", notice)
            self.assertIn("vmlinux", notice)
            # The source goes with the binary; no time-limited promise stands in for it.
            self.assertNotIn("three years", notice)
            self.assertNotIn("written offer", notice)
            # A build that no release published still names the asset.
            self.assertIn(asset, gl.hosted_kernel_source_notice(REPO / "subsystems" / "dsa", arch))

    def test_nfr7_the_linux_packages_name_the_source_of_the_kernel_they_install(self):
        for arch, asset in (("x86_64", "hosted-kernel-source.tar.gz"),
                            ("arm64", "hosted-kernel-source-arm64.tar.gz")):
            notice = gl.hosted_kernel_source_notice(REPO / "subsystems" / "dsa", arch, "v1.2.3", linux=True)
            self.assertIn(f"/releases/download/v1.2.3/{asset}", notice)
            self.assertIn("/usr/lib/dsa/kernel/vmlinux", notice)
            self.assertNotIn(".exe", notice)

    def test_nfr7_the_macos_kernels_source_notice_names_its_own_asset(self):
        notice = gl.hosted_kernel_source_notice(REPO / "subsystems" / "dsa", "arm64-macos", "v1.2.3")
        self.assertIn("/releases/download/v1.2.3/hosted-kernel-source-arm64-macos.tar.gz", notice)
        self.assertIn("DSA.app", notice)
        self.assertIn("patches it takes for macOS", notice)
        self.assertNotIn(".exe", notice)

    def test_nfr7_components_notice_lists_every_component(self):
        notice = gl.components_notice(REPO / "subsystems" / "dsa")
        for c in gl.load_components(REPO / "subsystems" / "dsa")["component"]:
            self.assertIn(c["name"], notice)


if __name__ == "__main__":
    unittest.main()
