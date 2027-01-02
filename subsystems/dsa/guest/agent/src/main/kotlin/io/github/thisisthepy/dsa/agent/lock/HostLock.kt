package io.github.thisisthepy.dsa.agent.lock

import io.github.thisisthepy.dsa.agent.Log
import io.github.thisisthepy.dsa.agent.channel.HostCalls
import io.github.thisisthepy.dsx.control.v1.Envelope
import io.github.thisisthepy.dsa.control.v1.HostLockRequest
import io.github.thisisthepy.dsa.control.v1.UserAuthKind
import io.github.thisisthepy.dsa.control.v1.UserAuthRequest
import io.github.thisisthepy.dsx.control.v1.SystemMessage

/**
 * Android's lock settings of user 0, as the agent uses them. A credential is the host's
 * random bytes; Android takes it as a password ([passwordOf]).
 */
interface LockCalls {
    /** Whether user 0 has a lock credential. */
    fun hasLock(): Boolean

    /** Sets [credential] as user 0's lock where it has none. True when Android took it. */
    fun set(credential: ByteArray): Boolean

    /** Removes user 0's lock, which [credential] opens. True when Android removed it. */
    fun clear(credential: ByteArray): Boolean

    /**
     * Checks [credential] against user 0's lock. When it is right, Android unlocks the user's
     * credential encrypted storage, as after a lock screen. True when it was right.
     */
    fun unlock(credential: ByteArray): Boolean

    /**
     * Checks [credential] and returns the Gatekeeper token that proves it for [operationId],
     * which Android's Keystore takes for keys bound to the user's authentication; null when
     * the credential was not right.
     */
    fun attest(credential: ByteArray, operationId: Long): ByteArray?

    /**
     * Gives user 0 the guest fingerprint sensor's one finger, proven with [credential], where
     * the sensor has none: the sensor's finger is the host's owner check, so an app's biometric
     * prompt reaches the host. True when the user has the finger now, or the guest has no
     * fingerprint sensor.
     */
    fun enrollFinger(credential: ByteArray): Boolean

    companion object {
        /** A framework the agent cannot reach: no lock, and nothing changes. */
        val NONE = object : LockCalls {
            override fun hasLock() = false
            override fun set(credential: ByteArray) = false
            override fun clear(credential: ByteArray) = false
            override fun unlock(credential: ByteArray) = false
            override fun attest(credential: ByteArray, operationId: Long): ByteArray? = null
            override fun enrollFinger(credential: ByteArray) = false
        }

        /** The password Android's lock is set with: the credential's bytes in hex. */
        fun passwordOf(credential: ByteArray): String =
            credential.joinToString("") { "%02x".format(it.toInt() and 0xff) }
    }
}

/** What the host said of the account's lock. */
class HostLockState(val secured: Boolean, val credential: ByteArray, val message: String)

/** What [HostLock.apply] did. */
enum class LockOutcome {
    /** Neither the host nor Android has a lock. */
    NONE,

    /** The host has a lock, and Android's was set with the host's credential. */
    SET,

    /** Android's lock was opened with the host's credential, so its storage is unlocked. */
    UNLOCKED,

    /** The host has no lock any more, and the lock DSA set was removed. */
    CLEARED,

    /** Android has a lock the host's credential does not open: one set inside Android. */
    NOT_OURS,

    /** The host gave no credential, or did not answer. */
    NO_CREDENTIAL,

    /** Android refused to set or remove the lock. */
    FAILED,
}

/**
 * Android's lock is the host's sign-in: the agent sets it, opens it at each boot, and removes
 * it, with the credential only the host keeps, and confirms the user for apps through the
 * host's own check.
 *
 * At each connection the agent asks the host ([HostLockRequest]) and [apply]s the answer when
 * it comes, however late. A question that got no answer, or one Android could not follow, is
 * asked again when Android has finished booting ([booted]) and when an app does not start
 * ([appDidNotStart]), since nearly every app is missing while the storage is locked:
 * - the host has a lock and Android none: Android's lock is set with the host's credential,
 *   so apps that need a secured device see one;
 * - Android has a lock: it is opened with the credential, which unlocks the user's credential
 *   encrypted storage without any screen in the guest, and is removed when the host has no
 *   lock any more;
 * - a lock the credential does not open was set inside Android before its lock became the
 *   host's. It is left as it is: resetting Android's data, or installing again, is the way
 *   back, and the log says so.
 *
 * An app that asks Android to confirm the user ([confirm]) is answered by the host's owner
 * check. For the device credential, once that passed, the agent checks the host's credential
 * with Android, which gives the Gatekeeper token Android's Keystore needs for keys bound to the
 * user's authentication. For a biometric, the host tells the guest's fingerprint HAL as well,
 * which answers the authentication BiometricService runs with a token of its own. The
 * credential is asked of the host each time and never kept by the agent.
 */
class HostLock(
    private val calls: HostCalls,
    private val lock: LockCalls,
    private val log: Log,
    private val waitMillis: Long = LOCK_WAIT_MILLIS,
    private val confirmWaitMillis: Long = CONFIRM_WAIT_MILLIS,
    /**
     * Runs [work] off the agent's thread, which the answer comes on: opening the storage takes
     * Android seconds, and every request from the host waits for that thread.
     */
    private val background: (() -> Unit) -> Unit = { work ->
        Thread(work, "dsa-host-lock").apply { isDaemon = true }.start()
    },
) {
    /** The connection the question was last asked for: an earlier one's answer is not followed. */
    @Volatile
    private var connection = 0

    /** What following the host's answer came to on this connection; null until one was followed. */
    @Volatile
    var outcome: LockOutcome? = null
        private set

    /** Held while an answer is followed, so that two never change Android's lock at once. */
    private val following = Any()

    private fun question(id: Long): Envelope =
        Envelope.newBuilder().setSystem(SystemMessage.newBuilder().setHostLockRequest(HostLockRequest.newBuilder().setRequestId(id))).build()

    private fun stateOf(envelope: Envelope): HostLockState? =
        envelope.takeIf { it.system.hasHostLock() }?.system?.hostLock
            ?.let { HostLockState(it.secured, it.credential.toByteArray(), it.message) }

    /** The host's answer now; null when it did not answer. Blocks. */
    fun ask(): HostLockState? {
        val id = calls.nextId()
        return calls.call(id, question(id), waitMillis)?.let(::stateOf)
    }

    /** The host connected: asks it, and makes Android's lock follow its answer when it comes. */
    fun follow() {
        // No framework to set a lock in (a test's agent): nothing to ask the host either.
        if (lock === LockCalls.NONE) return
        connection++
        outcome = null
        request()
    }

    /** Android has finished booting: asks again unless its lock follows the host's already. */
    fun booted() = askAgain("Android has finished booting", BOOT_AGAIN)

    /**
     * An app the user opened did not start: asks again when the storage may be locked for want
     * of the host's answer.
     */
    fun appDidNotStart() = askAgain("an app did not start", APP_AGAIN)

    private fun askAgain(why: String, unless: Set<LockOutcome>) {
        // Not connected yet: the connection asks.
        if (connection == 0 || outcome in unless) return
        log.info("$why, and Android's lock does not follow the PC's sign-in yet; asking the host again")
        request()
    }

    private fun request() {
        val asked = connection
        val id = calls.nextId()
        val sent = calls.ask(id, question(id)) { envelope ->
            stateOf(envelope)?.let { state -> background { followAnswer(asked, state) } }
        }
        if (!sent) log.warn("the host could not be asked whether it has a sign-in lock; Android's lock stays as it is until it is asked again")
    }

    private fun followAnswer(asked: Int, state: HostLockState) {
        synchronized(following) {
            // The host that said so is gone, or an answer to another question came first.
            if (asked != connection || outcome in FOLLOWED) {
                state.credential.fill(0)
                return
            }
            val now = apply(state)
            if (asked == connection) outcome = now
        }
    }

    /** Makes Android's lock follow [state]. */
    fun apply(state: HostLockState): LockOutcome {
        val credential = state.credential
        if (credential.isEmpty()) {
            log.warn("the host gave no lock credential: ${state.message.ifEmpty { "no reason given" }}")
            return LockOutcome.NO_CREDENTIAL
        }
        val outcome = try {
            val followed = if (lock.hasLock()) {
                when {
                    !lock.unlock(credential) -> {
                        log.warn(
                            "Android has a screen lock that was set inside Android, which the PC's sign-in does " +
                                "not open, so Android's storage stays locked; reset Android's data (dsa reset-data) " +
                                "or install again to make the PC's sign-in its lock",
                        )
                        LockOutcome.NOT_OURS
                    }
                    state.secured -> LockOutcome.UNLOCKED
                    lock.clear(credential) -> LockOutcome.CLEARED
                    else -> LockOutcome.FAILED
                }
            } else if (state.secured) {
                if (lock.set(credential)) LockOutcome.SET else LockOutcome.FAILED
            } else {
                LockOutcome.NONE
            }
            // A secured Android has the fingerprint sensor's finger too; removing the lock
            // removes it with the rest of the user's biometrics.
            if ((followed == LockOutcome.SET || followed == LockOutcome.UNLOCKED) && !lock.enrollFinger(credential)) {
                log.warn("the guest's fingerprint sensor has no finger for the PC's sign-in; biometric prompts cannot reach the host")
            }
            followed
        } finally {
            credential.fill(0)
        }
        log.info("Android's lock follows the PC's sign-in: ${outcome.name.lowercase()}")
        return outcome
    }

    /** What an app asked Android to confirm. */
    class Confirmation(
        val packageName: String,
        val uid: Int,
        val title: String,
        val description: String,
        val operationId: Long,
        val biometric: Boolean,
    )

    /** How a confirmation ended. */
    sealed class Confirmed {
        /** The user confirmed: [token] is the Gatekeeper token for the app's operation. */
        class Yes(val token: ByteArray) : Confirmed()

        /**
         * The user confirmed a biometric: the host told the guest's fingerprint sensor, whose
         * HAL answers BiometricService with its token.
         */
        object Touched : Confirmed()

        /** The user did not confirm, or it could not be checked; [reason] says why. */
        class No(val reason: String) : Confirmed()
    }

    /** Asks the host's owner check for [request], and proves it to Android when it passed. Blocks. */
    fun confirm(request: Confirmation): Confirmed {
        val id = calls.nextId()
        val message = UserAuthRequest.newBuilder()
            .setRequestId(id)
            .setPackage(request.packageName)
            .setUid(request.uid)
            .setTitle(request.title)
            .setDescription(request.description)
            .setKind(if (request.biometric) UserAuthKind.USER_AUTH_KIND_BIOMETRIC else UserAuthKind.USER_AUTH_KIND_CREDENTIAL)
        val answer = calls.call(id, Envelope.newBuilder().setSystem(SystemMessage.newBuilder().setUserAuthRequest(message)).build(), confirmWaitMillis)
            ?.takeIf { it.system.hasUserAuthResult() }?.system?.userAuthResult
            ?: return Confirmed.No("this computer did not answer")
        if (!answer.approved) return Confirmed.No(answer.reason.ifEmpty { "the check was not passed" })
        if (request.biometric) return Confirmed.Touched
        val state = ask() ?: return Confirmed.No("this computer did not give Android's lock credential")
        val credential = state.credential
        if (credential.isEmpty()) return Confirmed.No(state.message.ifEmpty { "this computer has no lock credential" })
        return try {
            lock.attest(credential, request.operationId)?.let { Confirmed.Yes(it) }
                ?: Confirmed.No("Android's lock is not the PC's sign-in")
        } finally {
            credential.fill(0)
        }
    }

    companion object {
        /** Android's lock is as the host's sign-in is: there is nothing to ask again. */
        private val FOLLOWED =
            setOf(LockOutcome.NONE, LockOutcome.SET, LockOutcome.UNLOCKED, LockOutcome.CLEARED)

        /** With these the end of the boot asks nothing; a refusal may have come of the boot itself. */
        private val BOOT_AGAIN = FOLLOWED

        /**
         * With these an app that does not start asks nothing. A lock set inside Android refuses
         * the host's credential every time, and each wrong one makes Android's checks slower.
         */
        private val APP_AGAIN = FOLLOWED + LockOutcome.NOT_OURS

        /** How long the host has to say how the lock is set, when a user's check waits for it. */
        const val LOCK_WAIT_MILLIS = 10_000L

        /**
         * How long the host's check has: longer than its prompt's longest time (a screen
         * reader's), so the host's own timeout ends it first.
         */
        const val CONFIRM_WAIT_MILLIS = 330_000L
    }
}
