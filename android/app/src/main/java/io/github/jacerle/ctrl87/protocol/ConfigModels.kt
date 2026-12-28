package io.github.jacerle.ctrl87.protocol

class ProtocolException(message: String) : Exception(message)

/** Preset colour swatches (`0..7`) matching `crates/ctrl87-core/src/key_layout.rs`. */
data class PresetColor(val index: Int, val name: String, val argb: Long)

val PRESET_COLORS: List<PresetColor> = listOf(
    PresetColor(0, "Red", 0xFFFF2828),
    PresetColor(1, "Orange", 0xFFFF9614),
    PresetColor(2, "Yellow", 0xFFFFE61E),
    PresetColor(3, "Green", 0xFF28E650),
    PresetColor(4, "Cyan", 0xFF1EC8FF),
    PresetColor(5, "Blue", 0xFF3264FF),
    PresetColor(6, "Purple", 0xFFB43CFF),
    PresetColor(7, "White", 0xFFFFFFFF),
)

val SPEED_LABELS: List<String> = listOf("Slowest", "Slow", "Normal", "Fast", "Fastest")

/** Converts firmware speed (`0` fastest .. `4` slowest) to UI index (`0` slowest .. `4` fastest). */
fun firmwareSpeedToUi(firmwareSpeed: Int): Int = (4 - firmwareSpeed.coerceIn(0, 4))

/** Converts UI index (`0` slowest .. `4` fastest) to firmware speed (`4` slowest .. `0` fastest). */
fun uiSpeedToFirmware(uiIndex: Int): Int = (4 - uiIndex.coerceIn(0, 4))

sealed class ColorMode {
    data object Rainbow : ColorMode()
    data class Fixed(val index: Int) : ColorMode()

    fun commandArg(): String = when (this) {
        Rainbow -> "rainbow"
        is Fixed -> index.coerceIn(0, 7).toString()
    }
}

enum class LogoMode(val id: Int, val label: String) {
    OFF(0, "Off"),
    WAVE(1, "Wave"),
    COLOUR_CYCLE(2, "Colour Cycle"),
    BREATHING(3, "Breathing"),
    STATIC(4, "Static"),
    MATCH_ESC(5, "Match Esc Key");

    companion object {
        fun fromId(id: Int): LogoMode? = entries.firstOrNull { it.id == id }
    }
}

enum class PowerSlowMode(val cliValue: String, val label: String) {
    OFF("off", "Off"),
    PLL("pll", "PLL Off"),
    IDLE("idle", "Low-Voltage Idle");

    companion object {
        fun fromToken(token: String): PowerSlowMode? = when (token.lowercase()) {
            "off", "0" -> OFF
            "pll", "1" -> PLL
            "idle", "2" -> IDLE
            else -> null
        }
    }
}

sealed class WirelessOutput(val label: String) {
    data object Usb : WirelessOutput("USB")
    data object Radio24G : WirelessOutput("2.4 GHz")
    data class Ble(val slot: Int) : WirelessOutput("BT$slot")
}

data class FirmwareFeatures(
    val ble: Boolean = true,
    val radio: Boolean = true,
    val display: Boolean = true,
    val backlight: Boolean = true,
    val spectrum: Boolean = true,
) {
    companion object {
        val ALL = FirmwareFeatures()
    }
}

data class FirmwareInfo(
    val version: String,
    val diag: Set<String> = emptySet(),
    val features: FirmwareFeatures? = null,
)

data class DisplayConfig(
    val on: Boolean = true,
    val slot: Int = 1,
    val level: Int = 5,
    val speed: Int = 2,
    val color: ColorMode = ColorMode.Rainbow,
    val slotCount: Int? = null,
    val labels: Boolean? = null,
)

data class LogoConfig(
    val on: Boolean = true,
    val mode: LogoMode = LogoMode.WAVE,
    val level: Int = 5,
    val speed: Int = 2,
    val color: ColorMode = ColorMode.Rainbow,
)

data class BacklightConfig(
    val on: Boolean = true,
    val level: Int = 5,
)

data class LightingIdleConfig(
    val dimSeconds: Int? = null,
    val offSeconds: Int? = null,
    val dimPercent: Int = 25,
)

data class PowerConfig(
    val deepSleepSeconds: Int? = null,
    val slowMode: PowerSlowMode? = null,
    val idle: LightingIdleConfig? = null,
)

data class BatteryStatus(
    val millivolts: Int,
    val percent: Int,
    val state: String,
)

data class RadioStatus(
    val active: Boolean,
    val paired: Boolean,
    val linkState: String,
)

data class BleStatus(
    val active: Boolean,
    val slot: Int,
    val bondedSlots: Set<Int>,
    val state: String,
)

data class WirelessStatus(
    val activeOutput: WirelessOutput,
    val radio: RadioStatus?,
    val ble: BleStatus?,
)

data class CrashLogStatus(
    val hasCrash: Boolean,
    val summary: String,
    val rawText: String,
)

data class KeymapStatus(
    val summary: String,
    val rawText: String,
)

/** Complete live configuration snapshot read from the keyboard over console. */
data class KeyboardConfig(
    val firmware: FirmwareInfo? = null,
    val features: FirmwareFeatures = FirmwareFeatures.ALL,
    val display: DisplayConfig? = null,
    val logo: LogoConfig? = null,
    val backlight: BacklightConfig? = null,
    val power: PowerConfig? = null,
    val battery: BatteryStatus? = null,
    val wireless: WirelessStatus? = null,
    val crashLog: CrashLogStatus? = null,
)
