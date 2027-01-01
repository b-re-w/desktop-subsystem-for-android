package io.github.thisisthepy.dsa.agent.platform

import java.io.File
import javax.xml.parsers.DocumentBuilderFactory
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertTrue
import org.junit.Test
import org.w3c.dom.Element

/** Android puts its questions about devices to the agent, and takes the user's answer from it. */
class DeviceAccessManifestTest {
    private val android = "http://schemas.android.com/apk/res/android"
    private val manifest = DocumentBuilderFactory.newInstance()
        .apply { isNamespaceAware = true }
        .newDocumentBuilder()
        .parse(File("src/main/AndroidManifest.xml"))
        .documentElement

    private fun children(tag: String): List<Element> {
        val nodes = manifest.getElementsByTagName(tag)
        return (0 until nodes.length).map { nodes.item(it) as Element }
    }

    private fun Element.attr(name: String): String = getAttributeNS(android, name)

    @Test
    fun fr26_usb_device_question_is_taken_from_the_system_alone_and_shows_no_window() {
        val activity = children("activity").single { it.attr("name") == ".platform.DeviceAccessActivity" }
        assertEquals("false", activity.attr("exported"))
        assertEquals(0, activity.getElementsByTagName("intent-filter").length)
        assertEquals("@android:style/Theme.NoDisplay", activity.attr("theme"))
        assertNotEquals("", activity.attr("taskAffinity"))
    }

    @Test
    fun fr26_usb_device_answer_may_be_given_by_the_agent() {
        val asked = children("uses-permission").map { it.attr("name") }
        val allowed = File("privapp-permissions-dsa-agent.xml").readText()
        for (permission in listOf("android.permission.MANAGE_USB", "android.permission.MANAGE_SERIAL_PORTS")) {
            assertTrue(permission, permission in asked)
            assertTrue(permission, "\"$permission\"" in allowed)
        }
    }
}
