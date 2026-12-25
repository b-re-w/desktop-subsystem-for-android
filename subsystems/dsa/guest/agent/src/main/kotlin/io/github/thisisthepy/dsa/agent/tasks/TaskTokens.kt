package io.github.thisisthepy.dsa.agent.tasks

/**
 * Each running task's window container token (TaskInfo.token), which a change of a task's window
 * names it by. Every read of the running tasks carries them, so the reader leaves them here and a
 * task's first resize does not read all the tasks once more for its token.
 *
 * Any thread may ask while another reads the tasks.
 */
class TaskTokens {
    @Volatile
    private var tokens: Map<Int, Any> = emptyMap()

    /** The tasks were read: [read] holds the token of each that has one, by task ID. */
    fun read(read: Map<Int, Any>) {
        tokens = read
    }

    /** The token of [taskId]; null for a task the last read did not have. */
    fun of(taskId: Int): Any? = tokens[taskId]
}
