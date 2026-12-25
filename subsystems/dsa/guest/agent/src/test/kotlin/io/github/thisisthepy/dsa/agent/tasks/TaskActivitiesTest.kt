package io.github.thisisthepy.dsa.agent.tasks

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class TaskActivitiesTest {
    private val asked = mutableListOf<ActivityName>()
    private val installed = mutableMapOf("org.example.notes" to "/data/app/notes-1", "org.example.photos" to "/data/app/photos-1")

    private val list = ActivityName("org.example.notes", "org.example.notes.List")
    private val note = ActivityName("org.example.notes", "org.example.notes.Note")
    private val picker = ActivityName("org.example.photos", "org.example.photos.Picker")

    /** Each entry says which activity it is and which installed copy it was read from. */
    private val activities = TaskActivities(
        entry = { name ->
            asked += name
            installed[name.packageName]?.let { "${name.className} of $it" }
        },
        installedCopy = { installed[it] },
    )

    @Test
    fun fr4_a_task_with_one_activity_asks_the_package_manager_for_nothing() {
        repeat(3) {
            assertEquals("sent", activities.top(list, "sent"))
            assertEquals("sent", activities.root(list, list, "sent"))
        }
        assertEquals(emptyList<ActivityName>(), asked)
    }

    @Test
    fun fr4_the_activity_under_the_top_one_is_asked_for_once_however_often_the_tasks_are_read() {
        repeat(3) {
            assertEquals("sent", activities.top(note, "sent"))
            assertEquals("org.example.notes.List of /data/app/notes-1", activities.root(list, note, "sent"))
            activities.retain(setOf(list))
        }
        // Another app's activity on top, such as a photo picker, changes nothing.
        assertEquals("org.example.notes.List of /data/app/notes-1", activities.root(list, picker, "sent"))
        assertEquals(listOf(list), asked)
    }

    @Test
    fun fr4_an_app_updated_under_a_running_task_is_read_as_it_is_now() {
        activities.root(list, note, "sent")
        installed["org.example.notes"] = "/data/app/notes-2"
        assertEquals("org.example.notes.List of /data/app/notes-2", activities.root(list, note, "sent"))
        assertEquals(listOf(list, list), asked)
    }

    @Test
    fun fr4_an_alias_is_read_by_its_own_name_and_not_as_the_activity_it_starts() {
        val alias = ActivityName("org.example.notes", "org.example.notes.Launcher")
        assertEquals("org.example.notes.Launcher of /data/app/notes-1", activities.root(alias, list, "sent"))
        // The framework sends the alias's own entry for an activity that was started through it.
        assertEquals("sent", activities.root(alias, alias, "sent"))
    }

    @Test
    fun fr4_a_framework_that_sends_no_entry_has_the_package_manager_asked() {
        assertEquals("org.example.notes.List of /data/app/notes-1", activities.top(list, null))
        assertEquals("org.example.notes.List of /data/app/notes-1", activities.root(list, null, null))
        assertNull(activities.top(null, null))
        assertNull(activities.root(null, null, null))
    }

    @Test
    fun fr4_an_activity_in_no_task_any_more_is_forgotten() {
        activities.root(list, note, "sent")
        activities.retain(emptySet())
        activities.root(list, note, "sent")
        assertEquals(listOf(list, list), asked)
    }

    @Test
    fun fr4_an_app_that_is_gone_is_not_answered_from_what_was_kept() {
        activities.root(list, note, "sent")
        installed.remove("org.example.notes")
        assertNull(activities.root(list, note, "sent"))
    }
}
