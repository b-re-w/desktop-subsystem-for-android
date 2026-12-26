package io.github.thisisthepy.dsa.agent.platform

import android.content.Context
import android.provider.Settings
import io.github.thisisthepy.dsa.agent.settings.AdbSettingPort

/**
 * Android's adb setting (`Settings.Global.ADB_ENABLED`), which the framework's adb service
 * watches. The agent may write it because it holds WRITE_SECURE_SETTINGS as a platform app.
 */
class AndroidAdbSetting(private val context: Context) : AdbSettingPort {
    override fun setAdbEnabled(on: Boolean) {
        Settings.Global.putInt(context.contentResolver, Settings.Global.ADB_ENABLED, if (on) 1 else 0)
    }
}
