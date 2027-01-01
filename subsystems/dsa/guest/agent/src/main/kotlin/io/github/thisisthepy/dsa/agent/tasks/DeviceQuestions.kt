package io.github.thisisthepy.dsa.agent.tasks

import io.github.thisisthepy.dsa.agent.Log

/**
 * An app's request to use a device on USB or a serial port, which Android puts to the user
 * (UsbManager.requestPermission, SerialManager).
 */
interface DeviceRequest {
    /** The app that asks, and its own name, for the question. */
    val packageName: String
    val appLabel: String

    /** The task whose window the question is about, or 0 for an app that has none. */
    val taskId: Int

    /** What the device calls itself. */
    val deviceName: String

    /** Whether the device could record sound though the app may not, which the question then says. */
    val recordsSound: Boolean

    /** Whether Android can keep the answer for this app and this device. */
    val canKeep: Boolean

    /** Tells Android, and so the app, the answer. Called once. */
    fun answer(allowed: Boolean, keep: Boolean)

    /**
     * Has [gone] called, on any thread, when the app has ended or the device was taken out, until the answer.
     */
    fun follow(gone: () -> Unit)
}

/** Where the questions are put to the user: the host, which has a window for them. */
interface DeviceAsker {
    /** Asks about [request]. False when it could not be asked. */
    fun ask(id: Int, request: DeviceRequest): Boolean

    /** The question is to be shown no more. */
    fun withdraw(id: Int)
}

/**
 * The questions about devices that wait for the user.
 *
 * Android has SystemUI ask them, which the guest has not. Each goes to the host, which asks over the
 * app's window. Nothing but the user's yes is a yes: a no, a closed window, a host that cannot be reached
 * or is lost, an app that has ended and a device that was taken out all answer the app with no, so
 * it never waits for nothing. There is no limit to how long the user may take, and nothing runs meanwhile.
 *
 * Not thread safe: the agent calls it from one thread.
 */
class DeviceQuestions(
    private val asker: DeviceAsker,
    private val log: Log,
    /** Runs work on the agent's thread. */
    private val post: (() -> Unit) -> Unit,
) {
    private val waiting = linkedMapOf<Int, DeviceRequest>()
    private var lastId = 0

    fun requested(request: DeviceRequest) {
        lastId = if (lastId == Int.MAX_VALUE) 1 else lastId + 1
        val id = lastId
        waiting[id] = request
        try {
            request.follow { post { withdrawn(id, "the app or the device is gone") } }
        } catch (e: Exception) {
            // The question is asked all the same: only its early end is not heard of.
            log.warn("the end of ${request.packageName} or of its device cannot be followed", e)
        }
        if (!asker.ask(id, request)) end(id, "the host could not be asked")
    }

    /** The user's answer to question [id]. */
    fun answered(id: Int, allowed: Boolean, keep: Boolean) {
        val request = waiting.remove(id)
        if (request == null) {
            log.warn("the host answered device question $id, which is not waiting")
            return
        }
        tell(request, allowed, keep && request.canKeep)
    }

    /** The tasks there are now, [there]. An app whose task is gone has no window left to be asked over. */
    fun tasks(there: Set<Int>) {
        val closed = waiting.filterValues { it.taskId != 0 && it.taskId !in there }.keys.toList()
        for (id in closed) withdrawn(id, "its window is gone")
    }

    /** The connection to the host that was asked is lost. */
    fun disconnected() {
        for (id in waiting.keys.toList()) end(id, "the host is gone")
    }

    /** How many questions wait for an answer. */
    val pending: Int get() = waiting.size

    private fun withdrawn(id: Int, why: String) {
        if (end(id, why)) asker.withdraw(id)
    }

    private fun end(id: Int, why: String): Boolean {
        val request = waiting.remove(id) ?: return false
        log.info("${request.packageName} may not use ${request.deviceName}: $why")
        tell(request, allowed = false, keep = false)
        return true
    }

    private fun tell(request: DeviceRequest, allowed: Boolean, keep: Boolean) {
        try {
            request.answer(allowed, keep)
        } catch (e: Exception) {
            log.warn("Android did not take the answer to ${request.packageName} about ${request.deviceName}", e)
        }
    }
}
