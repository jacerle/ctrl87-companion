package io.github.jacerle.ctrl87.protocol

/**
 * Console command builders and response parsers ported from
 * `crates/ctrl87-core/src/config.rs`.
 */
object ConfigParser {
    private val DISPLAY_RE = Regex(
        """^display:\s*(on|off)(?:,\s*slot\s+(\d+)\s+level\s+(\d+)\s+speed\s+(\d+)\s+colour\s+(rainbow|\d+))?""",
        RegexOption.IGNORE_CASE,
    )
    private val SLOT_COUNT_RE = Regex("""\((\d+)\s+slot\(s\)""", RegexOption.IGNORE_CASE)
    private val LABELS_RE = Regex("""labels\s+(on|off)(?:\b|\()""", RegexOption.IGNORE_CASE)
    private val LOGO_RE = Regex(
        """^logo:\s*(on|off)(?:,\s*mode\s+(\d+)(?:\s*\([^)]*\))?\s+level\s+(\d+)\s+speed\s+(\d+)\s+colour\s+(rainbow|\d+))?""",
        RegexOption.IGNORE_CASE,
    )
    private val BACKLIGHT_RE = Regex(
        """^backlight:\s*(on|off)(?:,\s*level\s+(\d+))?""",
        RegexOption.IGNORE_CASE,
    )
    private val BATTERY_RE = Regex(
        """^battery:\s*(\d+)\s*mV\s*\((\d+)%\)\s*(.*)$""",
        RegexOption.IGNORE_CASE,
    )
    private val IDLE_DIM_RE = Regex("""dim\s+(off|(\d+)s)""", RegexOption.IGNORE_CASE)
    private val IDLE_OFF_RE = Regex("""\boff\s+(off|(\d+)s)""", RegexOption.IGNORE_CASE)
    private val IDLE_PCT_RE = Regex("""pct\s+(\d+)%?""", RegexOption.IGNORE_CASE)
    private val DEEP_SLEEP_RE = Regex("""^power\s+deep:\s*(off|(\d+)s)""", RegexOption.IGNORE_CASE)
    private val POWER_SLOW_RE = Regex("""^power\s+slow:\s*(\S+)""", RegexOption.IGNORE_CASE)
    private val BLE_SLOT_RE = Regex("""BT([1-3])""", RegexOption.IGNORE_CASE)

    fun isErrorOrUsageLine(text: String): Boolean =
        text.lineSequence().any { raw ->
            val l = raw.trim().lowercase()
            l.startsWith("usage:") ||
                l.startsWith("unknown command") ||
                l.startsWith("error:") ||
                l.startsWith("failed:") ||
                l.startsWith("erase failed:")
        }

    fun parseFirmwareInfo(text: String): FirmwareInfo? {
        val lines = text.lineSequence().map { it.trim() }.filter { it.isNotEmpty() }.toList()
        var version: String? = null
        var diag: Set<String> = emptySet()
        var features: FirmwareFeatures? = null
        for (line in lines) {
            if (version == null) {
                when {
                    line.contains("; stack ") -> version = line.substringBefore("; stack ").trim()
                    line.contains("; sysclk") -> version = line.substringBefore("; sysclk").trim()
                    line.startsWith("ctrl87", ignoreCase = true) || line.startsWith("version:", ignoreCase = true) -> {
                        version = line
                    }
                }
            }
            when {
                line.startsWith("diag:", ignoreCase = true) -> {
                    val tokens = line.substringAfter(":")
                        .split(',')
                        .map { it.trim().lowercase() }
                        .filter { it.isNotEmpty() && it != "none" }
                    diag = tokens.toSet()
                }
                line.startsWith("feat:", ignoreCase = true) -> {
                    val tokens = line.substringAfter(":")
                        .split(',')
                        .map { it.trim().lowercase() }
                        .filter { it.isNotEmpty() }
                        .toSet()
                    features = FirmwareFeatures(
                        ble = "ble" in tokens,
                        radio = "radio" in tokens,
                        display = "display" in tokens,
                        backlight = "backlight" in tokens,
                        spectrum = "spectrum" in tokens,
                    )
                }
            }
        }
        return version?.let { FirmwareInfo(version = it, diag = diag, features = features) }
    }

    fun parseDisplayConfig(text: String): DisplayConfig? {
        for (raw in text.lineSequence()) {
            val line = raw.trim()
            val m = DISPLAY_RE.find(line) ?: continue
            val on = m.groupValues[1].equals("on", ignoreCase = true)
            val slot = m.groupValues[2].toIntOrNull() ?: 1
            val level = m.groupValues[3].toIntOrNull()?.coerceIn(0, 10) ?: 5
            val speed = m.groupValues[4].toIntOrNull()?.coerceIn(0, 4) ?: 2
            val colorToken = m.groupValues[5]
            val color = if (colorToken.isEmpty() || colorToken.equals("rainbow", ignoreCase = true)) {
                ColorMode.Rainbow
            } else {
                ColorMode.Fixed((colorToken.toIntOrNull() ?: 0).coerceIn(0, 7))
            }
            val slotCount = SLOT_COUNT_RE.find(line)?.groupValues?.get(1)?.toIntOrNull()
            val labels = parseDisplayLabelsFromLine(line)
            return DisplayConfig(
                on = on,
                slot = slot,
                level = level,
                speed = speed,
                color = color,
                slotCount = slotCount,
                labels = labels,
            )
        }
        return null
    }

    fun parseDisplayLabels(text: String): Boolean? {
        for (raw in text.lineSequence()) {
            val line = raw.trim()
            if (!line.startsWith("display:", ignoreCase = true)) continue
            parseDisplayLabelsFromLine(line)?.let { return it }
        }
        return null
    }

    private fun parseDisplayLabelsFromLine(line: String): Boolean? {
        val m = LABELS_RE.find(line) ?: return null
        return m.groupValues[1].equals("on", ignoreCase = true)
    }

    fun parseLogoConfig(text: String): LogoConfig? {
        for (raw in text.lineSequence()) {
            val line = raw.trim()
            val m = LOGO_RE.find(line) ?: continue
            val on = m.groupValues[1].equals("on", ignoreCase = true)
            val mode = m.groupValues[2].toIntOrNull()?.let { LogoMode.fromId(it) } ?: LogoMode.WAVE
            val level = m.groupValues[3].toIntOrNull()?.coerceIn(0, 10) ?: 5
            val speed = m.groupValues[4].toIntOrNull()?.coerceIn(0, 4) ?: 2
            val colorToken = m.groupValues[5]
            val color = if (colorToken.isEmpty() || colorToken.equals("rainbow", ignoreCase = true)) {
                ColorMode.Rainbow
            } else {
                ColorMode.Fixed((colorToken.toIntOrNull() ?: 0).coerceIn(0, 7))
            }
            return LogoConfig(on = on, mode = mode, level = level, speed = speed, color = color)
        }
        return null
    }

    fun parseBacklightConfig(text: String): BacklightConfig? {
        for (raw in text.lineSequence()) {
            val line = raw.trim()
            val m = BACKLIGHT_RE.find(line) ?: continue
            val on = m.groupValues[1].equals("on", ignoreCase = true)
            val level = m.groupValues[2].toIntOrNull()?.coerceIn(0, 10) ?: 5
            return BacklightConfig(on = on, level = level)
        }
        return null
    }

    fun parseLightingIdle(text: String): LightingIdleConfig? {
        for (raw in text.lineSequence()) {
            val line = raw.trim()
            if (!line.startsWith("backlight idle:", ignoreCase = true)) continue
            val body = line.substringAfter(":")
            val dimMatch = IDLE_DIM_RE.find(body)
            val offMatch = IDLE_OFF_RE.find(body)
            val pctMatch = IDLE_PCT_RE.find(body)
            val dimSec = dimMatch?.groupValues?.get(2)?.toIntOrNull()
            val offSec = offMatch?.groupValues?.get(2)?.toIntOrNull()
            val pct = pctMatch?.groupValues?.get(1)?.toIntOrNull()?.coerceIn(5, 90) ?: 25
            return LightingIdleConfig(dimSeconds = dimSec, offSeconds = offSec, dimPercent = pct)
        }
        return null
    }

    fun parsePowerDeepSleep(text: String): Result<Int?> {
        for (raw in text.lineSequence()) {
            val line = raw.trim()
            val m = DEEP_SLEEP_RE.find(line) ?: continue
            val secs = if (m.groupValues[1].equals("off", ignoreCase = true)) {
                null
            } else {
                m.groupValues[2].toIntOrNull()
            }
            return Result.success(secs)
        }
        return Result.failure(ProtocolException("No power deep status in response"))
    }

    fun parsePowerSlow(text: String): PowerSlowMode? {
        for (raw in text.lineSequence()) {
            val line = raw.trim()
            val m = POWER_SLOW_RE.find(line) ?: continue
            return PowerSlowMode.fromToken(m.groupValues[1])
        }
        return null
    }

    fun parseBattery(text: String): BatteryStatus? {
        for (raw in text.lineSequence()) {
            val line = raw.trim()
            val m = BATTERY_RE.find(line) ?: continue
            val mv = m.groupValues[1].toIntOrNull() ?: continue
            val pct = m.groupValues[2].toIntOrNull()?.coerceIn(0, 100) ?: continue
            val state = m.groupValues[3].trim().ifEmpty { "discharging" }
            return BatteryStatus(millivolts = mv, percent = pct, state = state)
        }
        return null
    }

    fun parseRadioStatus(text: String): RadioStatus? {
        for (raw in text.lineSequence()) {
            val line = raw.trim()
            if (!line.startsWith("radio:", ignoreCase = true)) continue
            val body = line.substringAfter(":").trim()
            val lower = body.lowercase()
            val active = !lower.startsWith("off")
            val paired = !lower.contains("unpaired") && !lower.contains("no pair")
            return RadioStatus(active = active, paired = paired, linkState = body)
        }
        return null
    }

    fun parseBleStatus(text: String): BleStatus? {
        for (raw in text.lineSequence()) {
            val line = raw.trim()
            if (!line.startsWith("ble:", ignoreCase = true)) continue
            val body = line.substringAfter(":").trim()
            val lower = body.lowercase()
            val active = !lower.startsWith("off")
            val slot = BLE_SLOT_RE.find(body)?.groupValues?.get(1)?.toIntOrNull() ?: 1
            val bonded = mutableSetOf<Int>()
            for (s in 1..3) {
                if (lower.contains("bt$s*") || lower.contains("bt$s(bonded)")) {
                    bonded.add(s)
                }
            }
            return BleStatus(active = active, slot = slot, bondedSlots = bonded, state = body)
        }
        return null
    }

    fun resolveWirelessStatus(radio: RadioStatus?, ble: BleStatus?): WirelessStatus? {
        if (radio == null && ble == null) return null
        val output = when {
            ble?.active == true -> WirelessOutput.Ble(ble.slot)
            radio?.active == true -> WirelessOutput.Radio24G
            else -> WirelessOutput.Usb
        }
        return WirelessStatus(activeOutput = output, radio = radio, ble = ble)
    }

    fun parseCrashLog(text: String): CrashLogStatus? {
        val lines = text.lineSequence().map { it.trim() }.filter { it.isNotEmpty() }.toList()
        val crashLine = lines.firstOrNull {
            it.startsWith("crash:", ignoreCase = true) ||
                it.contains("no crash", ignoreCase = true) ||
                it.contains("panic", ignoreCase = true) ||
                it.contains("cleared", ignoreCase = true)
        } ?: return null
        val lower = crashLine.lowercase()
        val hasCrash = !lower.contains("no crash") && !lower.contains("none") && !lower.contains("cleared")
        return CrashLogStatus(hasCrash = hasCrash, summary = crashLine, rawText = text.trim())
    }

    fun parseKeymapStatus(text: String): KeymapStatus? {
        val lines = text.lineSequence().map { it.trim() }.filter { it.isNotEmpty() }.toList()
        val first = lines.firstOrNull { it.startsWith("keymap", ignoreCase = true) || it.startsWith("start:", ignoreCase = true) }
            ?: return null
        return KeymapStatus(summary = first, rawText = text.trim())
    }

    // ---- Command builders ----

    fun cmdDisplayOn(on: Boolean): String = if (on) "display on\r" else "display off\r"
    fun cmdDisplaySlot(slot: Int): String = "display slot ${slot.coerceAtLeast(0)}\r"
    fun cmdDisplayLevel(level: Int): String = "display level ${level.coerceIn(0, 10)}\r"
    fun cmdDisplaySpeed(speed: Int): String = "display speed ${speed.coerceIn(0, 4)}\r"
    fun cmdDisplayColor(color: ColorMode): String = "display colour ${color.commandArg()}\r"
    fun cmdDisplayLabels(on: Boolean): String = if (on) "display labels on\r" else "display labels off\r"

    fun cmdLogoOn(on: Boolean): String = if (on) "logo on\r" else "logo off\r"
    fun cmdLogoMode(mode: LogoMode): String = "logo mode ${mode.id}\r"
    fun cmdLogoLevel(level: Int): String = "logo level ${level.coerceIn(0, 10)}\r"
    fun cmdLogoSpeed(speed: Int): String = "logo speed ${speed.coerceIn(0, 4)}\r"
    fun cmdLogoColor(color: ColorMode): String = "logo colour ${color.commandArg()}\r"

    fun cmdBacklightOn(on: Boolean): String = if (on) "backlight on\r" else "backlight off\r"
    fun cmdBacklightLevel(level: Int): String = "backlight level ${level.coerceIn(0, 10)}\r"

    fun cmdPowerDeep(seconds: Int?): String =
        if (seconds == null) "power deep off\r" else "power deep ${seconds.coerceIn(10, 3600)}\r"

    fun cmdPowerSlow(mode: PowerSlowMode): String = "power slow ${mode.cliValue}\r"

    fun cmdIdleDim(seconds: Int?): String =
        if (seconds == null) "backlight idle dim off\r" else "backlight idle dim ${seconds.coerceIn(10, 3600)}\r"

    fun cmdIdleOff(seconds: Int?): String =
        if (seconds == null) "backlight idle off off\r" else "backlight idle off ${seconds.coerceIn(10, 3600)}\r"

    fun cmdIdlePct(percent: Int): String = "backlight idle pct ${percent.coerceIn(5, 90)}\r"
}
