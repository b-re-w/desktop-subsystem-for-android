package io.github.thisisthepy.dsa.agent.tasks

import io.github.thisisthepy.dsa.agent.overlays.GuestWindow
import io.github.thisisthepy.dsa.control.v1.Envelope
import io.github.thisisthepy.dsa.control.v1.TaskSecure

/**
 * Tells the host which tasks show a secure screen: a window of the task's app on screen, over
 * the task, that has FLAG_SECURE (a payment or a password screen).
 *
 * A picture an AI agent takes of an app is read from the task's buffer on the host, which knows
 * nothing of the app's windows. The guest's own rule is that a secure window never shows in a
 * screenshot, so the host gives a black picture for a task while this says it is secure. The
 * window itself still shows the screen to the owner.
 *
 * The answer follows SurfaceFlinger's list of windows, which comes on every change of a
 * window's flags, and the tasks the host was told about, so nothing is asked of Android here.
 * Only a change is sent; a frame that could not be sent is not recorded, so the next update
 * tries again. After the control channel connects again, [resend] has every secure task told
 * once more.
 */
class SecureTasks(private val send: (ByteArray) -> Boolean) {
    private val told = HashSet<Int>()

    /** The tasks the host was last told are secure. */
    val secure: Set<Int> get() = told.toSet()

    /**
     * Takes the display's [windows] and the [tasks] the host was told about (each task's
     * package and bounds), and tells the host of each task whose secure state changed.
     */
    fun update(windows: List<GuestWindow>, tasks: Map<Int, Pair<String, TaskBounds>>) {
        val now = secureTasks(windows, tasks)
        for (taskId in told.toList()) {
            if (taskId !in now && (taskId !in tasks || send(message(taskId, false)))) told.remove(taskId)
        }
        for (taskId in now) {
            if (taskId !in told && send(message(taskId, true))) told.add(taskId)
        }
    }

    /** The control channel connected again: the next [update] tells every secure task. */
    fun resend() {
        told.clear()
    }

    companion object {
        /** WindowManager.LayoutParams.FLAG_SECURE. */
        const val FLAG_SECURE = 0x2000

        /**
         * The tasks a visible secure window covers: a window of the task's own app whose
         * surface overlaps the task's bounds.
         */
        fun secureTasks(windows: List<GuestWindow>, tasks: Map<Int, Pair<String, TaskBounds>>): Set<Int> {
            val out = HashSet<Int>()
            for (window in windows) {
                if (!window.visible || !window.secure || window.packageName.isEmpty()) continue
                for ((taskId, task) in tasks) {
                    val (packageName, bounds) = task
                    if (packageName == window.packageName && overlaps(window.surface, bounds)) out.add(taskId)
                }
            }
            return out
        }

        private fun overlaps(a: TaskBounds, b: TaskBounds): Boolean =
            !a.isEmpty() && !b.isEmpty() && a.left < b.right && b.left < a.right && a.top < b.bottom && b.top < a.bottom

        fun message(taskId: Int, secure: Boolean): ByteArray =
            Envelope.newBuilder()
                .setTaskSecure(TaskSecure.newBuilder().setTaskId(taskId).setSecure(secure))
                .build()
                .toByteArray()
    }
}
