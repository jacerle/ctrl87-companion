package io.github.jacerle.ctrl87.protocol

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class ConfigParserTest {
    @Test
    fun parsesDisplayAndRejectsEchoOnly() {
        val raw = "display labels on\r\n" +
            "display: on, slot 2 level 7 speed 1 colour 4, labels on (3 slot(s) in bank B)\r\n"
        val cfg = ConfigParser.parseDisplayConfig(raw)!!
        assertTrue(cfg.on)
        assertEquals(2, cfg.slot)
        assertEquals(7, cfg.level)
        assertEquals(1, cfg.speed)
        assertEquals(ColorMode.Fixed(4), cfg.color)
        assertEquals(3, cfg.slotCount)
        assertEquals(true, cfg.labels)

        assertNull(ConfigParser.parseDisplayLabels("display labels on\r\n"))
        assertNull(ConfigParser.parseDisplayLabels("display labels off\r\n"))
    }

    @Test
    fun parsesLogoBacklightPowerBatteryAndWireless() {
        val logo = ConfigParser.parseLogoConfig(
            "logo: on, mode 3 (breathing) level 6 speed 2 colour rainbow\r\n",
        )!!
        assertTrue(logo.on)
        assertEquals(LogoMode.BREATHING, logo.mode)
        assertEquals(6, logo.level)
        assertEquals(ColorMode.Rainbow, logo.color)

        val bl = ConfigParser.parseBacklightConfig("backlight: off, level 4\r\n")!!
        assertFalse(bl.on)
        assertEquals(4, bl.level)

        val idle = ConfigParser.parseLightingIdle("backlight idle: dim 120s, off 600s, pct 25%\r\n")!!
        assertEquals(120, idle.dimSeconds)
        assertEquals(600, idle.offSeconds)
        assertEquals(25, idle.dimPercent)

        assertEquals(300, ConfigParser.parsePowerDeepSleep("power deep: 300s\r\n").getOrThrow())
        assertNull(ConfigParser.parsePowerDeepSleep("power deep: off\r\n").getOrThrow())
        assertEquals(PowerSlowMode.IDLE, ConfigParser.parsePowerSlow("power slow: idle\r\n"))

        val bat = ConfigParser.parseBattery("battery: 4120 mV (92%) charging\r\n")!!
        assertEquals(4120, bat.millivolts)
        assertEquals(92, bat.percent)
        assertEquals("charging", bat.state)

        val radio = ConfigParser.parseRadioStatus("radio: off (paired)\r\n")!!
        assertFalse(radio.active)
        assertTrue(radio.paired)

        val ble = ConfigParser.parseBleStatus("ble: BT2 connected (BT1* BT2*)\r\n")!!
        assertTrue(ble.active)
        assertEquals(2, ble.slot)
        assertEquals(setOf(1, 2), ble.bondedSlots)

        val wireless = ConfigParser.resolveWirelessStatus(radio, ble)!!
        assertEquals(WirelessOutput.Ble(2), wireless.activeOutput)
    }

    @Test
    fun parsesFirmwareInfoWithDiagAndFeatures() {
        val modern = "info\r\n" +
            "1.2.0; stack 15980/24576 free\r\n" +
            "diag: crash,logs\r\n" +
            "feat: radio,display,backlight\r\n" +
            "usb: Configured\r\n" +
            "output: USB; radio: off\r\n"
        val info = ConfigParser.parseFirmwareInfo(modern)!!
        assertEquals("1.2.0", info.version)
        assertEquals(setOf("crash", "logs"), info.diag)
        assertEquals(
            FirmwareFeatures(ble = false, radio = true, display = true, backlight = true, spectrum = false),
            info.features,
        )

        val noneInfo = ConfigParser.parseFirmwareInfo(
            "1.2.0; stack 16000/24576 free\r\ndiag: none\r\nfeat: none\r\nusb: Configured\r\n",
        )!!
        assertEquals(emptySet<String>(), noneInfo.diag)
        assertEquals(
            FirmwareFeatures(ble = false, radio = false, display = false, backlight = false, spectrum = false),
            noneInfo.features,
        )

        val legacy = ConfigParser.parseFirmwareInfo("1.1.0; stack 16000/24576 free\r\nusb: Configured\r\n")!!
        assertNull(legacy.features)
    }
}
