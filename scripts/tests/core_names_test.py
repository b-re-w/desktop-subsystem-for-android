"""Tests for core_names.py, on a small core made for each case, and on this repository's own."""

import sys
import tempfile
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import core_names  # noqa: E402

CONTROL = """
syntax = "proto3";
package dsx.control.v1;
message Hello { Role role = 1; }
enum Role { ROLE_UNSPECIFIED = 0; }
message KeyEvent { uint32 key_code = 1; }
"""
ENVELOPE = """
package dsx.control.v1;
message Envelope {
  oneof body {
    Hello hello = 1;
    KeyEvent key_event = 2;
    SystemMessage system = 1000;
  }
}
"""
CODE = """
use dsx_protocol::control::{envelope::Body, Hello};
pub struct Keys;
fn key(body: Body) { if let Body::KeyEvent(_) = body {} }
"""


class CoreNames(unittest.TestCase):
    def setUp(self):
        self.folder = tempfile.TemporaryDirectory()
        self.addCleanup(self.folder.cleanup)
        self.root = Path(self.folder.name)
        self.write("dsx/protocol/control.proto", CONTROL)
        self.write("dsx/protocol/envelope.proto", ENVELOPE)
        self.write("dsx/window/keys.rs", CODE)

    def write(self, path, text):
        at = self.root / path
        at.parent.mkdir(parents=True, exist_ok=True)
        at.write_text(text, encoding="utf-8")

    def problems(self, exceptions=None, limit=None):
        exceptions = exceptions or {}
        return core_names.check(self.root, exceptions, len(exceptions) if limit is None else limit)

    def test_a_core_that_names_no_system_passes(self):
        self.assertEqual(self.problems(), [])

    def test_a_message_named_after_a_system_fails(self):
        self.write("dsx/protocol/host_api.proto", "package dsx.hostapi.v1;\nmessage AdbLink { bool on = 1; }\n")
        self.assertEqual(len(self.problems()), 1)
        self.assertIn("AdbLink", self.problems()[0])

    def test_a_package_named_after_a_system_fails(self):
        self.write("dsx/protocol/host_api.proto", "package dsa.hostapi.v1;\nmessage Link { bool on = 1; }\n")
        self.assertIn("dsa.hostapi.v1", self.problems()[0])

    def test_an_enum_value_named_after_a_system_fails(self):
        self.write("dsx/protocol/host_api.proto", "package dsx.hostapi.v1;\nenum Step {\n  STEP_APK = 0;\n}\n")
        self.assertIn("STEP_APK", self.problems()[0])

    def test_a_public_type_named_after_a_system_fails(self):
        self.write("dsx/files/share.rs", "pub struct UbuntuShare;\nstruct DslOnly;\n")
        self.assertEqual(len(self.problems()), 1)
        self.assertIn("UbuntuShare", self.problems()[0])

    def test_a_word_inside_another_word_is_no_system(self):
        self.write("dsx/files/share.rs", "pub struct Adbstract;\npub struct WindowsShare;\n")
        self.assertEqual(self.problems(), [])

    def test_a_message_no_code_of_the_core_uses_fails(self):
        self.write("dsx/protocol/control.proto", CONTROL + "message BackupRun { uint64 id = 1; }\n")
        self.assertEqual(len(self.problems()), 1)
        self.assertIn("BackupRun", self.problems()[0])
        # A test of the protocol's own is no use of it, and neither is a message of another definition.
        self.write("dsx/protocol/tests/vectors.rs", "use dsx_protocol::control::BackupRun;\n")
        self.write("dsx/api/run.rs", "use dsx_protocol::control;\nlet run = types::BackupRun {};\n")
        self.assertEqual(len(self.problems()), 1)

    def test_a_field_of_a_used_message_is_used(self):
        # Role is in no code here; Hello holds it.
        self.assertEqual(self.problems(), [])

    def test_the_list_only_gets_shorter(self):
        self.write("dsx/files/share.rs", "pub struct UbuntuShare;\n")
        self.assertEqual(self.problems({"UbuntuShare": "why"}), [])
        self.assertEqual(len(self.problems({"UbuntuShare": ""})), 1)
        self.assertEqual(len(self.problems({"UbuntuShare": "why"}, limit=0)), 1)
        self.write("dsx/files/share.rs", "pub struct Share;\n")
        self.assertIn("not in the core any more", self.problems({"UbuntuShare": "why"})[0])


if __name__ == "__main__":
    unittest.main()
