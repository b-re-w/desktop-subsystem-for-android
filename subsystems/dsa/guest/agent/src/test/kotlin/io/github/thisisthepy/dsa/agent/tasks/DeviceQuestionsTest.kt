package io.github.thisisthepy.dsa.agent.tasks

import io.github.thisisthepy.dsa.agent.RecordingLog
import org.junit.Assert.assertEquals
import org.junit.Test

/** Nothing but the user's yes lets an app use a device, and the app always hears an answer. */
class DeviceQuestionsTest {
    private class Request(
        override val taskId: Int = 7,
        override val canKeep: Boolean = true,
        private val fails: Boolean = false,
    ) : DeviceRequest {
        override val packageName = "org.example.scope"
        override val appLabel = "Scope"
        override val deviceName = "ttyUSB0"
        override val recordsSound = false
        val answers = mutableListOf<Pair<Boolean, Boolean>>()
        var gone: () -> Unit = {}

        override fun answer(allowed: Boolean, keep: Boolean) {
            answers += allowed to keep
            if (fails) throw IllegalStateException("UsbService is gone")
        }

        override fun follow(gone: () -> Unit) {
            this.gone = gone
        }
    }

    private class Asker : DeviceAsker {
        var up = true
        val asked = mutableListOf<Int>()
        val withdrawn = mutableListOf<Int>()

        override fun ask(id: Int, request: DeviceRequest): Boolean {
            if (up) asked += id
            return up
        }

        override fun withdraw(id: Int) {
            withdrawn += id
        }
    }

    private val asker = Asker()
    private val questions = DeviceQuestions(asker, RecordingLog(), post = { it() })
    private val no = listOf(false to false)

    private fun asked(request: Request = Request()): Request = request.also { questions.requested(it) }

    @Test
    fun fr26_usb_device_is_the_apps_only_after_the_users_yes() {
        val (once, always, refused) = List(3) { asked() }
        assertEquals(listOf(emptyList<Any>(), emptyList(), emptyList()), listOf(once, always, refused).map { it.answers })

        questions.answered(asker.asked[0], allowed = true, keep = false)
        questions.answered(asker.asked[1], allowed = true, keep = true)
        questions.answered(asker.asked[2], allowed = false, keep = false)

        assertEquals(listOf(true to false), once.answers)
        assertEquals(listOf(true to true), always.answers)
        assertEquals(no, refused.answers)
        assertEquals(0, questions.pending)
        assertEquals(emptyList<Int>(), asker.withdrawn)
    }

    @Test
    fun fr26_usb_device_answer_is_kept_only_where_android_can() {
        val request = asked(Request(canKeep = false))
        questions.answered(asker.asked.single(), allowed = true, keep = true)
        assertEquals(listOf(true to false), request.answers)
    }

    @Test
    fun fr26_usb_device_is_refused_when_the_host_cannot_be_asked_or_is_lost() {
        asker.up = false
        assertEquals(no, asked().answers)
        asker.up = true
        val two = List(2) { asked() }
        questions.disconnected()
        for (request in two) assertEquals(no, request.answers)
        // Its late answer changes nothing.
        questions.answered(asker.asked[0], allowed = true, keep = true)
        assertEquals(no, two[0].answers)
    }

    @Test
    fun fr26_usb_device_is_refused_when_the_app_ends_or_its_window_closes() {
        val ended = asked(Request(taskId = 0))
        ended.gone()
        assertEquals(no, ended.answers)
        val (closed, other) = listOf(asked(Request(taskId = 3)), asked(Request(taskId = 4)))
        questions.tasks(setOf(4))
        assertEquals(no, closed.answers)
        assertEquals(emptyList<Any>(), other.answers)
        // The user is asked no more, each once.
        ended.gone()
        questions.tasks(setOf(4))
        assertEquals(asker.asked.take(2), asker.withdrawn)
        assertEquals(1, questions.pending)
    }

    @Test
    fun nfr5_an_answer_that_android_does_not_take_ends_nothing() {
        val failing = asked(Request(fails = true))
        val other = asked()
        questions.disconnected()
        assertEquals(no, failing.answers)
        assertEquals(no, other.answers)
    }
}
