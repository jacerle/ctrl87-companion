package io.github.jacerle.ctrl87.protocol

/** Canonical Ctrl87 spectrum visualization modes (matching `crates/ctrl87-core/src/spectrum.rs`). */
enum class SpectrumStyle(
    val id: Int,
    val cliId: String,
    val label: String,
    val description: String,
    val themes: List<String>,
) {
    VU(
        id = 0,
        cliId = "vu",
        label = "Spectrum Bars",
        description = "Classic 16-band vertical bar analyzer with peak caps",
        themes = listOf("Classic VU", "Synthwave", "Keyboard Theme", "Ocean", "Sunset"),
    ),
    MIRROR(
        id = 3,
        cliId = "mirror",
        label = "Winamp Mirror",
        description = "Symmetrical Winamp-style bars radiating from center",
        themes = listOf("Rainbow", "Synthwave", "Classic VU", "Ocean", "Keyboard Theme"),
    ),
    FIRE(
        id = 4,
        cliId = "fire",
        label = "Audio Fire",
        description = "Audio-reactive upward flame heatmap",
        themes = listOf("Classic Fire", "Blue Plasma", "Toxic Green", "Synthwave", "Keyboard Theme"),
    ),
    SCOPE(
        id = 5,
        cliId = "scope",
        label = "Oscilloscope",
        description = "2-pixel-wide real-time time-domain waveform",
        themes = listOf("Cyan CRT", "Green Phosphor", "Synthwave", "Amber CRT", "Keyboard Theme"),
    ),
    TUNNEL(
        id = 6,
        cliId = "tunnel",
        label = "Milkdrop",
        description = "Beat-triggered shockwave rings and audio-warped plasma",
        themes = listOf("Psychedelic Rainbow", "Synthwave", "Sunset Plasma", "Ocean", "Keyboard Theme"),
    ),
    RAIN(
        id = 7,
        cliId = "rain",
        label = "Matrix Rain",
        description = "Audio-driven digital rain streaks",
        themes = listOf("Matrix Green", "Cyber Cyan", "Red Alert", "Synthwave", "Keyboard Theme"),
    ),
    HEADBOPPER(
        id = 8,
        cliId = "headbopper",
        label = "Headbopper",
        description = "Rhythm-bobbing Hotline Miami character head",
        themes = listOf("Rooster Mask", "Neon Shades"),
    );

    companion object {
        fun fromCliId(id: String): SpectrumStyle =
            entries.firstOrNull { it.cliId.equals(id, ignoreCase = true) } ?: VU
    }
}

/** Which LED surfaces render live audio spectrum frames. */
enum class SpectrumTarget(val cliId: String, val label: String, val flagBits: Int) {
    SCREEN("screen", "Screen", 0x02),
    KEYS("keys", "Keys", 0x04),
    BOTH("both", "Both", 0x06);

    companion object {
        fun fromCliId(id: String): SpectrumTarget =
            entries.firstOrNull { it.cliId.equals(id, ignoreCase = true) } ?: BOTH
    }
}

/** 4-byte beat and frequency-band telemetry sent alongside the 16 bars. */
data class SpectrumMeta(
    val bass: Int = 0,
    val mid: Int = 0,
    val high: Int = 0,
    val beat: Int = 0,
) {
    fun clampedBytes(): ByteArray = byteArrayOf(
        bass.coerceIn(0, 255).toByte(),
        mid.coerceIn(0, 255).toByte(),
        high.coerceIn(0, 255).toByte(),
        beat.coerceIn(0, 255).toByte(),
    )
}

/** Wire encoders for binary `AA C1` (BLE + 2.4 GHz dongle) and ASCII `display spec` (USB CDC). */
object SpectrumPacket {
    const val BANDS = 16
    const val MAX_BAR = 96
    const val FLAG_CLEAR = 0x01

    /** Encodes target bits (low nibble) and colour theme index `0..15` (high nibble). */
    fun encodeFlags(target: SpectrumTarget, theme: Int): Int =
        (target.flagBits and 0x0F) or ((theme and 0x0F) shl 4)

    /** Builds a 32-byte `AA C1` binary spectrum frame (used by both BLE GATT and 2.4 GHz dongle). */
    fun encodeBinaryFrame(
        style: SpectrumStyle,
        target: SpectrumTarget,
        theme: Int,
        bars: IntArray,
        meta: SpectrumMeta,
        clear: Boolean = false,
    ): ByteArray {
        val frame = ByteArray(RfTunnelCodec.FRAME_LEN)
        frame[0] = RfTunnelCodec.RF_VENDOR_MAGIC
        frame[1] = RfTunnelCodec.RF_CMD_SPECTRUM
        frame[2] = style.id.toByte()
        frame[3] = (if (clear) FLAG_CLEAR else encodeFlags(target, theme)).toByte()
        if (!clear) {
            for (i in 0 until BANDS) {
                val v = if (i < bars.size) bars[i].coerceIn(0, MAX_BAR) else 0
                frame[4 + i] = v.toByte()
            }
            val metaBytes = meta.clampedBytes()
            metaBytes.copyInto(frame, destinationOffset = 20)
        }
        return frame
    }

    /** Formats a `\r`-terminated USB CDC-ACM `display spec` command line. */
    fun formatUsbCommand(
        style: SpectrumStyle,
        target: SpectrumTarget,
        theme: Int,
        bars: IntArray,
        meta: SpectrumMeta,
        clear: Boolean = false,
    ): String {
        if (clear) return "display spec off\r"
        val sb = StringBuilder(64)
        sb.append("display spec ")
        sb.append(style.id)
        sb.append(' ')
        for (i in 0 until BANDS) {
            val v = if (i < bars.size) bars[i].coerceIn(0, MAX_BAR) else 0
            appendHexByte(sb, v)
        }
        sb.append(' ')
        appendHexByte(sb, encodeFlags(target, theme))
        sb.append(' ')
        val metaBytes = meta.clampedBytes()
        for (b in metaBytes) {
            appendHexByte(sb, b.toInt() and 0xFF)
        }
        sb.append('\r')
        return sb.toString()
    }

    private fun appendHexByte(sb: StringBuilder, value: Int) {
        val v = value and 0xFF
        sb.append(HEX[v ushr 4])
        sb.append(HEX[v and 0x0F])
    }

    private const val HEX = "0123456789abcdef"
}
