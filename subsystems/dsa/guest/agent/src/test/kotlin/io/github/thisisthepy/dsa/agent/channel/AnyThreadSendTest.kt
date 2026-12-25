package io.github.thisisthepy.dsa.agent.channel

import io.github.thisisthepy.dsa.agent.FakeScheduler
import java.util.concurrent.LinkedBlockingQueue
import java.util.concurrent.TimeUnit
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class AnyThreadSendTest {
    private val sent = mutableListOf<String>()

    private fun sender(post: (() -> Unit) -> Unit, waitMillis: Long, here: Boolean = false) = AnyThreadSend(
        onAgentThread = { here },
        post = post,
        sendNow = { frame -> sent.add(String(frame)) },
        waitMillis = waitMillis,
    )

    @Test
    fun fr36_a_request_told_as_not_sent_never_reaches_the_host() {
        // The agent's thread is busy for longer than the caller waits: the caller gives its
        // request up, so the host must not show the user a prompt for it later.
        val scheduler = FakeScheduler()
        assertFalse(sender({ scheduler.post(it) }, waitMillis = 1).send("check the user".toByteArray()))
        scheduler.runDue()
        assertEquals(emptyList<String>(), sent)
    }

    @Test
    fun fr36_a_request_from_another_thread_is_sent_on_the_agents_thread() {
        val work = LinkedBlockingQueue<() -> Unit>()
        val agent = Thread { work.poll(10, TimeUnit.SECONDS)?.invoke() }.apply { start() }
        assertTrue(sender({ work.offer(it) }, waitMillis = 10_000).send("back up".toByteArray()))
        agent.join(10_000)
        assertEquals(listOf("back up"), sent)
    }

    @Test
    fun fr36_a_request_from_the_agents_thread_is_sent_at_once() {
        assertTrue(sender({ error("nothing is posted") }, waitMillis = 1, here = true).send("ask".toByteArray()))
        assertEquals(listOf("ask"), sent)
    }
}
