"""Tests for the patch to the Wi-Fi module that follows the host's Wi-Fi on a device without a
radio (0001 of packages/modules/Wifi, in service-wifi.jar).

WifiManager looked for a radio, found none and told every app that Wi-Fi was off, while
ConnectivityManager told the same app it was on the host's. HostClientModeManager answers from the
Wi-Fi network ConnectivityService has. Whether the patch applies to the pinned source is checked by
.github/scripts/framework/check-patches.sh in the Framework build, which also compiles it; these
tests check what it changes, and check-android.sh asks a running guest."""

import sys
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import framework_lock  # noqa: E402

VERSIONS = ("android16", "android17")
SERVICE = "service/java/com/android/server/wifi/"


def patch(android):
    found = list((HERE / "patches/packages/modules/Wifi" / android).glob("0001-*.patch"))
    assert len(found) == 1, android
    return found[0]


def added(android, name):
    """The lines the patch adds to the file `name` of the service, as one text."""
    out, current = [], None
    for line in patch(android).read_text(encoding="utf-8").splitlines():
        if line.startswith("+++ b/"):
            current = line[len("+++ b/"):]
        elif current == SERVICE + name and line.startswith("+"):
            out.append(line[1:])
    return "\n".join(out)


def method(text, signature):
    start = text.index(signature)
    depth = 0
    for i in range(text.index("{", start), len(text)):
        depth += {"{": 1, "}": -1}.get(text[i], 0)
        if depth == 0:
            return text[start:i + 1]
    raise AssertionError(f"{signature} does not end")


class HostWifiPatchTests(unittest.TestCase):
    def test_fr28_both_releases_follow_the_hosts_wifi_the_same_way(self):
        self.assertEqual(added("android16", "HostClientModeManager.java"),
                         added("android17", "HostClientModeManager.java"))
        for android in VERSIONS:
            self.assertTrue(framework_lock.java_only(patch(android)))
            version = framework_lock.version_entry(framework_lock.load(), android)
            commit = version["services_projects"][0]["commit"]
            self.assertIn(f"Applies to packages/modules/Wifi at {commit}", patch(android).read_text(encoding="utf-8"))
            self.assertIn("new HostClientModeManager(mContext, mWifiHandler)", added(android, "WifiInjector.java"))

    def test_nfr1_wifi_never_opens_a_wifi_hal(self):
        # The image leaves the Wi-Fi HAL out for this: the state machine returns in the state of
        # a device without a radio before the line of the published source that opens the HAL.
        for android in VERSIONS:
            lines = added(android, "ActiveModeWarden.java")
            begun = lines.index("if (mDefaultClientModeManager instanceof HostClientModeManager) {")
            branch = lines[begun:]
            self.assertLess(branch.index("setInitialState(mHostState);"), branch.index("return;"))
            self.assertNotIn("mWifiNative", lines)
            self.assertNotIn("startHal", added(android, "HostClientModeManager.java"))

    def test_fr28_wifi_manager_answers_from_the_network_connectivity_service_has(self):
        for android in VERSIONS:
            host = added(android, "HostClientModeManager.java")
            start = method(host, "void start(")
            self.assertIn("setWifiStateForApiCalls(WifiManager.WIFI_STATE_ENABLED)", start)
            self.assertIn("addTransportType(NetworkCapabilities.TRANSPORT_WIFI)", start)
            self.assertIn("NET_CAPABILITY_NOT_VPN", start)
            changed = method(host, "public void onCapabilitiesChanged(")
            self.assertIn("mWifiInfo = new WifiInfo((WifiInfo) capabilities.getTransportInfo());", changed)
            # It is woken by what ConnectivityService tells: nothing asks on a clock.
            for word in ("postDelayed", "Alarm", "sleep(", "Timer"):
                self.assertNotIn(word, host)

    def test_fr28_a_changed_network_is_left_before_the_next_is_joined(self):
        for android in VERSIONS:
            host = added(android, "HostClientModeManager.java")
            changed = method(host, "public void onCapabilitiesChanged(")
            self.assertLess(changed.index("leave();"), changed.index("tellNetworkState(DetailedState.CONNECTED);"))
            self.assertIn("tellNetworkState(DetailedState.DISCONNECTED);", method(host, "private void leave()"))
            self.assertIn("if (network.equals(mNetwork)) leave();", method(host, "public void onLost("))
            self.assertIn("ClientModeImpl.sendNetworkChangeBroadcast(", method(host, "private void tellNetworkState("))
            self.assertIn("if (level != mSignalLevel)", changed)

    def test_fr28_the_scan_the_addresses_and_the_saved_network_are_the_hosts(self):
        for android in VERSIONS:
            host = added(android, "HostClientModeManager.java")
            scan = added(android, "ScanRequestProxy.java")
            service = added(android, "WifiServiceImpl.java")
            self.assertIn("sendScanResultBroadcast(true);", scan)
            self.assertIn(".getScanResults();", scan)
            for call in ("List<ScanResult> getScanResults()", "WifiConfiguration getConfiguration()"):
                # On a cable there is none.
                self.assertIn("mNetwork == null || mWifiInfo.getWifiSsid() == null", method(host, call))
            self.assertIn("setGateway(route.getGateway())", method(host, "syncGetDhcpResultsParcelable()"))
            self.assertIn("::getConfiguration", service)
            self.assertIn("return enable;", service)

    def test_fr28_no_mode_is_started_and_no_radio_is_asked_for(self):
        for android in VERSIONS:
            warden = added(android, "ActiveModeWarden.java")
            start = warden[:warden.index("class HostState")]
            self.assertIn("setInitialState(mHostState);", start)
            self.assertNotIn("mWifiNative", warden)
            self.assertNotIn("startPrimaryClientModeManager", warden)
            state = method(warden, "public boolean processMessageImpl(Message msg)")
            # Who waits for a mode hears that there is none.
            self.assertIn("listener.onAnswer(null);", state)
            self.assertIn("WIFI_AP_STATE_FAILED", state)
            self.assertNotIn("transitionTo", state)


if __name__ == "__main__":
    unittest.main()
