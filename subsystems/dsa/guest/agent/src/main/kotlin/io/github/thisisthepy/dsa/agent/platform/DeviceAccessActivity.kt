package io.github.thisisthepy.dsa.agent.platform

import android.app.Activity
import android.os.Bundle

/**
 * Where Android sends the question whether an app may use a device on USB or a serial port, in place of
 * SystemUI's dialogs, which the guest has not (the framework overlay names it in
 * config_usbPermissionActivity and config_portAccessDialogComponent). It shows nothing: it hands the
 * question to the agent, which has the host ask it, and finishes at once, before a window is drawn.
 * Only the system starts it.
 */
class DeviceAccessActivity : Activity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        val agent = AgentApplication.agent
        val request = AndroidDeviceRequest.of(applicationContext, intent)
        when {
            request == null -> AndroidLog.warn("Android asked about a device without saying which or for whom")
            agent == null -> {
                AndroidLog.warn("${request.packageName} asked for a device before the agent started; it may not use it")
                request.answer(allowed = false, keep = false)
            }
            else -> agent.deviceRequested(request)
        }
        finish()
    }
}
