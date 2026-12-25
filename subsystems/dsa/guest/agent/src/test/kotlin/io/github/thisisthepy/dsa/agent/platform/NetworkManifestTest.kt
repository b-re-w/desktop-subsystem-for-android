package io.github.thisisthepy.dsa.agent.platform

import java.io.File
import javax.xml.parsers.DocumentBuilderFactory
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import org.w3c.dom.Element

/**
 * The agent tells the framework of the host's connection as the Wi-Fi service tells of its own,
 * which takes NETWORK_FACTORY. The framework refuses to boot when a privileged app asks for a
 * privileged permission its list does not grant. It turns no Wi-Fi on and saves no network, so it
 * does not ask to.
 */
class NetworkManifestTest {
    private fun names(path: String, tag: String): Set<String> {
        val document = DocumentBuilderFactory.newInstance()
            .apply { isNamespaceAware = true }
            .newDocumentBuilder()
            .parse(File(path))
        val nodes = document.getElementsByTagName(tag)
        return (0 until nodes.length).map { (nodes.item(it) as Element) }
            .map { element ->
                element.getAttributeNS("http://schemas.android.com/apk/res/android", "name")
                    .ifEmpty { element.getAttribute("name") }
            }
            .toSet()
    }

    @Test
    fun fr28_the_agent_may_tell_of_the_hosts_network_and_no_more_of_it() {
        val asked = names("src/main/AndroidManifest.xml", "uses-permission")
        val granted = names("privapp-permissions-dsa-agent.xml", "permission")
        val permission = "android.permission.NETWORK_FACTORY"
        assertTrue(permission, permission in asked && permission in granted)
        for (unused in listOf("ACCESS_WIFI_STATE", "CHANGE_WIFI_STATE", "NETWORK_SETTINGS")) {
            assertFalse(unused, "android.permission.$unused" in asked + granted)
        }
    }
}
