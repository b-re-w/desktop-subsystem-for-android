package io.github.thisisthepy.dsa.agent.platform

import android.content.Context
import io.github.thisisthepy.dsa.agent.Log
import io.github.thisisthepy.dsa.agent.lock.LockCalls

/**
 * User 0's lock, through the framework's LockPatternUtils, which calls LockSettingsService.
 * The agent holds ACCESS_KEYGUARD_SECURE_STORAGE, a permission of the platform's signature,
 * and is the only caller the image's LockSettingsService lets change the lock.
 *
 * LockPatternUtils and LockscreenCredential are not in the SDK, so they are reached by
 * reflection, which a platform app may do; their methods used here are the same in Android 16
 * and 17. Checking the right credential is what unlocks the user's credential encrypted
 * storage (LockSettingsService unlocks the user once a credential matched).
 */
class AndroidLockSettings(context: Context, private val log: Log) : LockCalls {
    private val utils: Any? = try {
        Class.forName(UTILS).getConstructor(Context::class.java).newInstance(context)
    } catch (e: ReflectiveOperationException) {
        log.warn("this framework has no lock settings the agent can use; Android's lock is left as it is", e)
        null
    }
    private val credentialType: Class<*>? = try {
        Class.forName(CREDENTIAL)
    } catch (e: ClassNotFoundException) {
        null
    }

    private fun password(credential: ByteArray): Any =
        credentialType!!.getMethod("createPassword", CharSequence::class.java)
            .invoke(null, LockCalls.passwordOf(credential))!!

    private fun none(): Any = credentialType!!.getMethod("createNone").invoke(null)!!

    private fun <T> calling(what: String, fallback: T, call: (Any) -> T): T {
        val utils = utils ?: return fallback
        if (credentialType == null) return fallback
        return try {
            call(utils)
        } catch (e: ReflectiveOperationException) {
            log.warn("could not $what", (e as? java.lang.reflect.InvocationTargetException)?.targetException ?: e)
            fallback
        } catch (e: RuntimeException) {
            log.warn("could not $what", e)
            fallback
        }
    }

    override fun hasLock(): Boolean = calling("read Android's lock", false) { utils ->
        utils.javaClass.getMethod("isSecure", Int::class.javaPrimitiveType).invoke(utils, USER) as Boolean
    }

    override fun set(credential: ByteArray): Boolean = calling("set Android's lock", false) { utils ->
        setLock(utils, password(credential), none())
    }

    override fun clear(credential: ByteArray): Boolean = calling("remove Android's lock", false) { utils ->
        setLock(utils, none(), password(credential))
    }

    private fun setLock(utils: Any, new: Any, saved: Any): Boolean =
        utils.javaClass.getMethod("setLockCredential", credentialType, credentialType, Int::class.javaPrimitiveType)
            .invoke(utils, new, saved, USER) as Boolean

    private fun verify(utils: Any, credential: ByteArray, flags: Int): Any? =
        utils.javaClass.getMethod("verifyCredential", credentialType, Int::class.javaPrimitiveType, Int::class.javaPrimitiveType)
            .invoke(utils, password(credential), USER, flags)

    private fun matched(response: Any?): Boolean =
        response != null && response.javaClass.getMethod("isMatched").invoke(response) as Boolean

    override fun unlock(credential: ByteArray): Boolean = calling("open Android's lock", false) { utils ->
        matched(verify(utils, credential, 0))
    }

    override fun attest(credential: ByteArray, operationId: Long): ByteArray? =
        calling("prove the user's check to Android", null) { utils ->
            val response = verify(utils, credential, VERIFY_FLAG_REQUEST_GK_PW_HANDLE)
            if (!matched(response)) return@calling null
            val handle = response!!.javaClass.getMethod("getGatekeeperPasswordHandle").invoke(response) as Long
            try {
                val token = utils.javaClass.getMethod(
                    "verifyGatekeeperPasswordHandle",
                    Long::class.javaPrimitiveType,
                    Long::class.javaPrimitiveType,
                    Int::class.javaPrimitiveType,
                ).invoke(utils, handle, operationId, USER)
                if (!matched(token)) {
                    null
                } else {
                    token!!.javaClass.getMethod("getGatekeeperHAT").invoke(token) as ByteArray?
                }
            } finally {
                utils.javaClass.getMethod("removeGatekeeperPasswordHandle", Long::class.javaPrimitiveType)
                    .invoke(utils, handle)
            }
        }

    private companion object {
        const val UTILS = "com.android.internal.widget.LockPatternUtils"
        const val CREDENTIAL = "com.android.internal.widget.LockscreenCredential"

        /** LockPatternUtils.VERIFY_FLAG_REQUEST_GK_PW_HANDLE. */
        const val VERIFY_FLAG_REQUEST_GK_PW_HANDLE = 1 shl 0
        const val USER = 0
    }
}
