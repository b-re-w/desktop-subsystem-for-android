package io.github.thisisthepy.dsa.agent

/**
 * A scheduler whose thread is made by the first work that is posted to it, for work that many
 * starts of Android never have. A thread that waits for nothing has a stack in the guest and one in
 * the host's process, and what the kernel notes of it. Once made, it stays.
 */
class OnFirstUse(make: () -> Scheduler) : Scheduler {
    private val made = lazy(make)
    private val scheduler by made

    override fun post(work: () -> Unit) = scheduler.post(work)

    override fun postDelayed(delayMillis: Long, work: () -> Unit) = scheduler.postDelayed(delayMillis, work)

    override fun postFirst(work: () -> Unit) = scheduler.postFirst(work)

    override fun postDelayed(delayMillis: Long, token: Any, work: () -> Unit) =
        scheduler.postDelayed(delayMillis, token, work)

    /** One that nothing was posted to has nothing to cancel. */
    override fun cancel(token: Any) {
        if (made.isInitialized()) scheduler.cancel(token)
    }
}
