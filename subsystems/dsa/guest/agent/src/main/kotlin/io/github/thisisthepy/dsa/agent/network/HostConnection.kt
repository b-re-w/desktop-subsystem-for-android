package io.github.thisisthepy.dsa.agent.network

import io.github.thisisthepy.dsa.agent.Log
import io.github.thisisthepy.dsa.control.v1.ConnectionCarrier
import io.github.thisisthepy.dsa.control.v1.Envelope
import java.net.InetAddress

/** What carries the device's network. */
enum class Carrier { WIRED, WIFI, CELLULAR }

/** An address of the device's, and the way from it to everywhere else when there is one. */
data class DeviceAddress(val address: InetAddress, val prefix: Int, val gateway: InetAddress?)

/** What the host tells of the Wi-Fi beside its name; null or 0 is what it does not. */
data class WifiLink(
    /** The address of the access point. */
    val bssid: String? = null,
    /** How strong the signal is, in dBm. */
    val dbm: Int = 0,
    /** The middle of the channel, in MHz. */
    val mhz: Int = 0,
    /** How fast it sends and receives, in Mbit/s. */
    val txMbps: Int = 0,
    val rxMbps: Int = 0,
)

/** The device's network as apps see it. */
data class DeviceNetwork(
    val carrier: Carrier,
    /** The Wi-Fi's name, or null when there is none or it is not known. */
    val ssid: String?,
    /** How well the signal is heard, from 0 to 5, or null when that is not known. */
    val bars: Int?,
    val metered: Boolean,
    val roaming: Boolean,
    val addresses: List<DeviceAddress>,
    /** The longest packet, in bytes, or 0 when it is not known. */
    val mtu: Int,
    /**
     * The host's user goes through a proxy on this network. Apps are then told of the one on the
     * guest's own address, behind which each app's process on the host finds the way to each
     * destination as the host's settings have it.
     */
    val proxied: Boolean = false,
    val link: WifiLink = WifiLink(),
) {
    /**
     * How strong the signal is, in dBm, or null when that is not known. What the host calls a bar
     * is a fifth of the way from -100 to -50.
     */
    val dbm: Int? get() = link.dbm.takeIf { it != 0 } ?: bars?.let { it * 10 - 100 }

    /** Whether [other] is this network with something about it changed, not another network. */
    fun isSameNetworkAs(other: DeviceNetwork) = carrier == other.carrier && ssid == other.ssid
}

/**
 * What the network can do, as NetworkCapabilities numbers them: it reaches the internet, is not
 * suspended, congested or managed by a VCN, and costs nothing by the byte or is not roaming as
 * the host says.
 */
fun DeviceNetwork.capabilities(): List<Int> = buildList {
    add(INTERNET)
    add(NOT_SUSPENDED)
    add(NOT_CONGESTED)
    add(NOT_VCN_MANAGED)
    if (!metered) add(NOT_METERED)
    if (!roaming) add(NOT_ROAMING)
}

// NetworkCapabilities.NET_CAPABILITY_*, NOT_VCN_MANAGED among them a system API.
internal const val NOT_METERED = 11
internal const val INTERNET = 12
internal const val NOT_ROAMING = 18
internal const val NOT_CONGESTED = 20
internal const val NOT_SUSPENDED = 21
internal const val NOT_VCN_MANAGED = 28

/** The networks Android's framework knows of, to which one of the device's is added. */
interface DeviceNetworkPort {
    /** Adds [network], which apps use from then on. */
    fun connect(network: DeviceNetwork)

    /** Tells what changed about the network that was added last. */
    fun update(network: DeviceNetwork)

    /** Takes the network that was added last away. */
    fun disconnect()

    companion object {
        val NONE = object : DeviceNetworkPort {
            override fun connect(network: DeviceNetwork) {}
            override fun update(network: DeviceNetwork) {}
            override fun disconnect() {}
        }
    }
}

/**
 * Shows Android the host's connection as the device's own. The guest's kernel has no network
 * device: an app's connection is made by the host. What is left is to tell Android's framework
 * that there is a network and what it is like, so that apps hear of Wi-Fi when the host is on
 * Wi-Fi and of Ethernet when it is on a cable, spare a connection the user pays for by the byte,
 * and hear when the host goes offline or changes its network.
 *
 * A host whose guest has a network of its own never says anything here.
 */
class HostConnection(private val device: DeviceNetworkPort, private val log: Log) {
    private var shown: DeviceNetwork? = null

    /** Acts on the frame if it is the host's word on its connection. */
    fun handle(envelope: Envelope): Boolean {
        if (envelope.bodyCase != Envelope.BodyCase.HOST_CONNECTION) return false
        try {
            follow(read(envelope.hostConnection))
        } catch (e: Exception) {
            log.warn("could not show apps the host's connection", e)
        }
        return true
    }

    private fun follow(network: DeviceNetwork?) {
        val before = shown
        if (network == before) return
        // Whatever fails from here on, the next word of the host's starts anew.
        shown = null
        when {
            network == null -> {
                device.disconnect()
                log.info("the host has no connection")
            }
            before != null && before.isSameNetworkAs(network) -> device.update(network)
            else -> {
                if (before != null) device.disconnect()
                device.connect(network)
                log.info("apps are on the host's network: ${network.carrier}, metered ${network.metered}")
            }
        }
        shown = network
    }

    private fun read(connection: io.github.thisisthepy.dsa.control.v1.HostConnection): DeviceNetwork? {
        val carrier = when (connection.carrier) {
            ConnectionCarrier.CONNECTION_CARRIER_WIRED -> Carrier.WIRED
            ConnectionCarrier.CONNECTION_CARRIER_WIFI -> Carrier.WIFI
            ConnectionCarrier.CONNECTION_CARRIER_CELLULAR -> Carrier.CELLULAR
            else -> return null
        }
        return DeviceNetwork(
            carrier = carrier,
            ssid = connection.ssid.takeIf { carrier == Carrier.WIFI && it.isNotEmpty() },
            bars = if (connection.signalKnown) connection.bars.coerceIn(0, 5) else null,
            metered = connection.metered,
            roaming = connection.roaming,
            addresses = connection.addressesList.map {
                DeviceAddress(
                    InetAddress.getByAddress(it.address.toByteArray()),
                    it.prefix,
                    if (it.gateway.isEmpty) null else InetAddress.getByAddress(it.gateway.toByteArray()),
                )
            },
            mtu = connection.mtu,
            proxied = connection.proxied,
            link = if (carrier != Carrier.WIFI) {
                WifiLink()
            } else {
                WifiLink(
                    bssid = connection.bssid.ifEmpty { null },
                    dbm = connection.rssiDbm,
                    mhz = connection.frequencyMhz,
                    txMbps = connection.txMbps,
                    rxMbps = connection.rxMbps,
                )
            },
        )
    }
}
