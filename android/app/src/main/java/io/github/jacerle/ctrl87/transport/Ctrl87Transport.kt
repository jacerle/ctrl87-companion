package io.github.jacerle.ctrl87.transport

import io.github.jacerle.ctrl87.protocol.SpectrumMeta
import io.github.jacerle.ctrl87.protocol.SpectrumStyle
import io.github.jacerle.ctrl87.protocol.SpectrumTarget

enum class TransportKind(val label: String) {
    USB_CDC("USB"),
    USB_DONGLE("2.4 GHz Dongle"),
    BLE("Bluetooth LE"),
}

enum class TransportPreference(val cliId: String, val label: String) {
    AUTO("auto", "Auto"),
    USB_CDC("usb", "USB-C"),
    USB_DONGLE("dongle", "2.4 GHz Dongle"),
    BLE("ble", "Bluetooth LE");

    companion object {
        fun fromCliId(id: String): TransportPreference =
            entries.firstOrNull { it.cliId.equals(id, ignoreCase = true) } ?: AUTO
    }
}

interface Ctrl87Transport {
    val kind: TransportKind
    val displayName: String
    val isConnected: Boolean

    suspend fun queryConsole(
        cmd: String,
        isDone: (String) -> Boolean,
        allowEof: Boolean = false,
    ): Result<String>

    suspend fun sendSpectrumFrame(
        style: SpectrumStyle,
        target: SpectrumTarget,
        theme: Int,
        bars: IntArray,
        meta: SpectrumMeta,
    ): Boolean

    suspend fun clearSpectrum()

    fun close()
}
