package io.github.thisisthepy.dsa.agent.tasks

import io.github.thisisthepy.dsa.agent.decode
import io.github.thisisthepy.dsa.agent.overlays.GuestWindow
import io.github.thisisthepy.dsa.control.v1.Envelope
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class SecureTasksTest {
    private val sent = mutableListOf<Envelope>()
    private var channelUp = true
    private val secure = SecureTasks { frame ->
        if (channelUp) sent += decode(frame)
        channelUp
    }
    private val bank = mapOf(7 to ("com.example.bank" to TaskBounds(0, 0, 800, 600)))

    private fun window(secure: Boolean, packageName: String = "com.example.bank", visible: Boolean = true) =
        GuestWindow(
            identity = Any(),
            packageName = packageName,
            ownerUid = 10_000,
            type = 1,
            surface = TaskBounds(0, 0, 800, 600),
            title = "",
            visible = visible,
            focusable = true,
            touchable = true,
            secure = secure,
        )

    @Test
    fun fr45_a_task_with_a_secure_window_is_told_secure_and_then_not() {
        secure.update(listOf(window(secure = true)), bank)
        assertEquals(1, sent.size)
        assertEquals(Envelope.BodyCase.TASK_SECURE, sent[0].bodyCase)
        assertEquals(7, sent[0].taskSecure.taskId)
        assertTrue(sent[0].taskSecure.secure)

        secure.update(listOf(window(secure = true)), bank)
        assertEquals("nothing changed, nothing is sent", 1, sent.size)

        secure.update(listOf(window(secure = false)), bank)
        assertEquals(2, sent.size)
        assertEquals(false, sent[1].taskSecure.secure)
    }

    @Test
    fun fr45_another_apps_or_a_hidden_secure_window_leaves_the_task_as_it_is() {
        secure.update(listOf(window(secure = true, packageName = "com.other")), bank)
        secure.update(listOf(window(secure = true, visible = false)), bank)
        assertTrue(sent.isEmpty())
    }

    @Test
    fun fr45_a_secure_task_is_told_again_after_the_channel_comes_back() {
        channelUp = false
        secure.update(listOf(window(secure = true)), bank)
        assertTrue(secure.secure.isEmpty())
        channelUp = true
        secure.update(listOf(window(secure = true)), bank)
        assertEquals(setOf(7), secure.secure)
        secure.resend()
        secure.update(listOf(window(secure = true)), bank)
        assertEquals(2, sent.size)
    }
}
