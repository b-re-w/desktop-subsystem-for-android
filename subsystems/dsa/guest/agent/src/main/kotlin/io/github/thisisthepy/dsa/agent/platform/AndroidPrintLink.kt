package io.github.thisisthepy.dsa.agent.platform

import android.os.Looper
import android.os.MessageQueue
import android.os.ParcelFileDescriptor
import android.system.ErrnoException
import android.system.Os
import android.system.OsConstants
import android.util.Log
import io.github.thisisthepy.dsa.agent.print.DocumentMemory
import io.github.thisisthepy.dsa.agent.print.LinkParts
import java.io.File
import java.io.FileDescriptor
import java.nio.ByteBuffer

/**
 * The memory of one print document made through the host's `print` link, where the guest's
 * kernel is a program of the host (`/dev/host-print`).
 *
 * Each part ([LinkParts.bytes]) is the memory of a connection of its own: the agent opens the
 * link, maps the connection's memory before it sends anything, so the kernel gives the pages to
 * the window manager, and names the document and the part. The app's bytes are read straight into
 * those pages, so the document is written once, into memory the window manager has already, and
 * nothing of it crosses the control channel. A part is made only once the one before is full.
 *
 * Once the app wrote the whole document, [whenFiled] waits for the window manager to have filed
 * every part, through the main looper's file descriptor events, so no thread waits. The
 * connections stay open until the window manager ends one, which it does once its dialog let go of
 * the document, or until the agent [release]s the memory (a newer layout replaced the document, or
 * the job ended); either way every part is unmapped and its connection closed.
 */
class AndroidPrintLink(private val id: Long) : DocumentMemory {
    private class Part(val socket: ParcelFileDescriptor, val address: Long, val length: Long, val room: ByteBuffer)

    private val parts = ArrayList<Part>()
    private var refused = false
    private var closed = false
    private var filed = 0
    private var waiting: ((Boolean) -> Unit)? = null

    @Synchronized
    override fun room(): ByteBuffer? {
        parts.lastOrNull()?.room?.takeIf { it.hasRemaining() }?.let { return it }
        if (refused || closed) return null
        val part = try {
            open(parts.size)
        } catch (e: Exception) {
            refuse("a part of the document could not be made: ${e.message}")
            null
        } ?: run {
            refused = true
            return null
        }
        parts += part
        return part.room
    }

    /** Opens part [index]: a connection, its memory mapped, and the part named on it. */
    private fun open(index: Int): Part? {
        val bytes = LinkParts.bytes(index) ?: return null
        val socket = connect()
        try {
            val address = Os.mmap(0, bytes, OsConstants.PROT_READ or OsConstants.PROT_WRITE, OsConstants.MAP_SHARED, socket.fileDescriptor, 0)
            val whole = try {
                directBuffer(address, bytes.toInt())
            } catch (e: Exception) {
                Os.munmap(address, bytes)
                throw e
            }
            if (index == 0) LinkParts.writeHeader(whole, id, bytes)
            val naming = LinkParts.naming(id, index)
            var written = 0
            while (written < naming.size) written += Os.write(socket.fileDescriptor, naming, written, naming.size - written)
            return Part(socket, address, bytes, LinkParts.room(whole, index))
        } catch (e: Exception) {
            socket.close()
            throw e
        }
    }

    @Synchronized
    override fun copy(size: Long): ByteArray {
        val out = ByteArray(size.coerceAtMost(Int.MAX_VALUE.toLong()).toInt())
        var at = 0
        for (part in parts) {
            if (at == out.size) break
            val written = part.room.duplicate()
            written.flip()
            val take = minOf(written.remaining(), out.size - at)
            written.get(out, at, take)
            at += take
        }
        return out
    }

    /**
     * Calls [done] on the main thread once the window manager filed every part (`true`), or once a
     * connection ended or answered otherwise first (`false`). The main thread is not held: each
     * connection is looked at when the looper says it has something to read.
     */
    fun whenFiled(done: (Boolean) -> Unit) {
        val queue = Looper.getMainLooper().queue
        val sockets = synchronized(this) {
            // Closed already: whoever closed it answered the layout.
            if (closed) return
            if (parts.isEmpty()) null else parts.map { it.socket }.also { waiting = done }
        }
        if (sockets == null) {
            done(false)
            return
        }
        for (socket in sockets) {
            queue.addOnFileDescriptorEventListener(socket.fileDescriptor, EVENTS, Listener())
        }
    }

    /** Hears one part's connection: the window manager's answer, then the end of the connection. */
    private inner class Listener : MessageQueue.OnFileDescriptorEventListener {
        private var answered = false

        override fun onFileDescriptorEvents(fd: FileDescriptor, events: Int): Int {
            val said = ByteArray(1)
            val read = try {
                Os.read(fd, said, 0, 1)
            } catch (e: ErrnoException) {
                if (e.errno == OsConstants.EINTR || e.errno == OsConstants.EAGAIN) return EVENTS
                0
            }
            if (read == 1 && !answered && said[0] == LinkParts.FILED) {
                answered = true
                val all = synchronized(this@AndroidPrintLink) {
                    filed += 1
                    filed == parts.size
                }
                if (all) tell(true)
                return EVENTS
            }
            // The window manager ended the connection: it let go of the document, or never took
            // it. Either way the memory goes now.
            tell(false)
            close()
            return 0
        }
    }

    /** Gives [whenFiled]'s answer once. */
    private fun tell(filed: Boolean) {
        val done = synchronized(this) {
            val done = waiting
            waiting = null
            done
        }
        done?.invoke(filed)
    }

    override fun release() {
        // On the main thread, where the connections are listened to.
        if (Looper.myLooper() == Looper.getMainLooper()) close() else android.os.Handler(Looper.getMainLooper()).post { close() }
    }

    /**
     * Unmaps every part and closes its connection, once. A [whenFiled] still waiting is not
     * answered: whoever closes the memory before the window manager filed it answers the layout.
     */
    fun close() {
        val gone = synchronized(this) {
            if (closed) return
            closed = true
            waiting = null
            parts.toList()
        }
        val queue = Looper.getMainLooper().queue
        for (part in gone) {
            queue.removeOnFileDescriptorEventListener(part.socket.fileDescriptor)
            try {
                Os.munmap(part.address, part.length)
            } catch (e: ErrnoException) {
                Log.w(TAG, "a print document's memory could not be unmapped: ${e.message}")
            }
            part.socket.close()
        }
    }

    private fun refuse(why: String) {
        if (said == why) return
        said = why
        Log.w(TAG, "a print document goes in pieces: $why")
    }

    companion object {
        private const val TAG = "dsa-agent"
        private const val DEVICE = "/dev/host-print"

        /** `HOSTED_LINK_CONNECT` of the hosted kernel's `asm/hosted_link.h`: `_IO('H', 0xd0)`. */
        private const val HOSTED_LINK_CONNECT = 0x48d0

        /** The connection has something to read, or it ended. */
        private const val EVENTS = MessageQueue.OnFileDescriptorEventListener.EVENT_INPUT or
            MessageQueue.OnFileDescriptorEventListener.EVENT_ERROR

        /** The last reason a document went in pieces, said once until it changes. */
        @Volatile
        private var said: String? = null

        /** Whether the guest's kernel has the host's `print` link: it is a program of the host, and the window manager serves it. */
        fun available(): Boolean = File(DEVICE).exists()

        /** A connection to the window manager's `print` program. */
        private fun connect(): ParcelFileDescriptor {
            val device = Os.open(DEVICE, OsConstants.O_RDWR or OsConstants.O_CLOEXEC, 0)
            try {
                return ParcelFileDescriptor.adoptFd(ioctl(device, HOSTED_LINK_CONNECT))
            } finally {
                Os.close(device)
            }
        }

        /**
         * `ioctl(fd, command)`, whose result is a new descriptor. `Os.ioctlInt` is the platform's
         * own and not in the SDK; the agent, a platform app, may call it. Its signature changed
         * between releases: a third argument the kernel ignores for this command.
         */
        private fun ioctl(fd: FileDescriptor, command: Int): Int {
            val os = Os::class.java
            val call = try {
                val method = os.getMethod("ioctlInt", FileDescriptor::class.java, Int::class.javaPrimitiveType)
                ({ method.invoke(null, fd, command) as Int })
            } catch (e: NoSuchMethodException) {
                val ref = Class.forName("android.system.Int32Ref")
                val method = os.getMethod("ioctlInt", FileDescriptor::class.java, Int::class.javaPrimitiveType, ref)
                val value = ref.getConstructor(Int::class.javaPrimitiveType).newInstance(0)
                ({ method.invoke(null, fd, command, value) as Int })
            }
            try {
                return call()
            } catch (e: java.lang.reflect.InvocationTargetException) {
                throw e.targetException
            }
        }

        /** The memory at [address], [length] bytes long, as a buffer; the mapping stays the caller's. */
        private fun directBuffer(address: Long, length: Int): ByteBuffer {
            val constructor = Class.forName("java.nio.DirectByteBuffer")
                .getDeclaredConstructor(Long::class.javaPrimitiveType, Int::class.javaPrimitiveType)
            constructor.isAccessible = true
            return constructor.newInstance(address, length) as ByteBuffer
        }
    }
}
