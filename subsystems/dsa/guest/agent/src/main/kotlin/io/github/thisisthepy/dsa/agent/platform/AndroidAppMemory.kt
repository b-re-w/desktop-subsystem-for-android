package io.github.thisisthepy.dsa.agent.platform

import android.content.ComponentCallbacks2
import android.graphics.HardwareRenderer
import android.os.Process
import io.github.thisisthepy.dsa.agent.memory.AppMemoryPort
import io.github.thisisthepy.dsa.agent.memory.TrimLevel

/**
 * Sends the trims through the activity manager's dsa-hidden-trim shell command, which DSA's
 * framework adds: `cmd activity dsa-hidden-trim <process> <HIDDEN|BACKGROUND>`. It needs the
 * MANAGE_ACTIVITY_TASKS permission the agent holds. An app's main process has its package's name.
 */
class AndroidAppMemory : AppMemoryPort {
    override fun trim(packageName: String, level: TrimLevel) {
        serviceShell(ACTIVITY_SERVICE, HIDDEN_TRIM_COMMAND, packageName, level.name)
    }

    /**
     * Trims the process's renderer as the framework does for an app in the background
     * (HardwareRenderer.trimMemory, not in the SDK), which ends its Vulkan context where a
     * trim for a hidden UI only empties its caches.
     */
    override fun releaseOwnGraphics(processIds: Set<Int>) {
        if (Process.myPid() !in processIds) return
        HardwareRenderer::class.java.getMethod("trimMemory", Int::class.javaPrimitiveType)
            .invoke(null, ComponentCallbacks2.TRIM_MEMORY_BACKGROUND)
    }

    private companion object {
        // Context.ACTIVITY_SERVICE, the activity manager's binder.
        const val ACTIVITY_SERVICE = "activity"
        const val HIDDEN_TRIM_COMMAND = "dsa-hidden-trim"
    }
}
