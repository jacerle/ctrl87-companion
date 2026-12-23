package io.github.jacerle.ctrl87.protocol

import kotlin.math.min

/**
 * 32-byte `AA C0` chunked console tunnel codec shared by the 2.4 GHz dongle HID
 * interface 1 and the BLE `Ctrl87VendorService` GATT characteristic.
 *
 * Wire layout (32 bytes, no leading HID report ID):
 *   [0] = 0xAA (RF_VENDOR_MAGIC)
 *   [1] = 0xC0 (RF_CMD_TUNNEL)
 *   [2] = seq  (0..255)
 *   [3] = flags: bits 0..4 = payload len (0..28), bit 5 = END, bit 6 = RESET, bit 7 = ACK/PULL
 *   [4..4+len] = UTF-8 payload slice
 */
object RfTunnelCodec {
    const val FRAME_LEN = 32
    const val RF_VENDOR_MAGIC: Byte = 0xAA.toByte()
    const val RF_CMD_TUNNEL: Byte = 0xC0.toByte()
    const val RF_CMD_SPECTRUM: Byte = 0xC1.toByte()
    const val RF_PAYLOAD_MAX = 28
    const val RF_LEN_MASK = 0x1F
    const val RF_FLAG_END = 0x20
    const val RF_FLAG_RESET = 0x40
    const val RF_FLAG_ACK = 0x80

    /** Splits an ASCII console command into 32-byte `AA C0` request frames. */
    fun encodeCommandChunks(cmd: String): List<ByteArray> {
        val bytes = cmd.trimEnd('\r', '\n').encodeToByteArray()
        val total = ((bytes.size + RF_PAYLOAD_MAX - 1) / RF_PAYLOAD_MAX).coerceAtLeast(1)
        return List(total) { idx ->
            val start = idx * RF_PAYLOAD_MAX
            val end = min(start + RF_PAYLOAD_MAX, bytes.size)
            val sliceLen = end - start
            val frame = ByteArray(FRAME_LEN)
            frame[0] = RF_VENDOR_MAGIC
            frame[1] = RF_CMD_TUNNEL
            frame[2] = (idx and 0xFF).toByte()
            var flags = sliceLen and RF_LEN_MASK
            if (idx == 0) flags = flags or RF_FLAG_RESET
            if (idx + 1 == total) flags = flags or RF_FLAG_END
            frame[3] = flags.toByte()
            if (sliceLen > 0) {
                bytes.copyInto(frame, destinationOffset = 4, startIndex = start, endIndex = end)
            }
            frame
        }
    }

    /** Builds a 32-byte `AA C0` pull/ACK frame requesting response chunk `seq`. */
    fun encodePull(seq: Int): ByteArray {
        val frame = ByteArray(FRAME_LEN)
        frame[0] = RF_VENDOR_MAGIC
        frame[1] = RF_CMD_TUNNEL
        frame[2] = (seq and 0xFF).toByte()
        frame[3] = RF_FLAG_ACK.toByte()
        return frame
    }

    /**
     * Executes a full reliable `AA C0` console query using the provided frame
     * exchange callback (returns the first accepted 32-byte reply or `null` on timeout).
     */
    suspend fun query(
        cmd: String,
        earlyStop: (String) -> Boolean,
        exchange: suspend (request: ByteArray, accept: (ByteArray) -> Boolean) -> ByteArray?,
    ): Result<String> {
        val chunks = encodeCommandChunks(cmd)
        val lastIdx = chunks.lastIndex
        var firstReply: ByteArray? = null

        for ((idx, chunk) in chunks.withIndex()) {
            val expectedSeq = idx and 0xFF
            val reply = exchange(chunk) { frame ->
                if (frame.size < 4 || frame[0] != RF_VENDOR_MAGIC || frame[1] != RF_CMD_TUNNEL) {
                    return@exchange false
                }
                val flags = frame[3].toInt() and 0xFF
                val seq = frame[2].toInt() and 0xFF
                if (idx == lastIdx) {
                    (flags and RF_FLAG_ACK) == 0 && seq == 0
                } else {
                    (flags and RF_FLAG_ACK) != 0 && seq == expectedSeq
                }
            } ?: return Result.failure(
                ProtocolException("Keyboard did not answer wireless command '${cmd.trim()}'"),
            )
            if (idx == lastIdx) {
                firstReply = reply
            }
        }

        val out = ByteArrayBuilder()
        var current = firstReply ?: return Result.success("")
        var seq = 0

        while (true) {
            val flags = current[3].toInt() and 0xFF
            val payloadLen = min(flags and RF_LEN_MASK, RF_PAYLOAD_MAX)
            if (payloadLen > 0) {
                out.append(current, 4, payloadLen)
            }
            if ((flags and RF_FLAG_END) != 0) {
                break
            }
            val textSoFar = out.toUtf8String()
            if (earlyStop(textSoFar)) {
                break
            }
            seq = (seq + 1) and 0xFF
            val pull = encodePull(seq)
            current = exchange(pull) { frame ->
                frame.size >= 4 &&
                    frame[0] == RF_VENDOR_MAGIC &&
                    frame[1] == RF_CMD_TUNNEL &&
                    ((frame[3].toInt() and RF_FLAG_ACK) == 0) &&
                    ((frame[2].toInt() and 0xFF) == seq)
            } ?: return Result.failure(
                ProtocolException("Wireless reply timed out on chunk $seq for '${cmd.trim()}'"),
            )
        }

        return Result.success(out.toUtf8String())
    }
}

private class ByteArrayBuilder {
    private var buf = ByteArray(256)
    private var size = 0

    fun append(src: ByteArray, offset: Int, len: Int) {
        if (size + len > buf.size) {
            buf = buf.copyOf((size + len).coerceAtLeast(buf.size * 2))
        }
        src.copyInto(buf, destinationOffset = size, startIndex = offset, endIndex = offset + len)
        size += len
    }

    fun toUtf8String(): String = buf.decodeToString(0, size)
}
