"""Tests for the record of Android's start: boot-record.sh, which writes it in Android, and
scripts/boot-record.py, which lays it out."""

import importlib.util
import os
import shutil
import subprocess
import sys
import tempfile
import time
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
SCRIPT = HERE.parents[1] / "subsystems/dsa/guest/image/boot-record.sh"
spec = importlib.util.spec_from_file_location("boot_record", HERE.parent / "boot-record.py")
record = importlib.util.module_from_spec(spec)
sys.modules["boot_record"] = record
spec.loader.exec_module(record)

EVENTS = """\
--------- beginning of events
I/boot_progress_start: 13160
I/wm_activity_launch_time: [0,1,a.home/.H,1553]
I/wm_boot_animation_done: 44667
I/am_proc_start: [0,70,10055,a,broadcast,{a/.R}]
I/wm_create_activity: [0,15,2,a/.B,x,,,0]
I/wm_create_activity: [0,16,2,a/.C,x,,,0]
I/am_proc_start: [0,80,10056,b,service,{b/.S}]
I/am_proc_start: [0,81,10055,a,top-activity,{a/.B}]
I/am_proc_bound: [0,80,b]
I/am_proc_bound: [0,81,a]
I/wm_on_create_called: [9,b.H,performCreate,5]
I/wm_on_create_called: [15,a.B,performCreate,173]
I/wm_on_resume_called: [15,a.B,RESUME_ACTIVITY,17]
I/wm_on_resume_called: [15,a.B,RESUME_ACTIVITY,1]
I/wm_activity_launch_time: [0,15,a/.B,300]
I/wm_activity_launch_time: [0,1,a/.C,300]
"""


class BootRecordTests(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.root = Path(folder.name)

    def write(self, name, text, runs=False):
        path = self.root / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text, encoding="utf-8", newline="\n")
        if runs:
            path.chmod(0o755)
        return path

    def recorded(self):
        """What the script writes for one start, with the programs Android has around it."""
        self.write("proc/uptime", "13.20 1.00\n")
        self.write("proc/stat", "cpu  100 5 50 9 9 1 2 0\ncpu0 1 1 1 1 1 1 1 1\n")
        self.write("proc/1/stat", "1 (init) S 0 1 1 0 -1 0 77 0 3 0 30 20 0 0 20 0 1 0 5 1\n")
        self.write("proc/804/stat", "804 (a b) c) S 1 1 1 0 -1 0 900 0 4 0 60 10 0 0 20 0 1 0 900 1\n")
        self.write("proc/900/stat", "900 (idle) S 1 1 1 0 -1 0 9 0 0 0 0 0 0 0 20 0 1 0 901 1\n")
        self.write("events", EVENTS)
        # logcat goes on waiting for events, as Android's does.
        self.write("bin/logcat", f"#!/bin/sh\ncat '{self.root.as_posix()}/events'\nexec sleep 100\n", runs=True)
        self.write("bin/log", "#!/bin/sh\ncat\n", runs=True)
        began = time.monotonic()
        done = subprocess.run(
            ["sh", str(SCRIPT), str(self.root / "proc"), str(self.root / "kmsg")], text=True,
            capture_output=True, env={**os.environ, "PATH": f"{self.root / 'bin'}{os.pathsep}{os.environ['PATH']}"})
        self.assertLess(time.monotonic() - began, 60, "logcat was left waiting")
        return done.stdout

    @unittest.skipUnless(os.name == "posix" and shutil.which("awk"), "needs a POSIX shell")
    def test_nfr4_each_stage_says_what_every_process_ran_in_it(self):
        written = self.recorded().splitlines()
        self.assertEqual(written[:4], [
            "stage at=13200 ms=13200 own=1050 kernel=530 boot_progress_start",
            "process at=13200 pid=1 own=300 kernel=200 faults=77 disk=3 init",
            "process at=13200 pid=804 own=600 kernel=100 faults=900 disk=4 a b) c",
            "ended at=13200 own=150 kernel=230",
        ])
        # A process that ran nothing since the last stage has no line.
        self.assertEqual([line.split()[-1] for line in written[4:]],
                         ["wm_boot_animation_done", "wm_create_activity", "wm_activity_launch_time"])
        # A kernel program made to be tested finds the same ends in the kernel's messages.
        self.assertEqual((self.root / "kmsg").read_text().splitlines()[0], "<0>spent at I/boot_progress_start: 13160")

    @unittest.skipUnless(os.name == "posix" and shutil.which("awk"), "needs a POSIX shell")
    def test_nfr4_the_parts_of_the_first_apps_opening_are_noted_and_told_at_its_end(self):
        self.recorded()
        # Only the opened app's own, and each once: what a mark costs is not in the next one.
        self.assertEqual((self.root / "kmsg").read_text().splitlines()[2:], [
            "<0>spent noted at I/wm_create_activity: [0,15,2,a/.B,x,,,0]",
            "<0>spent noted at I/am_proc_start: [0,81,10055,a,top-activity,{a/.B}]",
            "<0>spent noted at I/am_proc_bound: [0,81,a]",
            "<0>spent noted at I/wm_on_create_called: [15,a.B,performCreate,173]",
            "<0>spent noted at I/wm_on_resume_called: [15,a.B,RESUME_ACTIVITY,17]",
            "<0>spent at I/wm_activity_launch_time: [0,15,a/.B,300]",
        ])

    @unittest.skipUnless(os.name == "posix" and shutil.which("awk"), "needs a POSIX shell")
    def test_nfr4_the_tool_reads_what_the_script_writes(self):
        stages, _ = record.read(f"  13.1   70   70 I BootRecord: {line}" for line in self.recorded().splitlines())
        self.assertEqual([stage.name for stage in stages],
                         ["boot_progress_start", "wm_boot_animation_done", "wm_create_activity",
                          "wm_activity_launch_time"])
        self.assertEqual([process.name for process in stages[0].processes], ["init", "a b) c", "(ended since)"])

    def test_nfr4_a_step_is_split_into_own_kernel_and_waiting(self):
        _, steps = record.read([
            "12-25 10:00:00.000  804  804 I BootRecord: step tag=SystemServerTiming level=1 at=21310 "
            "ms=50.000 ran=6.000 kernel=10 faults=2 disk=0 Inner step",
            "I/BootRecord(  804): step tag=SystemServerTiming level=0 at=21300 ms=196.300 ran=120.400 "
            "kernel=40 faults=312 disk=2 StartNetworkStatsService",
            "I/BootRecord(  804): step tag=SystemServerTiming level=0 at=21600 ms=1.000 ran=1.000 "
            "kernel=0 faults=0 disk=0 Short",
        ])
        out = record.tables([], steps)[2:]
        self.assertEqual([line.split() for line in out], [
            ["21300", "196.3", "80.4", "40.0", "75.9", "312", "2", "StartNetworkStatsService", "[SystemServerTiming]"],
            ["21310", "50.0", "0.0", "6.0", "44.0", "2", "0", "Inner", "step", "[SystemServerTiming]"],
        ])


if __name__ == "__main__":
    unittest.main()
