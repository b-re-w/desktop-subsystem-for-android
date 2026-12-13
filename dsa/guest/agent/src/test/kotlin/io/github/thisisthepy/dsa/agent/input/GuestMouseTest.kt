package io.github.thisisthepy.dsa.agent.input

import io.github.thisisthepy.dsa.agent.FakeMouseChannel
import io.github.thisisthepy.dsa.agent.RecordingLog
import io.github.thisisthepy.dsa.agent.tasks.TaskBounds
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class GuestMouseTest {
    @Test
    fun fr5_the_wheel_goes_in_120ths_of_a_notch() {
        assertEquals(120, GuestMouse.wheel(1f))
        assertEquals(-60, GuestMouse.wheel(-0.5f))
        assertEquals(15, GuestMouse.wheel(0.125f))
        assertEquals(0, GuestMouse.wheel(Float.NaN))
    }

    @Test
    fun fr5_the_pointer_parks_in_a_corner_no_window_covers() {
        val none = emptyList<TaskBounds>()
        assertEquals(0 to 0, GuestMouse.freeCorner(800, 600, none))
        val topLeft = listOf(TaskBounds(0, 0, 10, 10))
        assertEquals(799 to 0, GuestMouse.freeCorner(800, 600, topLeft))
        val top = listOf(TaskBounds(0, 0, 800, 10))
        assertEquals(0 to 599, GuestMouse.freeCorner(800, 600, top))
        assertNull(GuestMouse.freeCorner(800, 600, listOf(TaskBounds(0, 0, 800, 600))))
    }

    @Test
    fun fr5_a_display_every_corner_of_which_a_window_covers_only_releases_the_buttons() {
        val daemon = FakeMouseChannel()
        val mouse = GuestMouse(daemon, { 5f to 5f }, { 800 to 600 }, { listOf(TaskBounds(0, 0, 800, 600)) }, RecordingLog())
        mouse.moveTo(10f, 10f, 1)
        mouse.park()
        assertEquals(MouseChannel.CAPTURED, daemon.calls.last().kind)
        assertEquals(0f to 0f, daemon.calls.last().let { it.x to it.y })
        assertEquals(0, daemon.buttons)
    }
}
