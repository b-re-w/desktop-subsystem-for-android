package io.github.thisisthepy.dsa.agent.channel

import java.util.concurrent.ArrayBlockingQueue
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean

/**
 * Sends frames from any thread: on the agent's thread ([onAgentThread]) at once, from another
 * by [post]ing the work to it and waiting at most [waitMillis] for it to be taken up.
 */
class AnyThreadSend(
    private val onAgentThread: () -> Boolean,
    private val post: (() -> Unit) -> Unit,
    private val sendNow: (ByteArray) -> Boolean,
    private val waitMillis: Long,
) {
    /**
     * Sends [frame]. False when it did not go, and then it never goes: a caller that was told
     * so has given its request up, and the host must not act on it afterwards.
     */
    fun send(frame: ByteArray): Boolean {
        if (onAgentThread()) return sendNow(frame)
        val taken = AtomicBoolean(false)
        val sent = ArrayBlockingQueue<Boolean>(1)
        post { if (taken.compareAndSet(false, true)) sent.offer(sendNow(frame)) }
        try {
            sent.poll(waitMillis, TimeUnit.MILLISECONDS)?.let { return it }
        } catch (e: InterruptedException) {
            Thread.currentThread().interrupt()
        }
        // The agent's thread has not come to it: taken back. Otherwise it is going out now.
        return !taken.compareAndSet(false, true)
    }
}
