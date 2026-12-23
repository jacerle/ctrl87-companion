package io.github.jacerle.ctrl87.protocol

import org.junit.Assert.assertEquals
import org.junit.Test

class SpectrumPacketTest {
    @Test
    fun binaryFrameMatchesWireFormatAndClampsBars() {
        val bars = IntArray(16) { it * 8 } // exceeds 96 on upper bands -> clamped to 96
        val meta = SpectrumMeta(bass = 0x12, mid = 0x34, high = 0x56, beat = 0x78)
        val frame = SpectrumPacket.encodeBinaryFrame(
            style = SpectrumStyle.TUNNEL,
            target = SpectrumTarget.BOTH,
            theme = 3,
            bars = bars,
            meta = meta,
        )

        assertEquals(32, frame.size)
        assertEquals(0xAA, frame[0].toInt() and 0xFF)
        assertEquals(0xC1, frame[1].toInt() and 0xFF)
        assertEquals(6, frame[2].toInt() and 0xFF) // TUNNEL = 6
        assertEquals(0x36, frame[3].toInt() and 0xFF) // theme 3 << 4 | BOTH 0x06
        assertEquals(0, frame[4].toInt() and 0xFF)
        assertEquals(96, frame[19].toInt() and 0xFF) // clamped
        assertEquals(0x12, frame[20].toInt() and 0xFF)
        assertEquals(0x34, frame[21].toInt() and 0xFF)
        assertEquals(0x56, frame[22].toInt() and 0xFF)
        assertEquals(0x78, frame[23].toInt() and 0xFF)
    }

    @Test
    fun clearFrameSetsClearBitAndUsbClearReturnsDisplaySpecOff() {
        val clearFrame = SpectrumPacket.encodeBinaryFrame(
            style = SpectrumStyle.VU,
            target = SpectrumTarget.BOTH,
            theme = 0,
            bars = IntArray(16),
            meta = SpectrumMeta(),
            clear = true,
        )
        assertEquals(SpectrumPacket.FLAG_CLEAR, clearFrame[3].toInt() and 0xFF)
        assertEquals(
            "display spec off\r",
            SpectrumPacket.formatUsbCommand(
                style = SpectrumStyle.VU,
                target = SpectrumTarget.BOTH,
                theme = 0,
                bars = IntArray(16),
                meta = SpectrumMeta(),
                clear = true,
            ),
        )
    }

    @Test
    fun usbCommandFormatsHexPayload() {
        val bars = IntArray(16) { 0x10 }
        val cmd = SpectrumPacket.formatUsbCommand(
            style = SpectrumStyle.FIRE,
            target = SpectrumTarget.SCREEN,
            theme = 2,
            bars = bars,
            meta = SpectrumMeta(1, 2, 3, 4),
        )
        assertEquals(
            "display spec 4 ${"10".repeat(16)} 22 01020304\r",
            cmd,
        )
    }
}
