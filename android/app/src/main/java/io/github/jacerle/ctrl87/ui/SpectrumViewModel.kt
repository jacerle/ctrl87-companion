package io.github.jacerle.ctrl87.ui

import android.app.Application
import androidx.lifecycle.AndroidViewModel
import androidx.lifecycle.viewModelScope
import io.github.jacerle.ctrl87.Ctrl87Application
import io.github.jacerle.ctrl87.data.AudioCaptureSource
import io.github.jacerle.ctrl87.data.SpectrumSettings
import io.github.jacerle.ctrl87.protocol.BatteryStatus
import io.github.jacerle.ctrl87.protocol.FirmwareFeatures
import io.github.jacerle.ctrl87.protocol.SpectrumStyle
import io.github.jacerle.ctrl87.protocol.SpectrumTarget
import io.github.jacerle.ctrl87.service.SpectrumForegroundService
import io.github.jacerle.ctrl87.service.SpectrumRuntimeState
import io.github.jacerle.ctrl87.transport.BondedBleDevice
import io.github.jacerle.ctrl87.transport.ConnectionState
import io.github.jacerle.ctrl87.transport.TransportPreference
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.SharingStarted
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.stateIn
import kotlinx.coroutines.launch

class SpectrumViewModel(application: Application) : AndroidViewModel(application) {
    private val app = application as Ctrl87Application

    val settings: StateFlow<SpectrumSettings> = app.settings.settingsFlow.stateIn(
        viewModelScope,
        SharingStarted.WhileSubscribed(5000),
        SpectrumSettings(),
    )
    val connectionState: StateFlow<ConnectionState> = app.transportManager.state
    val runtimeState: StateFlow<SpectrumRuntimeState> = SpectrumForegroundService.runtimeState

    private val _bondedBleDevices = MutableStateFlow<List<BondedBleDevice>>(emptyList())
    val bondedBleDevices: StateFlow<List<BondedBleDevice>> = _bondedBleDevices.asStateFlow()

    private val _battery = MutableStateFlow<BatteryStatus?>(null)
    val battery: StateFlow<BatteryStatus?> = _battery.asStateFlow()

    private val _firmwareFeatures = MutableStateFlow(FirmwareFeatures.ALL)
    val firmwareFeatures: StateFlow<FirmwareFeatures> = _firmwareFeatures.asStateFlow()

    private val _statusMessage = MutableStateFlow<String?>(null)
    val statusMessage: StateFlow<String?> = _statusMessage.asStateFlow()

    init {
        refreshBondedDevices()
    }

    fun refreshBondedDevices() {
        _bondedBleDevices.value = app.transportManager.listBondedBleDevices()
    }

    fun connect() {
        viewModelScope.launch {
            val s = settings.value
            val res = app.transportManager.connect(s.transportPreference, s.selectedBleAddress)
            res.onSuccess {
                _firmwareFeatures.value = app.keyboardClient.readFirmwareInfo().getOrNull()?.features
                    ?: FirmwareFeatures.ALL
                _battery.value = app.keyboardClient.readBattery().getOrNull()
            }.onFailure { err ->
                _statusMessage.value = err.message
            }
        }
    }

    fun disconnect() {
        app.transportManager.disconnect()
        _battery.value = null
        _firmwareFeatures.value = FirmwareFeatures.ALL
    }

    fun setTransportPreference(pref: TransportPreference) {
        viewModelScope.launch { app.settings.setTransportPreference(pref) }
    }

    fun setSelectedBleAddress(address: String?) {
        viewModelScope.launch { app.settings.setSelectedBleAddress(address) }
    }

    fun setStyle(style: SpectrumStyle) {
        viewModelScope.launch { app.settings.setStyle(style) }
    }

    fun setTheme(style: SpectrumStyle, themeIndex: Int) {
        viewModelScope.launch { app.settings.setTheme(style, themeIndex) }
    }

    fun setTarget(target: SpectrumTarget) {
        viewModelScope.launch { app.settings.setTarget(target) }
    }

    fun setFps(fps: Int) {
        viewModelScope.launch { app.settings.setFps(fps) }
    }

    fun setGain(gain: Float) {
        viewModelScope.launch { app.settings.setGain(gain) }
    }

    fun setAudioSource(source: AudioCaptureSource) {
        viewModelScope.launch { app.settings.setAudioSource(source) }
    }

    fun applyQuickScreenSleep(seconds: Int?) {
        viewModelScope.launch {
            val res = app.keyboardClient.setIdleOff(seconds)
            _statusMessage.value = res.fold(
                onSuccess = {
                    if (seconds == null) "Screen idle off disabled (Never)"
                    else "Screen idle off set to ${seconds / 60} min"
                },
                onFailure = { it.message ?: "Failed to update screen sleep" },
            )
        }
    }

    fun clearStatusMessage() {
        _statusMessage.value = null
    }
}
