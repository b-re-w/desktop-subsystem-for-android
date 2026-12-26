package io.github.thisisthepy.dsa.agent.tasks

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class TaskTokensTest {
    @Test
    fun fr4_a_task_the_last_read_had_is_resized_by_the_token_it_carried() {
        val tokens = TaskTokens()
        assertNull(tokens.of(7))
        tokens.read(mapOf(7 to "seven", 8 to "eight"))
        assertEquals("seven", tokens.of(7))
        // Task 7 ended.
        tokens.read(mapOf(8 to "eight"))
        assertNull(tokens.of(7))
        assertEquals("eight", tokens.of(8))
    }
}
