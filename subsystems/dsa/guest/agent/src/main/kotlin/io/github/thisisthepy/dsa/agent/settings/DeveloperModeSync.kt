package io.github.thisisthepy.dsa.agent.settings

import io.github.thisisthepy.dsa.agent.Log
import io.github.thisisthepy.dsx.control.v1.Envelope

/**
 * Android's own adb setting. The platform's is
 * [io.github.thisisthepy.dsa.agent.platform.AndroidAdbSetting]; a test's records the calls.
 */
fun interface AdbSettingPort {
    fun setAdbEnabled(on: Boolean)

    companion object {
        val NONE = AdbSettingPort { }
    }
}

/**
 * Makes Android's adb setting the user's developer mode, as the host says it. init has already
 * started or stopped adbd when the agent hears of it; the setting has the framework agree, which
 * starts and stops adbd by it too, and tells apps whether adb is on. The framework turns the
 * setting off at each boot, so a boot the host says nothing to has it off.
 */
class DeveloperModeSync(
    private val port: AdbSettingPort,
    private val log: Log,
) {
    /** Takes the host's DeveloperMode. False for any other frame. */
    fun handle(envelope: Envelope): Boolean {
        if (!envelope.system.hasDeveloperMode()) return false
        val on = envelope.system.developerMode.on
        try {
            port.setAdbEnabled(on)
            log.info("Android's adb setting is ${if (on) "on" else "off"}, as developer mode is")
        } catch (e: Exception) {
            log.warn("could not set Android's adb setting for developer mode", e)
        }
        return true
    }
}
