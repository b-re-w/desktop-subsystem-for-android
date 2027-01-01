package io.github.thisisthepy.dsa.agent.channel

import io.github.thisisthepy.dsa.agent.Log
import io.github.thisisthepy.dsx.control.v1.Envelope
import io.github.thisisthepy.dsx.control.v1.SystemMessage
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.LinkedBlockingQueue
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicLong

/**
 * Requests to the host that a framework service makes on its own thread and waits for: the
 * backup transport's uploads and reads, the credential provider's passkey requests, and
 * Android's lock and the checks of the user ([io.github.thisisthepy.dsa.agent.lock.HostLock]). The
 * backup manager and the credential manager call the agent's services on their binder threads
 * and expect an answer from the call, so each request blocks its caller until the host's
 * answer (matched by its request number) comes, or the wait runs out. A request whose answer
 * matters whenever it comes is [ask]ed instead, which holds no thread and has no time limit.
 *
 * The answers come on the agent's thread, through [handle]. A new connection ends every wait:
 * the host that was to answer is gone. [send] may be called on any thread.
 */
class HostCalls(
    private val send: (ByteArray) -> Boolean,
    private val log: Log,
) {
    private val next = AtomicLong(1)

    /** Who hears the answer to each request under way; null says the host went away. */
    private val waiting = ConcurrentHashMap<Long, (Envelope?) -> Unit>()

    /** A request number of its own, unique while the agent runs. */
    fun nextId(): Long = next.getAndIncrement()

    /**
     * Sends [request] and waits at most [timeoutMillis] for the host's answer to request [id].
     * Null when it could not be sent, no answer came in time, or the host went away.
     */
    fun call(id: Long, request: Envelope, timeoutMillis: Long): Envelope? {
        val queue = LinkedBlockingQueue<Any>()
        val waiter: (Envelope?) -> Unit = { queue.offer(it ?: GONE) }
        waiting[id] = waiter
        try {
            if (!send(request.toByteArray())) return null
            val answer = try {
                queue.poll(timeoutMillis, TimeUnit.MILLISECONDS)
            } catch (e: InterruptedException) {
                Thread.currentThread().interrupt()
                null
            }
            return answer as? Envelope
        } finally {
            waiting.remove(id, waiter)
        }
    }

    /**
     * Sends [request] and returns at once. The host's answer to request [id] goes to
     * [answered] on the agent's thread whenever it comes, however late; a host that goes away
     * takes the request with it, and [answered] hears nothing. False when it could not be sent.
     */
    fun ask(id: Long, request: Envelope, answered: (Envelope) -> Unit): Boolean {
        waiting[id] = { envelope -> if (envelope != null) answered(envelope) }
        if (send(request.toByteArray())) return true
        waiting.remove(id)
        return false
    }

    /** Sends a message the host does not answer. */
    fun tell(message: Envelope): Boolean = send(message.toByteArray())

    /** Hands an answer to the request that waits for it. False for any other frame. */
    fun handle(envelope: Envelope): Boolean {
        val id = when (envelope.saidCase) {
            SystemMessage.BodyCase.BACKUP_ANSWER -> envelope.system.backupAnswer.requestId
            SystemMessage.BodyCase.BACKUP_CONTENTS -> envelope.system.backupContents.requestId
            SystemMessage.BodyCase.BACKUP_FETCH_DATA -> envelope.system.backupFetchData.requestId
            SystemMessage.BodyCase.PASSKEY_RESPONSE -> envelope.system.passkeyResponse.requestId
            SystemMessage.BodyCase.HOST_LOCK -> envelope.system.hostLock.requestId
            SystemMessage.BodyCase.USER_AUTH_RESULT -> envelope.system.userAuthResult.requestId
            else -> return false
        }
        val waiter = waiting.remove(id)
        if (waiter == null) {
            log.info("the host answered request $id, which nothing waits for any more")
        } else {
            waiter(envelope)
        }
        return true
    }

    /** A new connection: the host that had the requests under way is gone. */
    fun connected() {
        for (id in waiting.keys.toList()) waiting.remove(id)?.invoke(null)
    }

    /** How many requests wait for an answer; for tests. */
    val pending: Int get() = waiting.size

    private companion object {
        /** Stands for "the host went away" in a request's queue. */
        val GONE = Any()
    }
}
