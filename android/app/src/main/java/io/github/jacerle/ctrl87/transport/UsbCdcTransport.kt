package io.github.jacerle.ctrl87.transport

import android.hardware.usb.UsbConstants
import android.hardware.usb.UsbDevice
import android.hardware.usb.UsbDeviceConnection
import android.hardware.usb.UsbEndpoint
import android.hardware.usb.UsbInterface
import android.hardware.usb.UsbManager
import io.github.jacerle.ctrl87.protocol.ProtocolException
import io.github.jacerle.ctrl87.protocol.SpectrumMeta
import io.github.jacerle.ctrl87.protocol.SpectrumPacket
import io.github.jacerle.ctrl87.protocol.SpectrumStyle
import io.github.jacerle.ctrl87.protocol.SpectrumTarget
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.withContext

/**
 * Direct Android USB Host CDC-ACM transport for Ctrl87 (`1209:0001`).
 * Asserts 115200 8N1 line coding and DTR|RTS, then waits 120 ms to match
 * firmware `console.rs` DTR settle delay.
 */
class UsbCdcTransport private constructor(
    private val connection: UsbDeviceConnection,
    private val commInterface: UsbInterface?,
    private val dataInterface: UsbInterface,
    private val inEndpoint: UsbEndpoint,
    private val outEndpoint: UsbEndpoint,
    override val displayName: String,
) : Ctrl87Transport {

    companion object {
        const val VENDOR_ID = 0x1209
        const val PRODUCT_ID = 0x0001
        private const val REQ_TYPE_HOST_TO_IFACE = 0x21
        private const val SET_LINE_CODING = 0x20
        private const val SET_CONTROL_LINE_STATE = 0x22

        suspend fun open(usbManager: UsbManager, device: UsbDevice): Result<UsbCdcTransport> =
            withContext(Dispatchers.IO) {
                var commIf: UsbInterface? = null
                var dataIf: UsbInterface? = null
                for (i in 0 until device.interfaceCount) {
                    val intf = device.getInterface(i)
                    when (intf.interfaceClass) {
                        UsbConstants.USB_CLASS_COMM -> if (commIf == null) commIf = intf
                        UsbConstants.USB_CLASS_CDC_DATA -> if (dataIf == null) dataIf = intf
                    }
                }
                val resolvedData = dataIf
                    ?: return@withContext Result.failure(ProtocolException("CDC data interface not found"))

                var inEp: UsbEndpoint? = null
                var outEp: UsbEndpoint? = null
                for (i in 0 until resolvedData.endpointCount) {
                    val ep = resolvedData.getEndpoint(i)
                    if (ep.type == UsbConstants.USB_ENDPOINT_XFER_BULK) {
                        if (ep.direction == UsbConstants.USB_DIR_IN) inEp = ep else outEp = ep
                    }
                }
                if (inEp == null || outEp == null) {
                    return@withContext Result.failure(ProtocolException("CDC bulk endpoints missing"))
                }

                val conn = usbManager.openDevice(device)
                    ?: return@withContext Result.failure(ProtocolException("Failed to open USB CDC device"))

                if (commIf != null) conn.claimInterface(commIf, true)
                if (!conn.claimInterface(resolvedData, true)) {
                    conn.close()
                    return@withContext Result.failure(ProtocolException("Failed to claim CDC data interface"))
                }

                // 115200 baud, 1 stop bit, no parity, 8 data bits
                val lineCoding = byteArrayOf(
                    0x00, 0xC2.toByte(), 0x01, 0x00,
                    0x00, 0x00, 0x08,
                )
                val commIdx = commIf?.id ?: 0
                conn.controlTransfer(REQ_TYPE_HOST_TO_IFACE, SET_LINE_CODING, 0, commIdx, lineCoding, lineCoding.size, 500)
                conn.controlTransfer(REQ_TYPE_HOST_TO_IFACE, SET_CONTROL_LINE_STATE, 0x03, commIdx, null, 0, 500)
                delay(120)

                // Drain any stale boot/log bytes
                val drainBuf = ByteArray(256)
                while (conn.bulkTransfer(inEp, drainBuf, drainBuf.size, 25) > 0) {
                    // discard
                }

                Result.success(
                    UsbCdcTransport(
                        connection = conn,
                        commInterface = commIf,
                        dataInterface = resolvedData,
                        inEndpoint = inEp,
                        outEndpoint = outEp,
                        displayName = device.productName?.takeIf { it.isNotBlank() } ?: "Ctrl87 (USB)",
                    ),
                )
            }
    }

    override val kind: TransportKind = TransportKind.USB_CDC
    @Volatile
    override var isConnected: Boolean = true
        private set

    override suspend fun queryConsole(
        cmd: String,
        isDone: (String) -> Boolean,
        allowEof: Boolean,
    ): Result<String> = withContext(Dispatchers.IO) {
        if (!isConnected) return@withContext Result.failure(ProtocolException("USB CDC disconnected"))
        val outBytes = cmd.encodeToByteArray()
        val written = connection.bulkTransfer(outEndpoint, outBytes, outBytes.size, 500)
        if (written < 0) {
            isConnected = false
            return@withContext Result.failure(ProtocolException("USB CDC write failed"))
        }

        val sb = StringBuilder()
        val buf = ByteArray(512)
        val deadline = System.currentTimeMillis() + 1800L
        var lastReadAt = System.currentTimeMillis()

        while (System.currentTimeMillis() < deadline) {
            val n = connection.bulkTransfer(inEndpoint, buf, buf.size, 80)
            if (n > 0) {
                sb.append(buf.decodeToString(0, n))
                lastReadAt = System.currentTimeMillis()
                val text = sb.toString()
                if (isDone(text)) {
                    return@withContext Result.success(text)
                }
            } else if (sb.isNotEmpty() && System.currentTimeMillis() - lastReadAt >= 200L) {
                break
            }
        }

        val finalText = sb.toString()
        if (finalText.isNotEmpty() || allowEof) {
            Result.success(finalText)
        } else {
            Result.failure(ProtocolException("No response over USB CDC for '${cmd.trim()}'"))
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
        val line = SpectrumPacket.formatUsbCommand(style, target, theme, bars, meta).encodeToByteArray()
        val ok = connection.bulkTransfer(outEndpoint, line, line.size, 100) >= 0
        if (!ok) isConnected = false
        ok
    }

    override suspend fun clearSpectrum() {
        withContext(Dispatchers.IO) {
            if (!isConnected) return@withContext
            val line = "display spec off\r".encodeToByteArray()
            connection.bulkTransfer(outEndpoint, line, line.size, 100)
        }
    }

    override fun close() {
        if (!isConnected) return
        isConnected = false
        runCatching {
            val commIdx = commInterface?.id ?: 0
            connection.controlTransfer(REQ_TYPE_HOST_TO_IFACE, SET_CONTROL_LINE_STATE, 0x00, commIdx, null, 0, 100)
            connection.releaseInterface(dataInterface)
            commInterface?.let { connection.releaseInterface(it) }
            connection.close()
        }
    }
}
