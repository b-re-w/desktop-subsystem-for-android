package io.github.thisisthepy.dsa.agent.print

import java.nio.ByteBuffer
import java.nio.ByteOrder

/**
 * How a print document's memory is made through the host's `print` link, where the guest's
 * kernel is a program of the host: in parts, as the document grows, each the memory of a
 * connection of its own that the window manager takes. The window manager keeps the same rules
 * (`dsx_hal::print_link`), so both sides agree on each part's length.
 */
object LinkParts {
    private const val MIB = 1024L * 1024

    /** The largest part: a large document grows by this much at a time. */
    const val PART_BYTES_MOST = 8 * MIB

    /** Where the document starts in the first part: the header has the first 64 KiB to itself. */
    const val SLOTS_START = 64L * 1024

    /** The first eight bytes of the first part: "DSAPDOC1". */
    private val MAGIC = "DSAPDOC1".toByteArray(Charsets.US_ASCII)

    /** What the window manager answers once it filed a part. */
    const val FILED: Byte = 1

    /**
     * The bytes part [index] has: 1 MiB for each of the first two (the first holds the header
     * too), then twice the one before, up to [PART_BYTES_MOST]; `null` past the last part a
     * document of [HostPrinter.MAX_DOCUMENT_BYTES] needs.
     */
    fun bytes(index: Int): Long? {
        var made = 0L
        for (at in 0..index) {
            if (made >= SLOTS_START + HostPrinter.MAX_DOCUMENT_BYTES) return null
            val bytes = when (at) {
                0, 1 -> MIB
                else -> minOf(MIB shl (at - 1), PART_BYTES_MOST)
            }
            if (at == index) return bytes
            made += bytes
        }
        return null
    }

    /** Writes the header at the start of the first part: the magic, the document's [id] and the part's [length]. */
    fun writeHeader(first: ByteBuffer, id: Long, length: Long) {
        val header = first.duplicate().order(ByteOrder.LITTLE_ENDIAN)
        header.position(0)
        header.put(MAGIC)
        header.putLong(id)
        header.putLong(length)
    }

    /** What the agent says on a part's connection: the document's [id], then the part's [index], each in eight bytes, lowest first. */
    fun naming(id: Long, index: Int): ByteArray =
        ByteBuffer.allocate(16).order(ByteOrder.LITTLE_ENDIAN).putLong(id).putLong(index.toLong()).array()

    /** Where the document goes in part [index] of [whole], the part's mapping: past the header in the first part, all of any other. */
    fun room(whole: ByteBuffer, index: Int): ByteBuffer {
        val room = whole.duplicate()
        if (index == 0) room.position(SLOTS_START.toInt())
        return room.slice()
    }
}
