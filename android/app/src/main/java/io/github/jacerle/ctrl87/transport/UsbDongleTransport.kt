package io.github.jacerle.ctrl87.transport

import android.hardware.usb.UsbConstants
import android.hardware.usb.UsbDevice
import android.hardware.usb.UsbDeviceConnection
import android.hardware.usb.UsbEndpoint
import android.hardware.usb.UsbInterface
import android.hardware.usb.UsbManager
import io.github.jacerle.ctrl87.protocol.ProtocolException
import io.github.jacerle.ctrl87.protocol.RfTunnelCodec
import io.github.jacerle.ctrl87.protocol.SpectrumMeta
import io.github.jacerle.ctrl87.protocol.SpectrumPacket
import io.github.jacerle.ctrl87.protocol.SpectrumStyle
import io.github.jacerle.ctrl87.protocol.SpectrumTarget
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext

/**
 * Android USB Host transport for the Ctrl87 2.4 GHz dongle (`36B0:2002`, HID interface 1).
 * Carries 32-byte `AA C0` chunked console frames and fire-and-forget 32-byte `AA C1` spectrum frames.
 */
class UsbDongleTransport private constructor(
    private val connection: UsbDeviceConnection,
    private val hidInterface: UsbInterface,
    private val inEndpoint: UsbEndpoint,
    private val outEndpoint: UsbEndpoint,
    override val displayName: String,
) : Ctrl87Transport {

    companion object {
        const val VENDOR_ID = 0x36B0
        const val PRODUCT_ID = 0x2002
        const val INTERFACE_INDEX = 1
        private const val QUERY_TIMEOUT_MS = 4000L
        private const val RETRY_INTERVAL_MS = 250L

        suspend fun open(usbManager: UsbManager, device: UsbDevice): Result<UsbDongleTransport> =
            withContext(Dispatchers.IO) {
                if (device.interfaceCount <= INTERFACE_INDEX) {
                    return@withContext Result.failure(ProtocolException("Dongle vendor interface 1 missing"))
                }
                val intf = device.getInterface(INTERFACE_INDEX)
                var inEp: UsbEndpoint? = null
                var outEp: UsbEndpoint? = null
                for (i in 0 until intf.endpointCount) {
                    val ep = intf.getEndpoint(i)
                    if (ep.direction == UsbConstants.USB_DIR_IN) inEp = ep else outEp = ep
                }
                if (inEp == null || outEp == null) {
                    return@withContext Result.failure(ProtocolException("Dongle interrupt endpoints missing"))
                }
                val conn = usbManager.openDevice(device)
                    ?: return@withContext Result.failure(ProtocolException("Failed to open 2.4 GHz dongle"))
                if (!conn.claimInterface(intf, true)) {
                    conn.close()
                    return@withContext Result.failure(ProtocolException("Failed to claim dongle vendor interface"))
                }

                // Drain any pending unsolicited reports
                val drain = ByteArray(RfTunnelCodec.FRAME_LEN)
                while (conn.bulkTransfer(inEp, drain, drain.size, 10) > 0) {
                    // discard
                }

                Result.success(
                    UsbDongleTransport(
                        connection = conn,
                        hidInterface = intf,
                        inEndpoint = inEp,
                        outEndpoint = outEp,
                        displayName = device.productName?.takeIf { it.isNotBlank() } ?: "Ctrl87 (2.4 GHz)",
                    ),
                )
            }
    }

    override val kind: TransportKind = TransportKind.USB_DONGLE
    @Volatile
    override var isConnected: Boolean = true
        private set

    override suspend fun queryConsole(
        cmd: String,
        isDone: (String) -> Boolean,
        allowEof: Boolean,
    ): Result<String> = withContext(Dispatchers.IO) {
        if (!isConnected) return@withContext Result.failure(ProtocolException("2.4 GHz dongle disconnected"))
        val deadline = System.currentTimeMillis() + QUERY_TIMEOUT_MS
        val rxBuf = ByteArray(RfTunnelCodec.FRAME_LEN)

        RfTunnelCodec.query(cmd, isDone) { request, accept ->
            while (System.currentTimeMillis() < deadline) {
                val written = connection.bulkTransfer(outEndpoint, request, request.size, 120)
                if (written < 0) {
                    isConnected = false
                    return@query null
                }
                val retryAt = minOf(System.currentTimeMillis() + RETRY_INTERVAL_MS, deadline)
                while (System.currentTimeMillis() < retryAt) {
                    val waitMs = (retryAt - System.currentTimeMillis()).coerceIn(5L, 50L).toInt()
                    val n = connection.bulkTransfer(inEndpoint, rxBuf, rxBuf.size, waitMs)
                    if (n >= 4 && accept(rxBuf)) {
                        return@query rxBuf.copyOf()
                    }
                }
            }
            null
        }
    }

    override suspend fun sendSpectrumFrame(
        style: SpectrumStyle,
        target: SpectrumTarget,
        theme: Int,
        bars: IntArray,
        meta: SpectrumMeta,
    ): Boolean = withContext(Dispatchers.IO) {
        if (!isConnected) return@withContext false
        val frame = SpectrumPacket.encodeBinaryFrame(style, target, theme, bars, meta)
        val ok = connection.bulkTransfer(outEndpoint, frame, frame.size, 80) >= 0
        if (!ok) isConnected = false
        ok
    }

    override suspend fun clearSpectrum() {
        withContext(Dispatchers.IO) {
            if (!isConnected) return@withContext
            val frame = SpectrumPacket.encodeBinaryFrame(
                style = SpectrumStyle.VU,
                target = SpectrumTarget.BOTH,
                theme = 0,
                bars = IntArray(SpectrumPacket.BANDS),
                meta = SpectrumMeta(),
                clear = true,
            )
            connection.bulkTransfer(outEndpoint, frame, frame.size, 80)
        }
    }

    override fun close() {
        if (!isConnected) return
        isConnected = false
        runCatching {
            connection.releaseInterface(hidInterface)
            connection.close()
        }
    }
}
