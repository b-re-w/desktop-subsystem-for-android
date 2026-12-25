"""Tests for the framework patches that start services beside system_server's main thread.

One patch holds the way to do it (ServicesBeside), which these tests also compile by itself and
run: who waits for what, in which order the services end up, and what a failure does. The other
says which services start so; the tests hold it to the steps Android has, so none is dropped."""

import os
import re
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
BASE = HERE / "patches/frameworks/base"
ANDROIDS = ("android16", "android17")
SERVER = "services/java/com/android/server/SystemServer.java"
MANAGER = "services/core/java/com/android/server/SystemServiceManager.java"
BESIDE = "services/core/java/com/android/server/ServicesBeside.java"

# Each step that starts beside the main thread, its group, and what others ask for to get it.
STEPS = [
    ("network", "StartNetworkStatsService", ["Context.NETWORK_STATS_SERVICE"]),
    ("network", "StartNetworkPolicyManagerService",
     ["Context.NETWORK_POLICY_SERVICE", "NetworkPolicyManagerInternal.class"]),
    ("wifi", "StartWifi", ["Context.WIFI_SERVICE"]),
    ("wifi", "StartWifiScanning", ["Context.WIFI_SCANNING_SERVICE"]),
    ("wifi", "StartWifiUsd", ["Context.WIFI_USD_SERVICE"]),
    ("wifi", "StartRttService", ["Context.WIFI_RTT_RANGING_SERVICE"]),
    ("wifi", "StartWifiAware", ["Context.WIFI_AWARE_SERVICE"]),
    ("wifi", "StartWifiP2P", ["Context.WIFI_P2P_SERVICE"]),
    ("network", "StartPacProxyService", ["Context.PAC_PROXY_SERVICE"]),
    ("network", "StartConnectivityService",
     ["Context.CONNECTIVITY_SERVICE", "Context.ETHERNET_SERVICE", "Context.IPSEC_SERVICE",
      "Context.NSD_SERVICE", "Context.NEARBY_SERVICE", "Context.THREAD_NETWORK_SERVICE",
      '"connectivity_native"', "Context.VCN_MANAGEMENT_SERVICE"]),
    ("network", "StartVpnManagerService", ["Context.VPN_MANAGEMENT_SERVICE"]),
    ("network", "StartVcnManagementService", ["Context.VCN_MANAGEMENT_SERVICE"]),
    ("sound", "StartAudioService", ["Context.AUDIO_SERVICE", "AudioManagerInternal.class"]),
]

# What ServicesBeside uses of Android, as little as it needs.
STUBS = {
    "android/annotation/NonNull.java": "package android.annotation; public @interface NonNull {}",
    "android/annotation/Nullable.java": "package android.annotation; public @interface Nullable {}",
    "com/android/internal/annotations/GuardedBy.java":
        "package com.android.internal.annotations; public @interface GuardedBy { String[] value(); }",
    "android/os/Process.java":
        "package android.os; public class Process { public static final int THREAD_PRIORITY_FOREGROUND = -2;"
        " public static void setThreadPriority(int p) {} }",
    "android/os/Looper.java":
        "package android.os; public class Looper { public static final ThreadLocal<String> HERE ="
        " new ThreadLocal<>(); public static void takeMainLooper() { HERE.set(\"main\"); } }",
    "android/util/Slog.java":
        "package android.util; public class Slog { public static int i(String t, String m) { return 0; }"
        " public static int e(String t, String m, Throwable e) { return 0; } }",
    "com/android/server/utils/TimingsTraceAndSlog.java":
        "package com.android.server.utils; public class TimingsTraceAndSlog {"
        " public static TimingsTraceAndSlog newAsyncLog() { return new TimingsTraceAndSlog(); }"
        " public void traceBegin(String n) {} public void traceEnd() {} }",
    "com/android/server/SystemService.java":
        "package com.android.server; public class SystemService { final String name;"
        " SystemService(String name) { this.name = name; } }",
}

PROGRAM = """
package com.android.server;

import java.util.ArrayList;
import java.util.List;
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.atomic.AtomicReference;

public class Beside {
    static void check(boolean met, String what) {
        if (!met) {
            throw new AssertionError(what);
        }
    }

    static void await(CountDownLatch latch) {
        try {
            latch.await();
        } catch (InterruptedException e) {
            throw new AssertionError(e);
        }
    }

    /** Runs {@code asks} on a thread of its own and returns it once it waits. */
    static Thread waiting(Runnable asks) throws Exception {
        Thread asker = new Thread(asks);
        asker.start();
        while (asker.getState() != Thread.State.WAITING) {
            check(asker.isAlive(), "it did not wait");
            Thread.onSpinWait();
        }
        return asker;
    }

    static void whoAsksWaits() throws Exception {
        ServicesBeside beside = new ServicesBeside();
        CountDownLatch go = new CountDownLatch(1);
        CountDownLatch end = new CountDownLatch(1);
        beside.add("a", "first", 0, () -> {
            check("main".equals(android.os.Looper.HERE.get()), "no main looper");
            await(go);
            beside.added("name");
            await(end);
        }, "name", String.class);
        check(!beside.awaitService("name"), "waited for a group that has not started");
        beside.start();
        check(!beside.awaitService("another"), "waited for what no step brings");
        AtomicReference<Boolean> named = new AtomicReference<>();
        Thread byName = waiting(() -> named.set(beside.awaitService("name")));
        AtomicReference<Boolean> local = new AtomicReference<>();
        Thread byClass = waiting(() -> local.set(beside.awaitService(String.class)));
        go.countDown();
        // The name is there while the step is still at work, the class only after it.
        byName.join();
        check(named.get(), "name");
        check(local.get() == null, "a class was there before its step was over");
        end.countDown();
        byClass.join();
        check(local.get(), "class");
        beside.join();
    }

    static void nobodyWaitsForWhatCameAfter() throws Exception {
        ServicesBeside beside = new ServicesBeside();
        CountDownLatch checked = new CountDownLatch(1);
        List<String> found = new ArrayList<>();
        beside.add("a", "first", 0, () -> {
            check(!beside.awaitService("own"), "a step waited for itself");
            check(!beside.awaitService("later"), "a step waited for a later one");
            // The step waits for a thread it made, which asks for the step's own service.
            Thread made = new Thread(() -> {
                check(!beside.awaitService("own"), "a step's thread waited for the step");
                found.add("made");
            });
            made.start();
            try {
                made.join();
            } catch (InterruptedException e) {
                throw new AssertionError(e);
            }
            checked.countDown();
        }, "own");
        beside.add("b", "second", 0, () -> {
            check(beside.awaitService("own"), "a step did not wait for an earlier one");
            found.add("second");
        }, "later");
        beside.start();
        await(checked);
        beside.join();
        check(found.equals(List.of("made", "second")), found.toString());
    }

    static void theServicesKeepTheirPlaces() {
        ServicesBeside beside = new ServicesBeside();
        List<String> services = new ArrayList<>(List.of("m0", "m1", "m2"));
        beside.add("a", "a1", 1, () -> beside.startedHere().add(new SystemService("a1")));
        beside.add("b", "b1", 1, () -> beside.startedHere().add(new SystemService("b1")));
        beside.add("a", "a2", 2, () -> beside.startedHere().add(new SystemService("a2")));
        beside.start();
        beside.add("c", "c1", 3, () -> beside.startedHere().add(new SystemService("c1")));
        beside.start();
        check(beside.startedHere() == null, "this thread runs no step");
        List<ServicesBeside.Step> steps = beside.join();
        for (int i = steps.size() - 1; i >= 0; i--) {
            List<String> names = new ArrayList<>();
            steps.get(i).started.forEach(service -> names.add(service.name));
            services.addAll(steps.get(i).place, names);
        }
        check(services.equals(List.of("m0", "a1", "b1", "m1", "a2", "m2", "c1")), services.toString());
    }

    static void aFailureFailsTheStart() throws Exception {
        ServicesBeside beside = new ServicesBeside();
        CountDownLatch go = new CountDownLatch(1);
        beside.add("a", "bad", 0, () -> {
            await(go);
            throw new IllegalStateException("no");
        }, "bad");
        beside.add("a", "never", 0, () -> check(false, "went on after a failure"), "never");
        beside.start();
        Thread asker = waiting(() -> beside.awaitService("never"));
        go.countDown();
        asker.join();
        try {
            beside.join();
        } catch (RuntimeException e) {
            check(e.getMessage().contains("bad") && e.getCause() instanceof IllegalStateException, "cause");
            return;
        }
        check(false, "the failure was lost");
    }

    public static void main(String[] args) throws Exception {
        whoAsksWaits();
        nobodyWaitsForWhatCameAfter();
        theServicesKeepTheirPlaces();
        aFailureFailsTheStart();
        System.out.println("all held");
    }
}
"""


def patch(android, number):
    found = list((BASE / android).glob(f"{number}-*.patch"))
    assert len(found) == 1, (android, number, found)
    return found[0].read_text(encoding="utf-8")


def changes(text):
    """The added and the removed lines of each file."""
    files = {}
    for part in re.split(r"^diff --git ", text, flags=re.M)[1:]:
        path = re.search(r"^\+\+\+ b/(\S+)$", part, re.M)[1]
        body = part[part.index("\n@@ "):].splitlines()
        files[path] = tuple("\n".join(line[1:] for line in body if line.startswith(sign))
                            for sign in "+-")
    return files


class ServicesBesidePatchTests(unittest.TestCase):
    def test_nfr4_the_way_itself_is_the_same_in_both_versions(self):
        both = [changes(patch(android, "0051")) for android in ANDROIDS]
        self.assertEqual(set(both[0]), {
            BESIDE, MANAGER, "core/java/android/os/Looper.java",
            "core/java/android/os/ServiceManager.java",
            "core/java/com/android/internal/os/SystemServerClassLoaderFactory.java",
            "core/java/com/android/server/LocalServices.java"})
        self.assertEqual(both[0], both[1])

    def test_nfr4_nothing_waits_for_a_time(self):
        for android in ANDROIDS:
            for number in ("0051", "0052"):
                for added, _ in changes(patch(android, number)).values():
                    self.assertNotRegex(added, r"sleep\(|postDelayed|wait\(\w|Timer|schedule\(")

    def test_nfr4_every_step_taken_from_the_main_thread_starts_beside_it(self):
        for android in ANDROIDS:
            with self.subTest(android=android):
                files = changes(patch(android, "0052"))
                self.assertEqual(set(files), {SERVER})
                added, removed = files[SERVER]
                steps = [step for step in STEPS
                         if android == "android16" or step[1] != "StartVcnManagementService"]
                self.assertEqual(
                    re.findall(r'startBeside\("(\w+)", "(\w+)"', added), [step[:2] for step in steps])
                self.assertEqual(sorted(re.findall(r'traceBegin\("(\w+)"\)', removed)),
                                 sorted(step[1] for step in steps))
                calls = re.split(r"mSystemServiceManager\.startBeside\(", added)[1:]
                for (_, name, brings), call in zip(steps, calls):
                    for bring in brings:
                        self.assertIn(bring, call, name)
                # Every service class and name that left the main thread's steps is still there.
                for used in set(re.findall(r"\b[A-Z][A-Z0-9_]+_(?:CLASS|SERVICE)\b", removed)):
                    self.assertIn(used, added)

    def test_nfr4_the_main_thread_waits_for_all_before_the_job_scheduler(self):
        for android in ANDROIDS:
            text = patch(android, "0052")
            wait = text.index("+            mSystemServiceManager.waitForThoseBeside(t);")
            self.assertGreater(wait, text.rindex("startThoseBeside"))
            self.assertIn('traceBegin("StartJobScheduler")', text[wait:])
            self.assertEqual(text.count("waitForThoseBeside"), 1)

    def test_nfr4_a_start_beside_the_main_thread_leaves_what_the_main_thread_would(self):
        if shutil.which("javac") is None and not os.environ.get("CI"):
            self.skipTest("there is no JDK here")
        source = changes(patch("android17", "0051"))[BESIDE][0]
        with tempfile.TemporaryDirectory() as tmp:
            tmp = Path(tmp)
            files = {**STUBS, "com/android/server/ServicesBeside.java": source,
                     "com/android/server/Beside.java": PROGRAM}
            for name, text in files.items():
                (tmp / name).parent.mkdir(parents=True, exist_ok=True)
                (tmp / name).write_text(text, encoding="utf-8")
            subprocess.run(["javac", "-encoding", "UTF-8", "-d", str(tmp / "out"),
                            *(str(tmp / name) for name in files)], check=True)
            # A wait that never ends is a failure too.
            ran = subprocess.run(["java", "-ea", "-cp", str(tmp / "out"), "com.android.server.Beside"],
                                 capture_output=True, text=True, timeout=60)
            self.assertEqual((ran.returncode, ran.stdout.strip()), (0, "all held"), ran.stderr)


if __name__ == "__main__":
    unittest.main()
