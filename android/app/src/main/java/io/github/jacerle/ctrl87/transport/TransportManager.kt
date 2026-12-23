package io.github.jacerle.ctrl87.transport

import android.annotation.SuppressLint
import android.app.PendingIntent
import android.bluetooth.BluetoothDevice
import android.bluetooth.BluetoothManager
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.hardware.usb.UsbDevice
import android.hardware.usb.UsbManager
import android.os.Build
import android.util.Log
import io.github.jacerle.ctrl87.protocol.ProtocolException
import io.github.jacerle.ctrl87.protocol.SpectrumMeta
import io.github.jacerle.ctrl87.protocol.SpectrumStyle
import io.github.jacerle.ctrl87.protocol.SpectrumTarget
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock

data class ConnectionState(
    val connected: Boolean = false,
    val kind: TransportKind? = null,
    val label: String = "Disconnected",
    val error: String? = null,
)

data class BondedBleDevice(
    val name: String,
    val address: String,
)

/**
 * Manages USB CDC-ACM, 2.4 GHz dongle HID, and BLE GATT transports with a single
 * mutex serializing console queries around live spectrum frames.
 */
class TransportManager(private val context: Context) {
    companion object {
        private const val TAG = "TransportManager"
        const val ACTION_USB_PERMISSION = "io.github.jacerle.ctrl87.USB_PERMISSION"
    }

    private val usbManager = context.getSystemService(Context.USB_SERVICE) as UsbManager
    private val btManager = context.getSystemService(Context.BLUETOOTH_SERVICE) as? BluetoothManager
    private val ioMutex = Mutex()
    private var activeTransport: Ctrl87Transport? = null

    private val _state = MutableStateFlow(ConnectionState())
    val state: StateFlow<ConnectionState> = _state.asStateFlow()

    private val usbReceiver = object : BroadcastReceiver() {
        override fun onReceive(ctx: Context, intent: Intent) {
            if (intent.action == UsbManager.ACTION_USB_DEVICE_DETACHED) {
                val current = activeTransport
                if (current != null && (current.kind == TransportKind.USB_CDC || current.kind == TransportKind.USB_DONGLE)) {
                    disconnect()
                }
            }
        }
    }

    init {
        val filter = IntentFilter(UsbManager.ACTION_USB_DEVICE_DETACHED)
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            context.registerReceiver(usbReceiver, filter, Context.RECEIVER_NOT_EXPORTED)
        } else {
            @Suppress("UnspecifiedRegisterReceiverFlag")
            context.registerReceiver(usbReceiver, filter)
        }
    }

    @SuppressLint("MissingPermission")
    fun listBondedBleDevices(): List<BondedBleDevice> {
        val adapter = btManager?.adapter ?: return emptyList()
        return runCatching {
            adapter.bondedDevices.orEmpty()
                .map { dev ->
                    BondedBleDevice(
                        name = dev.name?.takeIf { it.isNotBlank() } ?: dev.address,
                        address = dev.address,
                    )
                }
                .sortedWith(
                    compareByDescending<BondedBleDevice> { it.name.contains("CTRL87", ignoreCase = true) }
                        .thenBy { it.name },
                )
        }.getOrDefault(emptyList())
    }

    suspend fun connect(
        preference: TransportPreference,
        preferredBleAddress: String? = null,
    ): Result<ConnectionState> = ioMutex.withLock {
        activeTransport?.close()
        activeTransport = null

        val result = when (preference) {
            TransportPreference.USB_CDC -> connectUsb(UsbCdcTransport.VENDOR_ID, UsbCdcTransport.PRODUCT_ID) {
                UsbCdcTransport.open(usbManager, it)
            }
            TransportPreference.USB_DONGLE -> connectUsb(UsbDongleTransport.VENDOR_ID, UsbDongleTransport.PRODUCT_ID) {
                UsbDongleTransport.open(usbManager, it)
            }
            TransportPreference.BLE -> connectBle(preferredBleAddress)
            TransportPreference.AUTO -> {
                val usbCdc = findUsbDevice(UsbCdcTransport.VENDOR_ID, UsbCdcTransport.PRODUCT_ID)
                val dongle = findUsbDevice(UsbDongleTransport.VENDOR_ID, UsbDongleTransport.PRODUCT_ID)
                when {
                    usbCdc != null -> connectUsb(UsbCdcTransport.VENDOR_ID, UsbCdcTransport.PRODUCT_ID) {
                        UsbCdcTransport.open(usbManager, it)
                    }
                    dongle != null -> connectUsb(UsbDongleTransport.VENDOR_ID, UsbDongleTransport.PRODUCT_ID) {
                        UsbDongleTransport.open(usbManager, it)
                    }
                    else -> connectBle(preferredBleAddress)
                }
            }
        }

        result.fold(
            onSuccess = { transport ->
                Log.i(TAG, "Connected via ${transport.kind}: ${transport.displayName}")
                activeTransport = transport
                val next = ConnectionState(
                    connected = true,
                    kind = transport.kind,
                    label = transport.displayName,
                    error = null,
                )
                _state.value = next
                Result.success(next)
            },
            onFailure = { err ->
                Log.w(TAG, "Connect ($preference) failed: ${err.message}", err)
                val next = ConnectionState(
                    connected = false,
                    kind = null,
                    label = "Disconnected",
                    error = err.message ?: "Connection failed",
                )
                _state.value = next
                Result.failure(err)
            },
        )
    }

    fun disconnect() {
        activeTransport?.close()
        activeTransport = null
        _state.value = ConnectionState()
    }

    suspend fun queryConsole(
        cmd: String,
        isDone: (String) -> Boolean,
        allowEof: Boolean = false,
    ): Result<String> = ioMutex.withLock {
        val t = activeTransport ?: return Result.failure(ProtocolException("No keyboard connected"))
        val res = t.queryConsole(cmd, isDone, allowEof)
        if (!t.isConnected) {
            activeTransport = null
            _state.value = ConnectionState(error = "Keyboard disconnected")
        }
        res
    }

    suspend fun sendSpectrumFrame(
        style: SpectrumStyle,
        target: SpectrumTarget,
        theme: Int,
        bars: IntArray,
        meta: SpectrumMeta,
    ): Boolean = ioMutex.withLock {
        val t = activeTransport ?: return false
        val ok = t.sendSpectrumFrame(style, target, theme, bars, meta)
        if (!ok && !t.isConnected) {
            activeTransport = null
            _state.value = ConnectionState(error = "Keyboard disconnected")
        }
        ok
    }

    suspend fun clearSpectrum() = ioMutex.withLock {
        activeTransport?.clearSpectrum()
    }

    private fun findUsbDevice(vid: Int, pid: Int): UsbDevice? =
        usbManager.deviceList.values.firstOrNull { it.vendorId == vid && it.productId == pid }

    private suspend fun connectUsb(
        vid: Int,
        pid: Int,
        opener: suspend (UsbDevice) -> Result<Ctrl87Transport>,
    ): Result<Ctrl87Transport> {
        val dev = findUsbDevice(vid, pid)
            ?: return Result.failure(ProtocolException("USB device %04x:%04x not attached".format(vid, pid)))
        if (!usbManager.hasPermission(dev)) {
            val pi = PendingIntent.getBroadcast(
                context,
                0,
                Intent(ACTION_USB_PERMISSION).setPackage(context.packageName),
                PendingIntent.FLAG_IMMUTABLE,
            )
            usbManager.requestPermission(dev, pi)
            return Result.failure(ProtocolException("Grant USB permission in the prompt, then tap Connect"))
        }
        return opener(dev)
    }

    @SuppressLint("MissingPermission")
    private suspend fun connectBle(preferredAddress: String?): Result<Ctrl87Transport> {
        val adapter = btManager?.adapter
            ?: return Result.failure(ProtocolException("Bluetooth adapter unavailable"))
        if (!adapter.isEnabled) {
            return Result.failure(ProtocolException("Bluetooth is turned off"))
        }
        val bonded = runCatching { adapter.bondedDevices.orEmpty() }.getOrElse {
            return Result.failure(ProtocolException("Bluetooth Connect permission required"))
        }
        val target: BluetoothDevice = when {
            !preferredAddress.isNullOrBlank() -> bonded.firstOrNull { it.address == preferredAddress }
            else -> bonded.firstOrNull { it.name?.contains("CTRL87", ignoreCase = true) == true }
        } ?: return Result.failure(
            ProtocolException("No paired CTRL87 Bluetooth device found — pair keyboard in Android Bluetooth settings"),
        )
        return BleGattTransport.connect(context, target)
    }
}
