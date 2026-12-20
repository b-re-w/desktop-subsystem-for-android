package io.github.thisisthepy.dsa.agent.print

import java.nio.ByteBuffer
import java.nio.ByteOrder
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class LinkPartsTest {
    private val mib = 1024L * 1024

    @Test
    fun fr26_the_agent_makes_parts_of_the_lengths_the_window_manager_expects() {
        // The same lengths as the window manager's (dsx_hal::print_link::part_bytes).
        assertEquals(mib, LinkParts.bytes(0))
        assertEquals(mib, LinkParts.bytes(1))
        assertEquals(2 * mib, LinkParts.bytes(2))
        assertEquals(4 * mib, LinkParts.bytes(3))
        assertEquals(8 * mib, LinkParts.bytes(4))
        assertEquals(8 * mib, LinkParts.bytes(9))
        var made = 0L
        var index = 0
        while (true) {
            val bytes = LinkParts.bytes(index) ?: break
            assertEquals(0L, bytes % LinkParts.SLOTS_START)
            made += bytes
            index++
        }
        assertNull(LinkParts.bytes(index))
        val need = LinkParts.SLOTS_START + HostPrinter.MAX_DOCUMENT_BYTES
        assertTrue(made >= need && made - need < LinkParts.PART_BYTES_MOST)
    }

    @Test
    fun fr26_the_first_part_carries_the_header_and_the_document_after_it() {
        val whole = ByteBuffer.allocate(LinkParts.SLOTS_START.toInt() + 16)
        LinkParts.writeHeader(whole, 0x77, mib)
        val header = whole.duplicate().order(ByteOrder.LITTLE_ENDIAN)
        val magic = ByteArray(8).also { header.get(it) }
        assertArrayEquals("DSAPDOC1".toByteArray(), magic)
        assertEquals(0x77L, header.getLong())
        assertEquals(mib, header.getLong())
        assertEquals(16, LinkParts.room(whole, 0).remaining())
        assertEquals(whole.capacity(), LinkParts.room(whole, 1).remaining())
        val naming = ByteBuffer.wrap(LinkParts.naming(0x77, 3)).order(ByteOrder.LITTLE_ENDIAN)
        assertEquals(0x77L, naming.getLong())
        assertEquals(3L, naming.getLong())
    }
}
