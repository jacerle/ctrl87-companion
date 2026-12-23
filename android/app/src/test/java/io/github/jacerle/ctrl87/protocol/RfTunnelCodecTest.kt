package io.github.jacerle.ctrl87.protocol

import kotlinx.coroutines.test.runTest
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class RfTunnelCodecTest {
    @Test
    fun multiChunkCommandSetsResetAndEndFlagsAndStripsCrLf() {
        val cmd = "backlight idle dim 300; backlight idle off 600\r\n"
        val chunks = RfTunnelCodec.encodeCommandChunks(cmd)
        assertEquals(2, chunks.size)

        val c0 = chunks[0]
        assertEquals(RfTunnelCodec.RF_VENDOR_MAGIC, c0[0])
        assertEquals(RfTunnelCodec.RF_CMD_TUNNEL, c0[1])
        assertEquals(0, c0[2].toInt() and 0xFF)
        assertEquals(RfTunnelCodec.RF_PAYLOAD_MAX or RfTunnelCodec.RF_FLAG_RESET, c0[3].toInt() and 0xFF)

        val c1 = chunks[1]
        assertEquals(1, c1[2].toInt() and 0xFF)
        val expectedLen1 = cmd.trimEnd('\r', '\n').length - RfTunnelCodec.RF_PAYLOAD_MAX
        assertEquals(expectedLen1 or RfTunnelCodec.RF_FLAG_END, c1[3].toInt() and 0xFF)
        val reconstructed = buildString {
            append(c0.decodeToString(4, 4 + RfTunnelCodec.RF_PAYLOAD_MAX))
            append(c1.decodeToString(4, 4 + expectedLen1))
        }
        assertEquals("backlight idle dim 300; backlight idle off 600", reconstructed)
    }

    @Test
    fun queryReassemblesMultiChunkResponse() = runTest {
        val part0 = "display: on, slot 1 level 5 ".encodeToByteArray()
        val part1 = "speed 2 colour rainbow\r\n".encodeToByteArray()

        fun replyFrame(seq: Int, payload: ByteArray, end: Boolean): ByteArray {
            val f = ByteArray(RfTunnelCodec.FRAME_LEN)
            f[0] = RfTunnelCodec.RF_VENDOR_MAGIC
            f[1] = RfTunnelCodec.RF_CMD_TUNNEL
            f[2] = seq.toByte()
            f[3] = (payload.size or if (end) RfTunnelCodec.RF_FLAG_END else 0).toByte()
            payload.copyInto(f, 4)
            return f
        }

        val responses = ArrayDeque(
            listOf(
                replyFrame(0, part0, end = false),
                replyFrame(1, part1, end = true),
            ),
        )

        val res = RfTunnelCodec.query(
            cmd = "display\r",
            earlyStop = { false },
            exchange = { _, accept ->
                val next = responses.removeFirstOrNull()
                if (next != null && accept(next)) next else null
            },
        )
        assertTrue(res.isSuccess)
        assertEquals("display: on, slot 1 level 5 speed 2 colour rainbow\r\n", res.getOrThrow())
    }
}
