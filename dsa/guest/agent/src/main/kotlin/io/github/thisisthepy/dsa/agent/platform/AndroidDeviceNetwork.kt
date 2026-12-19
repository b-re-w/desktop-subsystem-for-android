package io.github.thisisthepy.dsa.agent.platform

import android.content.Context
import android.net.ConnectivityManager
import android.net.IpPrefix
import android.net.LinkAddress
import android.net.LinkProperties
import android.net.NetworkAgent
import android.net.NetworkAgentConfig
import android.net.NetworkCapabilities
import android.net.NetworkScore
import android.net.ProxyInfo
import android.net.RouteInfo
import android.net.TransportInfo
import android.net.wifi.WifiInfo
import android.os.Looper
import io.github.thisisthepy.dsa.agent.network.Carrier
import io.github.thisisthepy.dsa.agent.network.DeviceNetwork
import io.github.thisisthepy.dsa.agent.network.DeviceNetworkPort
import java.net.Inet4Address
import java.net.InetAddress
import java.net.NetworkInterface

/**
 * A network the framework is told of through its NetworkAgent, as the Wi-Fi and the Ethernet
 * service tell it of theirs. The agent may because it holds NETWORK_FACTORY as a platform app.
 * The network has no device in the guest's kernel: the framework notes that it cannot set one up
 * and goes on, and an app's connection needs none.
 */
@Suppress("DEPRECATION")
class AndroidDeviceNetwork(private val context: Context, private val looper: Looper) : DeviceNetworkPort {
    private var agent: NetworkAgent? = null

    override fun connect(network: DeviceNetwork) {
        // One the framework took only half.
        disconnect()
        val (type, name) = when (network.carrier) {
            Carrier.WIRED -> ConnectivityManager.TYPE_ETHERNET to "Ethernet"
            Carrier.WIFI -> ConnectivityManager.TYPE_WIFI to "WIFI"
            Carrier.CELLULAR -> ConnectivityManager.TYPE_MOBILE to "MOBILE"
        }
        val config = NetworkAgentConfig.Builder().setLegacyType(type).setLegacyTypeName(name)
        network.ssid?.let { config.setLegacyExtraInfo("\"$it\"") }
        val score = NetworkScore.Builder().setLegacyInt(SCORE).build()
        val added = object : NetworkAgent(
            context, looper, "DsaHostNetwork", capabilities(network), link(network), score, config.build(), null,
        ) {}
        agent = added
        added.register()
        added.markConnected()
    }

    override fun update(network: DeviceNetwork) {
        agent?.sendLinkProperties(link(network))
        agent?.sendNetworkCapabilities(capabilities(network))
    }

    override fun disconnect() {
        agent?.unregister()
        agent = null
    }

    private fun capabilities(network: DeviceNetwork): NetworkCapabilities {
        val type = Class.forName("android.net.NetworkCapabilities\$Builder")
        val builder = type.getConstructor().newInstance()
        val add = type.getMethod("addCapability", Int::class.java)
        val capabilities = buildList<Int> {
            add(NetworkCapabilities.NET_CAPABILITY_INTERNET)
            add(NetworkCapabilities.NET_CAPABILITY_NOT_SUSPENDED)
            add(NetworkCapabilities.NET_CAPABILITY_NOT_CONGESTED)
            add(NOT_VCN_MANAGED)
            if (!network.metered) add(NetworkCapabilities.NET_CAPABILITY_NOT_METERED)
            if (!network.roaming) add(NetworkCapabilities.NET_CAPABILITY_NOT_ROAMING)
        }
        for (capability in capabilities) add.invoke(builder, capability)
        val transport = when (network.carrier) {
            Carrier.WIRED -> NetworkCapabilities.TRANSPORT_ETHERNET
            Carrier.WIFI -> NetworkCapabilities.TRANSPORT_WIFI
            Carrier.CELLULAR -> NetworkCapabilities.TRANSPORT_CELLULAR
        }
        type.getMethod("addTransportType", Int::class.java).invoke(builder, transport)
        // What the host calls a bar is a fifth of the way from -100 to -50 dBm.
        val signal = network.bars?.let { it * 10 - 100 }
        signal?.let { type.getMethod("setSignalStrength", Int::class.java).invoke(builder, it) }
        if (network.carrier == Carrier.WIFI) {
            val wifi = WifiInfo.Builder()
            network.ssid?.let {
                wifi.setSsid(it.toByteArray())
                type.getMethod("setSsid", String::class.java).invoke(builder, "\"$it\"")
            }
            signal?.let { wifi.setRssi(it) }
            type.getMethod("setTransportInfo", TransportInfo::class.java).invoke(builder, wifi.build())
        }
        return type.getMethod("build").invoke(builder) as NetworkCapabilities
    }

    private fun link(network: DeviceNetwork) = LinkProperties().apply {
        val known = network.addresses.firstNotNullOfOrNull { NetworkInterface.getByInetAddress(it.address)?.name }
        val name = known ?: when (network.carrier) {
            Carrier.WIRED -> "eth0"
            Carrier.WIFI -> "wlan0"
            Carrier.CELLULAR -> "rmnet0"
        }
        interfaceName = name
        val address = LinkAddress::class.java.getConstructor(InetAddress::class.java, Int::class.java)
        setLinkAddresses(network.addresses.map { address.newInstance(it.address, it.prefix) })
        val route = RouteInfo::class.java.getConstructor(
            IpPrefix::class.java, InetAddress::class.java, String::class.java, Int::class.java,
        )
        for (gateway in network.addresses.mapNotNull { it.gateway }.distinct()) {
            val everywhere = InetAddress.getByAddress(ByteArray(if (gateway is Inet4Address) 4 else 16))
            addRoute(route.newInstance(IpPrefix(everywhere, 0), gateway, name, RouteInfo.RTN_UNICAST))
        }
        // What is asked here the host's resolver answers: the guest's kernel hands it over.
        setDnsServers(listOf(InetAddress.getByAddress(byteArrayOf(127, 0, 0, 1))))
        if (network.mtu > 0) mtu = network.mtu
        // The guest's kernel hands what is sent there to the app's own process on the host. What
        // is for the guest itself stays in it: the host refuses a way to its own address.
        if (network.proxied) httpProxy = ProxyInfo.buildDirectProxy("127.0.0.1", PROXY_PORT, HERE)
    }

    private companion object {
        /** Where the host's proxy is on the guest's own address. */
        const val PROXY_PORT = 3128

        /** The guest's own names and addresses, which no proxy is asked for. */
        val HERE = listOf("localhost", "127.0.0.1", "::1")

        /** What the framework gives a Wi-Fi that works. */
        const val SCORE = 60

        /** NetworkCapabilities.NET_CAPABILITY_NOT_VCN_MANAGED, a system API. */
        const val NOT_VCN_MANAGED = 28
    }
}
