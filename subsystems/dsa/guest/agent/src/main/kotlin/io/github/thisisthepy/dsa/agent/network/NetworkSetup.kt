package io.github.thisisthepy.dsa.agent.network

import io.github.thisisthepy.dsa.agent.Log

/**
 * Android's private DNS default: the mode its resolver uses while the user has chosen none
 * (`private_dns_default_mode`; the user's own choice, `private_dns_mode`, is never touched).
 */
interface PrivateDnsPort {
    /** The default mode, or null while Android's own default (opportunistic) applies. */
    fun defaultMode(): String?

    fun setDefaultMode(mode: String)

    companion object {
        val NONE = object : PrivateDnsPort {
            override fun defaultMode(): String? = PRIVATE_DNS_OFF
            override fun setDefaultMode(mode: String) {}
        }
    }
}

/** The private DNS mode that sends no query around the host's resolver. */
const val PRIVATE_DNS_OFF = "off"

/**
 * Leaves every DNS query of the guest to the host's resolver, at every start of the agent. The
 * guest's queries are handed to the host, so the host's hosts file, VPN and DNS filters apply to
 * apps. Android's private DNS would by default try DNS-over-TLS to the network's servers and go
 * around the host, so its default is off; a user who picks a private DNS server in Settings still
 * gets it.
 *
 * The network itself is the host's ([HostConnection]), and the Wi-Fi service follows it: nothing is
 * joined here.
 */
class NetworkSetup(private val privateDns: PrivateDnsPort, private val log: Log) {
    fun useHostResolver() {
        try {
            if (privateDns.defaultMode() != PRIVATE_DNS_OFF) {
                privateDns.setDefaultMode(PRIVATE_DNS_OFF)
                log.info("turned Android's private DNS default off, so the host's resolver answers every query")
            }
        } catch (e: Exception) {
            log.warn("could not turn Android's private DNS default off; DNS-over-TLS may go around the host's resolver", e)
        }
    }
}
