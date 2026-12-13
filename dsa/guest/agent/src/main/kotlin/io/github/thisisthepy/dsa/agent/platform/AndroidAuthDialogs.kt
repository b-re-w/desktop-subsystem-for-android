package io.github.thisisthepy.dsa.agent.platform

import android.content.Context
import android.os.IBinder
import io.github.thisisthepy.dsa.agent.Log
import io.github.thisisthepy.dsa.agent.lock.HostLock

/**
 * One showAuthenticationDialog call of BiometricService: what the app's prompt says, the
 * app, the operation its token is for, and BiometricService's receiver of the answer.
 */
class AuthDialogRequest(
    val requestId: Long,
    val packageName: String,
    val userId: Int,
    val operationId: Long,
    val title: String,
    val description: String,
    val credentialAllowed: Boolean,
    val sensorIds: IntArray,
    val receiver: IBinder,
)

/** Where the status bar hands the authentication dialog's calls. */
interface AuthDialogCalls {
    fun show(request: AuthDialogRequest)

    fun hide(requestId: Long)
}

/**
 * The dialog SystemUI shows a phone for BiometricPrompt, the device credential and
 * KeyguardManager's confirm credential, which the guest has no SystemUI to show: the host's
 * own check (Windows Hello, Touch ID or the login password, polkit) stands in for it.
 *
 * BiometricService calls the status bar's showAuthenticationDialog and waits for its
 * receiver's onDialogDismissed. Each call is asked of the host on a thread of its own, and
 * answered with DISMISSED_REASON_CREDENTIAL_CONFIRMED and the Gatekeeper token of the app's
 * operation once the host's check passed, which BiometricService hands to Keystore before it
 * tells the app it succeeded; otherwise with DISMISSED_REASON_USER_CANCEL. A dialog
 * BiometricService took back (hideAuthenticationDialog) gets no answer: the session it
 * belonged to has ended.
 */
class AndroidAuthDialogs(
    private val context: Context,
    private val log: Log,
    private val lock: () -> HostLock?,
) : AuthDialogCalls {
    private val hidden = java.util.Collections.newSetFromMap(java.util.concurrent.ConcurrentHashMap<Long, Boolean>())

    override fun show(request: AuthDialogRequest) {
        Thread({ answer(request) }, "dsa-user-check").start()
    }

    override fun hide(requestId: Long) {
        hidden += requestId
    }

    private fun answer(request: AuthDialogRequest) {
        val host = lock()
        val uid = try {
            context.packageManager.getPackageUid(request.packageName, 0)
        } catch (e: Exception) {
            0
        }
        val confirmed = host?.confirm(
            HostLock.Confirmation(
                packageName = request.packageName,
                uid = uid,
                title = request.title,
                description = request.description,
                operationId = request.operationId,
                biometric = !request.credentialAllowed,
            ),
        ) ?: HostLock.Confirmed.No("the agent is not connected to the host")
        if (hidden.remove(request.requestId)) return
        val (reason, token) = when (confirmed) {
            is HostLock.Confirmed.Yes -> reason("DISMISSED_REASON_CREDENTIAL_CONFIRMED", CREDENTIAL_CONFIRMED) to confirmed.token
            is HostLock.Confirmed.No -> {
                log.info("${request.packageName}'s check of the user ended without it: ${confirmed.reason}")
                reason("DISMISSED_REASON_USER_CANCEL", USER_CANCEL) to null
            }
        }
        try {
            val receiver = Class.forName("$RECEIVER\$Stub")
                .getMethod("asInterface", IBinder::class.java)
                .invoke(null, request.receiver)
            Class.forName(RECEIVER)
                .getMethod("onDialogDismissed", Int::class.javaPrimitiveType, ByteArray::class.java)
                .invoke(receiver, reason, token)
        } catch (e: ReflectiveOperationException) {
            log.warn("could not tell Android how ${request.packageName}'s check of the user ended", e)
        } finally {
            token?.fill(0)
        }
    }

    /** BiometricPrompt's hidden dismissal reason [name], as this framework numbers it. */
    private fun reason(name: String, fallback: Int): Int = try {
        android.hardware.biometrics.BiometricPrompt::class.java.getField(name).getInt(null)
    } catch (e: ReflectiveOperationException) {
        fallback
    }

    private companion object {
        const val RECEIVER = "android.hardware.biometrics.IBiometricSysuiReceiver"
        const val USER_CANCEL = 3
        const val CREDENTIAL_CONFIRMED = 7
    }
}
