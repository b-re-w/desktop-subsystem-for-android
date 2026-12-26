package io.github.thisisthepy.dsa.agent.tasks

/** An activity by its package and class, as a component name gives it. */
data class ActivityName(val packageName: String, val className: String)

/**
 * The manifest entries ([entry]) of the running tasks' activities, with as few questions to the
 * package manager as they take.
 *
 * The tasks are read again on every change to any of them, and once a frame while a window
 * is resized, on the thread the window's next size waits on. Each question to the package manager
 * is a binder call to the system server, which answers slowly just when an app has opened: the
 * more questions a read asks, the longer the user's first drag of the new window waits.
 *
 * The framework sends the top activity's entry with the task, so that one is never asked for.
 * The root activity's is asked for once and kept for the installed copy it was read from: the path
 * of an app's APK changes when the app is updated, and the entry is read again then.
 *
 * Not thread safe: the caller reads the tasks one read at a time.
 */
class TaskActivities<A : Any>(
    /** Asks the package manager for an activity's entry; null when it does not know it. */
    private val entry: (ActivityName) -> A?,
    /** The installed copy of a package (its APK's path); null when it is not known. */
    private val installedCopy: (String) -> String?,
) {
    private class Kept<A>(val copy: String, val entry: A)

    private val roots = HashMap<ActivityName, Kept<A>>()

    /** The entry of the top activity [name]: the one [sent] with the task, else the package manager's. */
    fun top(name: ActivityName?, sent: A?): A? = sent ?: name?.let(entry)

    /**
     * The entry of the root activity [name]. It is the top one's, which the framework [sent],
     * when that is the entry of the same name ([sentName]): an alias and the activity it starts
     * are two entries, each with a label of its own.
     */
    fun root(name: ActivityName?, sentName: ActivityName?, sent: A?): A? {
        if (name == null) return null
        if (sent != null && sentName == name) return sent
        val copy = installedCopy(name.packageName) ?: return entry(name)
        roots[name]?.takeIf { it.copy == copy }?.let { return it.entry }
        val read = entry(name)
        if (read == null) roots.remove(name) else roots[name] = Kept(copy, read)
        return read
    }

    /** Forgets the root activities that are in no task any more. */
    fun retain(names: Set<ActivityName>) {
        roots.keys.retainAll(names)
    }
}
