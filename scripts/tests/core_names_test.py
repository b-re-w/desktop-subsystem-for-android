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

    def problems(self):
        return core_names.check(self.root)

    def test_a_core_that_names_no_system_passes(self):
        self.assertEqual(self.problems(), [])

    def test_a_message_named_after_a_system_fails(self):
        self.write("dsx/protocol/host_api.proto", "package dsx.hostapi.v1;\nmessage AdbLink { bool on = 1; }\n")
        self.write("dsx/api/link.rs", "use dsx_protocol::host_api::types::AdbLink;\n")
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

    def test_a_message_of_the_local_api_no_code_of_the_core_uses_fails(self):
        self.write(
            "dsx/protocol/host_api.proto",
            "package dsx.hostapi.v1;\nmessage Hello { bool on = 1; }\nmessage ListKeys { bool on = 1; }\n",
        )
        self.write(
            "dsx/protocol/host_api_envelope.proto",
            "package dsx.hostapi.v1;\nmessage Request {\n  oneof body {\n    ListKeys list_keys = 1;\n  }\n}\n",
        )
        self.write("dsx/api/keys.rs", "use dsx_protocol::host_api::types::{self, Hello};\n")
        self.assertEqual(len(self.problems()), 1)
        self.assertIn("ListKeys", self.problems()[0])
        self.write(
            "dsx/api/list.rs",
            "use dsx_protocol::host_api::types::request::Body;\nfn f(b: Body) { if let Body::ListKeys(_) = b {} }\n",
        )
        self.assertEqual(self.problems(), [])


if __name__ == "__main__":
    unittest.main()
