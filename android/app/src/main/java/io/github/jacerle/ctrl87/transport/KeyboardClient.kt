package io.github.jacerle.ctrl87.transport

import io.github.jacerle.ctrl87.protocol.BacklightConfig
import io.github.jacerle.ctrl87.protocol.BatteryStatus
import io.github.jacerle.ctrl87.protocol.ColorMode
import io.github.jacerle.ctrl87.protocol.ConfigParser
import io.github.jacerle.ctrl87.protocol.CrashLogStatus
import io.github.jacerle.ctrl87.protocol.DisplayConfig
import io.github.jacerle.ctrl87.protocol.FirmwareFeatures
import io.github.jacerle.ctrl87.protocol.FirmwareInfo
import io.github.jacerle.ctrl87.protocol.KeyboardConfig
import io.github.jacerle.ctrl87.protocol.KeymapStatus
import io.github.jacerle.ctrl87.protocol.LightingIdleConfig
import io.github.jacerle.ctrl87.protocol.LogoConfig
import io.github.jacerle.ctrl87.protocol.LogoMode
import io.github.jacerle.ctrl87.protocol.PowerConfig
import io.github.jacerle.ctrl87.protocol.PowerSlowMode
import io.github.jacerle.ctrl87.protocol.ProtocolException
import io.github.jacerle.ctrl87.protocol.WirelessOutput
import io.github.jacerle.ctrl87.protocol.WirelessStatus

/** High-level typed configuration client built on top of [TransportManager]. */
class KeyboardClient(private val transport: TransportManager) {

    suspend fun readFirmwareInfo(): Result<FirmwareInfo> {
        val text = transport.queryConsole("info\r", { s ->
            ConfigParser.parseFirmwareInfo(s) != null && (s.contains("output:") || s.contains("aon:"))
        }).getOrElse { return Result.failure(it) }
        return ConfigParser.parseFirmwareInfo(text)?.let { Result.success(it) }
            ?: Result.failure(ProtocolException("Unrecognized info response"))
    }

    suspend fun readFullConfig(): Result<KeyboardConfig> {
        val infoText = transport.queryConsole("info\r", { s ->
            ConfigParser.parseFirmwareInfo(s) != null && (s.contains("output:") || s.contains("aon:"))
        }).getOrNull()
        val firmware = infoText?.let(ConfigParser::parseFirmwareInfo)
        val features = firmware?.features ?: FirmwareFeatures.ALL

        val displayText = if (features.display) {
            transport.queryConsole("display\r", { ConfigParser.parseDisplayConfig(it) != null || ConfigParser.isErrorOrUsageLine(it) }).getOrNull()
        } else {
            null
        }
        val logoText = if (features.backlight) {
            transport.queryConsole("logo\r", { ConfigParser.parseLogoConfig(it) != null || ConfigParser.isErrorOrUsageLine(it) }).getOrNull()
        } else {
            null
        }
        val blText = if (features.backlight) {
            transport.queryConsole("backlight\r", { ConfigParser.parseBacklightConfig(it) != null || ConfigParser.isErrorOrUsageLine(it) }).getOrNull()
        } else {
            null
        }
        val idleText = if (features.backlight) {
            transport.queryConsole("backlight idle\r", { ConfigParser.parseLightingIdle(it) != null || ConfigParser.isErrorOrUsageLine(it) }).getOrNull()
        } else {
            null
        }
        val deepText = transport.queryConsole("power deep\r", { ConfigParser.parsePowerDeepSleep(it).isSuccess }).getOrNull()
        val slowText = transport.queryConsole("power slow\r", { ConfigParser.parsePowerSlow(it) != null }).getOrNull()
        val batText = transport.queryConsole("battery\r", { ConfigParser.parseBattery(it) != null }).getOrNull()
        val radioText = transport.queryConsole("radio\r", { ConfigParser.parseRadioStatus(it) != null || it.contains("radio: disabled") }).getOrNull()
        val bleText = if (features.ble) {
            transport.queryConsole("ble\r", { ConfigParser.parseBleStatus(it) != null || it.contains("ble: disabled") }).getOrNull()
        } else {
            null
        }
        val crashText = if (firmware == null || "crash" in firmware.diag) {
            transport.queryConsole("crash\r", { ConfigParser.parseCrashLog(it) != null }).getOrNull()
        } else {
            null
        }

        val radio = radioText?.let(ConfigParser::parseRadioStatus)
        val ble = bleText?.let(ConfigParser::parseBleStatus)

        return Result.success(
            KeyboardConfig(
                firmware = firmware,
                features = features,
                display = displayText?.let(ConfigParser::parseDisplayConfig),
                logo = logoText?.let(ConfigParser::parseLogoConfig),
                backlight = blText?.let(ConfigParser::parseBacklightConfig),
                power = PowerConfig(
                    deepSleepSeconds = deepText?.let { ConfigParser.parsePowerDeepSleep(it).getOrNull() },
                    slowMode = slowText?.let(ConfigParser::parsePowerSlow),
                    idle = idleText?.let(ConfigParser::parseLightingIdle),
                ),
                battery = batText?.let(ConfigParser::parseBattery),
                wireless = ConfigParser.resolveWirelessStatus(radio, ble),
                crashLog = crashText?.let(ConfigParser::parseCrashLog),
            ),
        )
    }

    suspend fun readBattery(): Result<BatteryStatus> {
        val text = transport.queryConsole("battery\r", { ConfigParser.parseBattery(it) != null }).getOrElse {
            return Result.failure(it)
        }
        return ConfigParser.parseBattery(text)?.let { Result.success(it) }
            ?: Result.failure(ProtocolException("Unrecognized battery response"))
    }

    suspend fun setDisplayOn(on: Boolean): Result<DisplayConfig> = queryDisplay(ConfigParser.cmdDisplayOn(on))
    suspend fun setDisplaySlot(slot: Int): Result<DisplayConfig> = queryDisplay(ConfigParser.cmdDisplaySlot(slot))
    suspend fun setDisplayLevel(level: Int): Result<DisplayConfig> = queryDisplay(ConfigParser.cmdDisplayLevel(level))
    suspend fun setDisplaySpeed(speed: Int): Result<DisplayConfig> = queryDisplay(ConfigParser.cmdDisplaySpeed(speed))
    suspend fun setDisplayColor(color: ColorMode): Result<DisplayConfig> = queryDisplay(ConfigParser.cmdDisplayColor(color))
    suspend fun setDisplayLabels(on: Boolean): Result<DisplayConfig> = queryDisplay(ConfigParser.cmdDisplayLabels(on))

    private suspend fun queryDisplay(cmd: String): Result<DisplayConfig> {
        val text = transport.queryConsole(cmd, { ConfigParser.parseDisplayConfig(it) != null || ConfigParser.isErrorOrUsageLine(it) })
            .getOrElse { return Result.failure(it) }
        return ConfigParser.parseDisplayConfig(text)?.let { Result.success(it) }
            ?: Result.failure(ProtocolException("Display command failed: ${text.trim()}"))
    }

    suspend fun setLogoOn(on: Boolean): Result<LogoConfig> = queryLogo(ConfigParser.cmdLogoOn(on))
    suspend fun setLogoMode(mode: LogoMode): Result<LogoConfig> = queryLogo(ConfigParser.cmdLogoMode(mode))
    suspend fun setLogoLevel(level: Int): Result<LogoConfig> = queryLogo(ConfigParser.cmdLogoLevel(level))
    suspend fun setLogoSpeed(speed: Int): Result<LogoConfig> = queryLogo(ConfigParser.cmdLogoSpeed(speed))
    suspend fun setLogoColor(color: ColorMode): Result<LogoConfig> = queryLogo(ConfigParser.cmdLogoColor(color))

    private suspend fun queryLogo(cmd: String): Result<LogoConfig> {
        val text = transport.queryConsole(cmd, { ConfigParser.parseLogoConfig(it) != null || ConfigParser.isErrorOrUsageLine(it) })
            .getOrElse { return Result.failure(it) }
        return ConfigParser.parseLogoConfig(text)?.let { Result.success(it) }
            ?: Result.failure(ProtocolException("Logo command failed: ${text.trim()}"))
    }

    suspend fun setBacklightOn(on: Boolean): Result<BacklightConfig> = queryBacklight(ConfigParser.cmdBacklightOn(on))
    suspend fun setBacklightLevel(level: Int): Result<BacklightConfig> = queryBacklight(ConfigParser.cmdBacklightLevel(level))

    private suspend fun queryBacklight(cmd: String): Result<BacklightConfig> {
        val text = transport.queryConsole(cmd, { ConfigParser.parseBacklightConfig(it) != null || ConfigParser.isErrorOrUsageLine(it) })
            .getOrElse { return Result.failure(it) }
        return ConfigParser.parseBacklightConfig(text)?.let { Result.success(it) }
            ?: Result.failure(ProtocolException("Backlight command failed: ${text.trim()}"))
    }

    suspend fun setPowerDeep(seconds: Int?): Result<Int?> {
        val text = transport.queryConsole(
            ConfigParser.cmdPowerDeep(seconds),
            { ConfigParser.parsePowerDeepSleep(it).isSuccess || ConfigParser.isErrorOrUsageLine(it) },
        ).getOrElse { return Result.failure(it) }
        return ConfigParser.parsePowerDeepSleep(text)
    }

    suspend fun setPowerSlow(mode: PowerSlowMode): Result<PowerSlowMode> {
        val text = transport.queryConsole(
            ConfigParser.cmdPowerSlow(mode),
            { ConfigParser.parsePowerSlow(it) != null || ConfigParser.isErrorOrUsageLine(it) },
        ).getOrElse { return Result.failure(it) }
        return ConfigParser.parsePowerSlow(text)?.let { Result.success(it) }
            ?: Result.failure(ProtocolException("Power slow command failed"))
    }

    suspend fun setIdleDim(seconds: Int?): Result<LightingIdleConfig> = queryIdle(ConfigParser.cmdIdleDim(seconds))
    suspend fun setIdleOff(seconds: Int?): Result<LightingIdleConfig> = queryIdle(ConfigParser.cmdIdleOff(seconds))
    suspend fun setIdlePct(percent: Int): Result<LightingIdleConfig> = queryIdle(ConfigParser.cmdIdlePct(percent))

    private suspend fun queryIdle(cmd: String): Result<LightingIdleConfig> {
        val text = transport.queryConsole(cmd, { ConfigParser.parseLightingIdle(it) != null || ConfigParser.isErrorOrUsageLine(it) })
            .getOrElse { return Result.failure(it) }
        return ConfigParser.parseLightingIdle(text)?.let { Result.success(it) }
            ?: Result.failure(ProtocolException("Idle lighting command failed: ${text.trim()}"))
    }

    suspend fun setWirelessOutput(output: WirelessOutput): Result<WirelessStatus> {
        when (output) {
            WirelessOutput.Usb -> {
                transport.queryConsole("radio off\r", { ConfigParser.parseRadioStatus(it) != null })
                transport.queryConsole("ble off\r", { ConfigParser.parseBleStatus(it) != null })
            }
            WirelessOutput.Radio24G -> {
                val text = transport.queryConsole(
                    "radio on\r",
                    { ConfigParser.parseRadioStatus(it) != null || ConfigParser.isErrorOrUsageLine(it) },
                ).getOrElse { return Result.failure(it) }
                text.lineSequence()
                    .map { it.trim() }
                    .firstOrNull { it.startsWith("output: stays USB (console):") }
                    ?.let { return Result.failure(ProtocolException(it)) }
            }
            is WirelessOutput.Ble -> {
                val slot = output.slot.coerceIn(1, 3)
                val text = transport.queryConsole(
                    "ble slot $slot\r",
                    { ConfigParser.parseBleStatus(it) != null || ConfigParser.isErrorOrUsageLine(it) },
                ).getOrElse { return Result.failure(it) }
                if (ConfigParser.isErrorOrUsageLine(text)) {
                    return Result.failure(ProtocolException("Failed to switch to BT$slot"))
                }
            }
        }
        val radio = transport.queryConsole("radio\r", { ConfigParser.parseRadioStatus(it) != null })
            .getOrNull()?.let(ConfigParser::parseRadioStatus)
        val ble = transport.queryConsole("ble\r", { ConfigParser.parseBleStatus(it) != null })
            .getOrNull()?.let(ConfigParser::parseBleStatus)
        return ConfigParser.resolveWirelessStatus(radio, ble)?.let { Result.success(it) }
            ?: Result.failure(ProtocolException("Keyboard did not report updated wireless status"))
    }

    suspend fun pairRadio(): Result<String> {
        val text = transport.queryConsole(
            "radio pair\r",
            { ConfigParser.parseRadioStatus(it) != null || it.contains("eFuse read failed") },
        ).getOrElse { return Result.failure(it) }
        if (text.contains("eFuse read failed")) {
            return Result.failure(ProtocolException("2.4 GHz pairing failed: keyboard eFuse read failed"))
        }
        val line = text.lineSequence().map { it.trim() }.firstOrNull { it.startsWith("radio: pairing") }
        return Result.success(line ?: "Started 2.4 GHz dongle pairing — replug the dongle to pair")
    }

    suspend fun pairBle(slot: Int): Result<String> {
        val s = slot.coerceIn(1, 3)
        val text = transport.queryConsole(
            "ble pair $s\r",
            { ConfigParser.parseBleStatus(it) != null || ConfigParser.isErrorOrUsageLine(it) },
        ).getOrElse { return Result.failure(it) }
        return if (text.lineSequence().any { it.trim() == "ble: pair BT$s" }) {
            Result.success("Bluetooth $s bond cleared — keyboard is now advertising for pairing")
        } else {
            Result.failure(ProtocolException("Keyboard did not confirm Bluetooth $s pairing"))
        }
    }

    suspend fun clearCrashLog(): Result<CrashLogStatus> {
        val text = transport.queryConsole(
            "crash clear\r",
            { ConfigParser.parseCrashLog(it) != null || ConfigParser.isErrorOrUsageLine(it) },
        ).getOrElse { return Result.failure(it) }
        return ConfigParser.parseCrashLog(text)?.let { Result.success(it) }
            ?: Result.failure(ProtocolException("Keyboard did not confirm crash log clear"))
    }

    suspend fun readKeymapStatus(): Result<KeymapStatus> {
        val text = transport.queryConsole(
            "keymap\r",
            { ConfigParser.parseKeymapStatus(it) != null },
        ).getOrElse { return Result.failure(it) }
        return ConfigParser.parseKeymapStatus(text)?.let { Result.success(it) }
            ?: Result.failure(ProtocolException("Keyboard did not return keymap status"))
    }

    suspend fun resetKeymap(): Result<Unit> {
        val text = transport.queryConsole(
            "keymap reset\r",
            { it.contains("storage erased, rebooting") || it.contains("erase failed:") },
            allowEof = true,
        ).getOrElse { return Result.failure(it) }
        if (text.contains("erase failed:")) {
            return Result.failure(ProtocolException(text.trim()))
        }
        return Result.success(Unit)
    }
}
