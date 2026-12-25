package io.github.thisisthepy.dsa.agent.network

import io.github.thisisthepy.dsa.agent.Log
import org.junit.Test
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue

private class Lines : Log {
    val lines = mutableListOf<String>()

    override fun info(message: String) {
        lines += message
    }

    override fun warn(message: String, error: Throwable?) {
        lines += "warn: $message"
    }
}

class NetworkSetupTest {
    private class FakePrivateDns(var mode: String? = null) : PrivateDnsPort {
        val written = mutableListOf<String>()

        override fun defaultMode(): String? = mode

        override fun setDefaultMode(mode: String) {
            written += mode
            this.mode = mode
        }
    }

    @Test
    fun fr28_private_dns_defaults_to_off_so_the_hosts_resolver_answers() {
        val privateDns = FakePrivateDns()
        val setup = NetworkSetup(privateDns, Lines())
        setup.useHostResolver()
        assertEquals(listOf(PRIVATE_DNS_OFF), privateDns.written)
        // Once off, it is not written again at the next start.
        setup.useHostResolver()
        assertEquals(listOf(PRIVATE_DNS_OFF), privateDns.written)
    }

    @Test
    fun fr28_a_private_dns_that_cannot_be_set_is_said_and_stops_nothing() {
        val log = Lines()
        val broken = object : PrivateDnsPort {
            override fun defaultMode(): String? = "opportunistic"
            override fun setDefaultMode(mode: String) {
                throw SecurityException("no permission")
            }
        }
        NetworkSetup(broken, log).useHostResolver()
        assertTrue(log.lines.any { it.startsWith("warn:") && it.contains("private DNS") })
    }
}
