package io.github.thisisthepy.dsa.agent

import org.junit.Assert.assertEquals
import org.junit.Test

class OnFirstUseTest {
    private val inner = FakeScheduler()
    private var made = 0
    private val scheduler: Scheduler = OnFirstUse {
        made++
        inner
    }

    @Test
    fun nfr1_a_thread_is_made_by_the_first_work_and_only_once() {
        scheduler.cancel("nothing")
        assertEquals("nothing was posted yet", 0, made)

        scheduler.post {}
        scheduler.postDelayed(10) {}
        assertEquals(1, made)
        assertEquals(2, inner.waiting)
    }

    @Test
    fun nfr1_work_that_goes_first_and_work_that_is_cancelled_reach_the_thread() {
        val ran = mutableListOf<String>()
        scheduler.post { ran += "second" }
        scheduler.postFirst { ran += "first" }
        scheduler.postDelayed(0, "token") { ran += "never" }
        scheduler.cancel("token")
        inner.runDue()
        assertEquals(listOf("first", "second"), ran)
    }
}
