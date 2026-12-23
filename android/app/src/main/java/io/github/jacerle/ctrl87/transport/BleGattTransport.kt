package io.github.jacerle.ctrl87.transport

import android.annotation.SuppressLint
import android.bluetooth.BluetoothDevice
import android.bluetooth.BluetoothGatt
import android.bluetooth.BluetoothGattCallback
import android.bluetooth.BluetoothGattCharacteristic
import android.bluetooth.BluetoothGattDescriptor
import android.bluetooth.BluetoothProfile
import android.bluetooth.BluetoothStatusCodes
import android.content.Context
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.util.Log
import io.github.jacerle.ctrl87.protocol.ProtocolException
import io.github.jacerle.ctrl87.protocol.RfTunnelCodec
import io.github.jacerle.ctrl87.protocol.SpectrumMeta
import io.github.jacerle.ctrl87.protocol.SpectrumPacket
import io.github.jacerle.ctrl87.protocol.SpectrumStyle
import io.github.jacerle.ctrl87.protocol.SpectrumTarget
import java.util.UUID
import java.util.concurrent.atomic.AtomicBoolean
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.withTimeout
import kotlinx.coroutines.withTimeoutOrNull

/**
 * BLE GATT transport targeting the firmware `Ctrl87VendorService`:
 *  - Service UUID: `c8700001-7370-6563-7472-756d6374726c`
 *  - Bidirectional `io` Characteristic: `c8700002-7370-6563-7472-756d6374726c`
 *    (write + write_without_response + notify, encrypted)
 */
@SuppressLint("MissingPermission")
class BleGattTransport private constructor(
    private val gatt: BluetoothGatt,
    private val ioChar: BluetoothGattCharacteristic,
    private val rxChannel: Channel<ByteArray>,
    private val writeBusy: AtomicBoolean,
    private val connectedFlag: AtomicBoolean,
    override val displayName: String,
) : Ctrl87Transport {

    companion object {
        private const val TAG = "BleGattTransport"
        val SERVICE_UUID: UUID = UUID.fromString("c8700001-7370-6563-7472-756d6374726c")
        val IO_CHAR_UUID: UUID = UUID.fromString("c8700002-7370-6563-7472-756d6374726c")
        private val CCCD_UUID: UUID = UUID.fromString("00002902-0000-1000-8000-00805f9b34fb")
        private const val CONNECT_TIMEOUT_MS = 10_000L
        private const val QUERY_TIMEOUT_MS = 4_000L
        private const val RETRY_INTERVAL_MS = 280L
        private const val CACHE_REFRESH_DELAY_MS = 300L

        suspend fun connect(context: Context, device: BluetoothDevice): Result<BleGattTransport> {
            val ready = CompletableDeferred<Result<BleGattTransport>>()
            val rxChannel = Channel<ByteArray>(capacity = 16)
            val writeBusy = AtomicBoolean(false)
            val connectedFlag = AtomicBoolean(false)
            val discoveryStarted = AtomicBoolean(false)
            val cacheRefreshed = AtomicBoolean(false)
            val cccdStarted = AtomicBoolean(false)
            val mainHandler = Handler(Looper.getMainLooper())
            var ioCharRef: BluetoothGattCharacteristic? = null

            val name = runCatching { device.name }.getOrNull()?.takeIf { it.isNotBlank() } ?: device.address

            val callback = object : BluetoothGattCallback() {
                override fun onConnectionStateChange(gatt: BluetoothGatt, status: Int, newState: Int) {
                    if (newState == BluetoothProfile.STATE_CONNECTED && status == BluetoothGatt.GATT_SUCCESS) {
                        connectedFlag.set(true)
                        if (!gatt.requestMtu(64) && discoveryStarted.compareAndSet(false, true)) {
                            gatt.discoverServices()
                        }
                    } else if (newState == BluetoothProfile.STATE_DISCONNECTED) {
                        connectedFlag.set(false)
                        writeBusy.set(false)
                        rxChannel.close()
                        if (!ready.isCompleted) {
                            ready.complete(Result.failure(ProtocolException("BLE disconnected (status $status)")))
                        }
                    }
                }

                override fun onMtuChanged(gatt: BluetoothGatt, mtu: Int, status: Int) {
                    if (ready.isCompleted) return
                    if (mtu < 35) {
                        ready.complete(
                            Result.failure(
                                ProtocolException("BLE ATT MTU ($mtu) too small for 32-byte Ctrl87 frames (need >= 35)"),
                            ),
                        )
                        gatt.disconnect()
                        return
                    }
                    if (discoveryStarted.compareAndSet(false, true)) {
                        gatt.discoverServices()
                    }
                }

                override fun onServicesDiscovered(gatt: BluetoothGatt, status: Int) {
                    if (ready.isCompleted) return
                    if (status != BluetoothGatt.GATT_SUCCESS) {
                        ready.complete(Result.failure(ProtocolException("BLE service discovery failed ($status)")))
                        return
                    }
                    val service = gatt.getService(SERVICE_UUID)
                    val ioChar = service?.getCharacteristic(IO_CHAR_UUID)
                    if (ioChar == null) {
                        val uuids = gatt.services.joinToString { it.uuid.toString() }
                        Log.w(TAG, "Vendor service $SERVICE_UUID not in GATT table (refreshed=${cacheRefreshed.get()}): [$uuids]")
                        if (cacheRefreshed.compareAndSet(false, true) && refreshDeviceCache(gatt)) {
                            Log.i(TAG, "Refreshed Android GATT cache; re-running discoverServices()")
                            mainHandler.postDelayed({
                                if (connectedFlag.get() && !ready.isCompleted) {
                                    gatt.discoverServices()
                                }
                            }, CACHE_REFRESH_DELAY_MS)
                            return
                        }
                        ready.complete(
                            Result.failure(
                                ProtocolException(
                                    "Ctrl87 BLE vendor service not found — update keyboard firmware to enable BLE control",
                                ),
                            ),
                        )
                        return
                    }
                    if (!cccdStarted.compareAndSet(false, true)) return
                    ioCharRef = ioChar
                    gatt.setCharacteristicNotification(ioChar, true)
                    val cccd = ioChar.getDescriptor(CCCD_UUID)
                    if (cccd != null) {
                        writeCccd(gatt, cccd)
                    } else {
                        ready.complete(
                            Result.success(
                                BleGattTransport(gatt, ioChar, rxChannel, writeBusy, connectedFlag, "BLE: $name"),
                            ),
                        )
                    }
                }

                override fun onDescriptorWrite(
                    gatt: BluetoothGatt,
                    descriptor: BluetoothGattDescriptor,
                    status: Int,
                ) {
                    if (descriptor.uuid == CCCD_UUID && !ready.isCompleted) {
                        val ch = ioCharRef
                        if (status == BluetoothGatt.GATT_SUCCESS && ch != null) {
                            ready.complete(
                                Result.success(
                                    BleGattTransport(gatt, ch, rxChannel, writeBusy, connectedFlag, "BLE: $name"),
                                ),
                            )
                        } else {
                            ready.complete(Result.failure(ProtocolException("BLE notify subscription failed ($status)")))
                        }
                    }
                }

                override fun onCharacteristicWrite(
                    gatt: BluetoothGatt,
                    characteristic: BluetoothGattCharacteristic,
                    status: Int,
                ) {
                    writeBusy.set(false)
                }

                @Deprecated("Deprecated in API 33")
                override fun onCharacteristicChanged(
                    gatt: BluetoothGatt,
                    characteristic: BluetoothGattCharacteristic,
                ) {
                    if (Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU && characteristic.uuid == IO_CHAR_UUID) {
                        @Suppress("DEPRECATION")
                        characteristic.value?.let { rxChannel.trySend(it.copyOf()) }
                    }
                }

                override fun onCharacteristicChanged(
                    gatt: BluetoothGatt,
                    characteristic: BluetoothGattCharacteristic,
                    value: ByteArray,
                ) {
                    if (characteristic.uuid == IO_CHAR_UUID) {
                        rxChannel.trySend(value.copyOf())
                    }
                }
            }

            val gatt = device.connectGatt(context, false, callback, BluetoothDevice.TRANSPORT_LE)
                ?: return Result.failure(ProtocolException("connectGatt returned null"))

            return try {
                withTimeout(CONNECT_TIMEOUT_MS) { ready.await() }.also { result ->
                    if (result.isFailure) {
                        gatt.disconnect()
                        gatt.close()
                    }
                }
            } catch (_: Throwable) {
                gatt.disconnect()
                gatt.close()
                Result.failure(ProtocolException("BLE connection timed out"))
            }
        }

        private fun refreshDeviceCache(gatt: BluetoothGatt): Boolean = runCatching {
            val method = gatt.javaClass.getMethod("refresh")
            (method.invoke(gatt) as? Boolean) == true
        }.getOrDefault(false)

        private fun writeCccd(gatt: BluetoothGatt, descriptor: BluetoothGattDescriptor) {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
                gatt.writeDescriptor(descriptor, BluetoothGattDescriptor.ENABLE_NOTIFICATION_VALUE)
            } else {
                @Suppress("DEPRECATION")
                descriptor.value = BluetoothGattDescriptor.ENABLE_NOTIFICATION_VALUE
                @Suppress("DEPRECATION")
                gatt.writeDescriptor(descriptor)
            }
        }
    }

    override val kind: TransportKind = TransportKind.BLE
    override val isConnected: Boolean get() = connectedFlag.get()

    private fun writeFrame(frame: ByteArray, withResponse: Boolean): Boolean {
        if (!isConnected) return false
        if (!writeBusy.compareAndSet(false, true)) {
            return false
        }
        val writeType = if (withResponse) {
            BluetoothGattCharacteristic.WRITE_TYPE_DEFAULT
        } else {
            BluetoothGattCharacteristic.WRITE_TYPE_NO_RESPONSE
        }
        val ok = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            gatt.writeCharacteristic(ioChar, frame, writeType) == BluetoothStatusCodes.SUCCESS
        } else {
            @Suppress("DEPRECATION")
            ioChar.writeType = writeType
            @Suppress("DEPRECATION")
            ioChar.value = frame
            @Suppress("DEPRECATION")
            gatt.writeCharacteristic(ioChar)
        }
        if (!ok) writeBusy.set(false)
        return ok
    }

    override suspend fun queryConsole(
        cmd: String,
        isDone: (String) -> Boolean,
        allowEof: Boolean,
    ): Result<String> {
        if (!isConnected) return Result.failure(ProtocolException("BLE disconnected"))
        // Drain stale notifications before starting a new command
        while (rxChannel.tryReceive().isSuccess) {
            // discard
        }

        val deadline = System.currentTimeMillis() + QUERY_TIMEOUT_MS
        return RfTunnelCodec.query(cmd, isDone) { request, accept ->
            while (System.currentTimeMillis() < deadline && isConnected) {
                writeBusy.set(false)
                if (!writeFrame(request, withResponse = false)) {
                    writeFrame(request, withResponse = true)
                }
                val retryAt = minOf(System.currentTimeMillis() + RETRY_INTERVAL_MS, deadline)
                while (System.currentTimeMillis() < retryAt && isConnected) {
                    val waitMs = (retryAt - System.currentTimeMillis()).coerceAtLeast(10L)
                    val frame = withTimeoutOrNull(waitMs) { rxChannel.receiveCatching().getOrNull() }
                    if (frame != null && accept(frame)) {
                        return@query frame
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
    ): Boolean {
        if (!isConnected) return false
        val frame = SpectrumPacket.encodeBinaryFrame(style, target, theme, bars, meta)
        // Fire-and-forget: if a previous GATT write is still in flight, skip this frame
        // rather than queueing stale audio latency.
        writeFrame(frame, withResponse = false)
        return isConnected
    }

    override suspend fun clearSpectrum() {
        if (!isConnected) return
        val frame = SpectrumPacket.encodeBinaryFrame(
            style = SpectrumStyle.VU,
            target = SpectrumTarget.BOTH,
            theme = 0,
            bars = IntArray(SpectrumPacket.BANDS),
            meta = SpectrumMeta(),
            clear = true,
        )
        writeBusy.set(false)
        writeFrame(frame, withResponse = false)
    }

    override fun close() {
        connectedFlag.set(false)
        writeBusy.set(false)
        rxChannel.close()
        runCatching {
            gatt.disconnect()
            gatt.close()
        }
    }
}
