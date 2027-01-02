package io.github.thisisthepy.dsa.agent.settings

import io.github.thisisthepy.dsa.agent.RecordingLog
import io.github.thisisthepy.dsa.control.v1.DeveloperMode
import io.github.thisisthepy.dsx.control.v1.Envelope
import io.github.thisisthepy.dsx.control.v1.ScreenState
import io.github.thisisthepy.dsx.control.v1.SystemMessage
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class DeveloperModeSyncTest {
    private val set = mutableListOf<Boolean>()
    private val log = RecordingLog()
    private val sync = DeveloperModeSync({ on -> set += on }, log)

    private fun mode(on: Boolean): Envelope =
        Envelope.newBuilder().setSystem(SystemMessage.newBuilder().setDeveloperMode(DeveloperMode.newBuilder().setOn(on))).build()

    @Test
    fun fr20_androids_adb_setting_follows_developer_mode() {
        assertTrue(sync.handle(mode(true)))
        assertTrue(sync.handle(mode(false)))
        assertEquals(listOf(true, false), set)
    }

    @Test
    fun fr20_a_setting_that_cannot_be_written_is_logged() {
        val refused = DeveloperModeSync({ throw SecurityException("not allowed") }, log)
        assertTrue(refused.handle(mode(true)))
        assertTrue(log.lines.any { it.startsWith("warn: could not set Android's adb setting") })
    }

    @Test
    fun fr20_other_frames_leave_the_setting() {
        assertFalse(
            sync.handle(Envelope.newBuilder().setScreenState(ScreenState.newBuilder().setOn(true)).build()),
        )
        assertTrue(set.isEmpty())
    }
}
