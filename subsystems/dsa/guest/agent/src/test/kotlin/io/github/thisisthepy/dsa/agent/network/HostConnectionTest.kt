package io.github.thisisthepy.dsa.agent.network

import com.google.protobuf.ByteString
import io.github.thisisthepy.dsa.agent.Log
import io.github.thisisthepy.dsa.control.v1.ConnectionAddress
import io.github.thisisthepy.dsa.control.v1.ConnectionCarrier
import io.github.thisisthepy.dsa.control.v1.Envelope
import java.net.InetAddress
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import io.github.thisisthepy.dsa.control.v1.HostConnection as Word

private class FakeDevice : DeviceNetworkPort {
    val calls = mutableListOf<Pair<String, DeviceNetwork?>>()
    var fails = false

    override fun connect(network: DeviceNetwork) {
        if (fails) throw IllegalStateException("no framework yet")
        calls += "connect" to network
    }

    override fun update(network: DeviceNetwork) {
        calls += "update" to network
    }

    override fun disconnect() {
        calls += "disconnect" to null
    }
}

private object Quiet : Log {
    override fun info(message: String) {}

    override fun warn(message: String, error: Throwable?) {}
}

class HostConnectionTest {
    private val device = FakeDevice()
    private val connection = HostConnection(device, Quiet)

    private fun hear(word: Word.Builder) =
        assertTrue(connection.handle(Envelope.newBuilder().setHostConnection(word).build()))

    private fun wifi(ssid: String, bars: Int, metered: Boolean = false) = Word.newBuilder()
        .setCarrier(ConnectionCarrier.CONNECTION_CARRIER_WIFI)
        .setSsid(ssid)
        .setSignalKnown(true)
        .setBars(bars)
        .setMetered(metered)

    private fun kinds() = device.calls.map { it.first }

    @Test
    fun fr28_android_shows_the_host_connection_type() {
        hear(
            Word.newBuilder()
                .setCarrier(ConnectionCarrier.CONNECTION_CARRIER_WIRED)
                .setMtu(1500)
                .addAddresses(
                    ConnectionAddress.newBuilder()
                        .setAddress(ByteString.copyFrom(byteArrayOf(10, 0, 0, 7)))
                        .setPrefix(24)
                        .setGateway(ByteString.copyFrom(byteArrayOf(10, 0, 0, 1))),
                ),
        )
        val address = DeviceAddress(InetAddress.getByName("10.0.0.7"), 24, InetAddress.getByName("10.0.0.1"))
        val wired = DeviceNetwork(Carrier.WIRED, null, null, false, false, listOf(address), 1500)
        assertEquals(listOf("connect" to wired), device.calls)
    }

    @Test
    fun fr28_the_same_wifi_changes_in_place_and_another_one_takes_its_place() {
        hear(wifi("home", 3))
        hear(wifi("home", 3))
        hear(wifi("home", 4, metered = true))
        assertEquals(listOf("connect", "update"), kinds())
        assertEquals(4, device.calls.last().second?.bars)
        assertEquals(true, device.calls.last().second?.metered)
        hear(wifi("cafe", 2))
        assertEquals(listOf("connect", "update", "disconnect", "connect"), kinds())
        assertEquals("cafe", device.calls.last().second?.ssid)
    }

    @Test
    fun fr28_a_host_that_goes_offline_takes_the_network_away_until_it_is_back() {
        hear(wifi("home", 3))
        hear(Word.newBuilder())
        hear(Word.newBuilder())
        hear(wifi("home", 3))
        assertEquals(listOf("connect", "disconnect", "connect"), kinds())
    }

    @Test
    fun fr28_a_network_the_framework_did_not_take_is_given_to_it_again() {
        device.fails = true
        hear(wifi("home", 3))
        device.fails = false
        hear(wifi("home", 3))
        assertEquals(listOf("connect"), kinds())
    }

    @Test
    fun fr28_a_network_the_host_reaches_through_a_proxy_says_so_and_changes_in_place() {
        hear(wifi("home", 3))
        hear(wifi("home", 3).setProxied(true))
        hear(wifi("home", 3).setProxied(false))
        assertEquals(listOf("connect", "update", "update"), kinds())
        assertEquals(listOf(false, true, false), device.calls.map { it.second?.proxied })
    }

    @Test
    fun fr28_the_network_reaches_the_internet_and_says_what_it_costs() {
        val home = DeviceNetwork(Carrier.WIFI, "home", 3, metered = false, roaming = false, emptyList(), 0)
        assertEquals(listOf(12, 21, 20, 28, 11, 18), home.capabilities())
        val paid = home.copy(metered = true, roaming = true)
        assertEquals(listOf(12, 21, 20, 28), paid.capabilities())
    }

    @Test
    fun fr28_the_wifi_is_described_as_the_host_tells_of_it() {
        hear(
            wifi("home", 4).setBssid("02:1a:2b:3c:4d:5e").setRssiDbm(-57).setFrequencyMhz(5180)
                .setTxMbps(866).setRxMbps(780),
        )
        // Another access point of the same network.
        hear(wifi("home", 3).setBssid("02:1a:2b:3c:4d:5f").setRssiDbm(-66).setFrequencyMhz(2437))
        assertEquals(listOf("connect", "update"), kinds())
        assertEquals(WifiLink("02:1a:2b:3c:4d:5e", -57, 5180, 866, 780), device.calls[0].second?.link)
        assertEquals(-57, device.calls[0].second?.dbm)
        assertEquals(WifiLink("02:1a:2b:3c:4d:5f", -66, 2437), device.calls[1].second?.link)
    }

    @Test
    fun fr28_what_the_host_does_not_tell_of_the_wifi_is_not_made_up() {
        hear(wifi("home", 4))
        assertEquals(WifiLink(), device.calls.last().second?.link)
        // The bars still say about how strong the signal is.
        assertEquals(-60, device.calls.last().second?.dbm)
        hear(
            Word.newBuilder().setCarrier(ConnectionCarrier.CONNECTION_CARRIER_WIRED)
                .setBssid("02:1a:2b:3c:4d:5e").setRssiDbm(-57),
        )
        assertEquals(WifiLink(), device.calls.last().second?.link)
        assertEquals(null, device.calls.last().second?.dbm)
    }

    @Test
    fun fr28_other_frames_are_left_to_others() {
        assertFalse(connection.handle(Envelope.getDefaultInstance()))
    }
}
