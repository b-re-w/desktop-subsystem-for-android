package io.github.thisisthepy.dsa.agent.memory

/** The memory trims the framework sends an app that goes to the background. */
enum class TrimLevel {
    /** TRIM_MEMORY_UI_HIDDEN: the app's UI is not seen. */
    HIDDEN,

    /** TRIM_MEMORY_BACKGROUND: the app has been in the background for a while. */
    BACKGROUND,
}

/** Has the framework let go of what an app, or the agent itself, holds and can make again. */
fun interface AppMemoryPort {
    /**
     * Sends the main process of [packageName] the trim [level] although Android shows its task
     * ([HiddenApps]). Throws with the reason when it is not sent.
     */
    fun trim(packageName: String, level: TrimLevel)

    /**
     * Lets go of what the agent's own process draws with (its Vulkan device, and what it
     * uploaded to it), if the process is one of [processIds]. It makes them again with the next
     * window it draws.
     */
    fun releaseOwnGraphics(processIds: Set<Int>) = Unit

    companion object {
        val NONE = AppMemoryPort { _, _ -> }
    }
}
