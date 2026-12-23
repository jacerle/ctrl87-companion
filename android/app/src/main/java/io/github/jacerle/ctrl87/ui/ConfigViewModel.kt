package io.github.jacerle.ctrl87.ui

import android.app.Application
import androidx.lifecycle.AndroidViewModel
import androidx.lifecycle.viewModelScope
import io.github.jacerle.ctrl87.Ctrl87Application
import io.github.jacerle.ctrl87.protocol.ColorMode
import io.github.jacerle.ctrl87.protocol.KeyboardConfig
import io.github.jacerle.ctrl87.protocol.KeymapStatus
import io.github.jacerle.ctrl87.protocol.LogoMode
import io.github.jacerle.ctrl87.protocol.PowerSlowMode
import io.github.jacerle.ctrl87.protocol.WirelessOutput
import io.github.jacerle.ctrl87.transport.ConnectionState
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.launch

data class ConfigUiState(
    val loading: Boolean = false,
    val config: KeyboardConfig? = null,
    val keymapStatus: KeymapStatus? = null,
    val message: String? = null,
    val error: String? = null,
)

class ConfigViewModel(application: Application) : AndroidViewModel(application) {
    private val app = application as Ctrl87Application
    private val client = app.keyboardClient

    val connectionState: StateFlow<ConnectionState> = app.transportManager.state

    private val _uiState = MutableStateFlow(ConfigUiState())
    val uiState: StateFlow<ConfigUiState> = _uiState.asStateFlow()

    fun refresh() {
        viewModelScope.launch {
            _uiState.value = _uiState.value.copy(loading = true, error = null)
            val res = client.readFullConfig()
            val km = client.readKeymapStatus().getOrNull()
            res.fold(
                onSuccess = { cfg ->
                    _uiState.value = _uiState.value.copy(
                        loading = false,
                        config = cfg,
                        keymapStatus = km,
                        error = null,
                    )
                },
                onFailure = { err ->
                    _uiState.value = _uiState.value.copy(
                        loading = false,
                        error = err.message ?: "Failed to read keyboard configuration",
                    )
                },
            )
        }
    }

    fun clearBanner() {
        _uiState.value = _uiState.value.copy(message = null, error = null)
    }

    fun setDisplayOn(on: Boolean) = mutate {
        client.setDisplayOn(on).map { cfg -> it.copy(display = cfg) }
    }

    fun setDisplaySlot(slot: Int) = mutate {
        client.setDisplaySlot(slot).map { cfg -> it.copy(display = cfg) }
    }

    fun setDisplayLevel(level: Int) = mutate {
        client.setDisplayLevel(level).map { cfg -> it.copy(display = cfg) }
    }

    fun setDisplaySpeed(firmwareSpeed: Int) = mutate {
        client.setDisplaySpeed(firmwareSpeed).map { cfg -> it.copy(display = cfg) }
    }

    fun setDisplayColor(color: ColorMode) = mutate {
        client.setDisplayColor(color).map { cfg -> it.copy(display = cfg) }
    }

    fun setDisplayLabels(on: Boolean) = mutate {
        client.setDisplayLabels(on).map { cfg -> it.copy(display = cfg) }
    }

    fun setLogoOn(on: Boolean) = mutate {
        client.setLogoOn(on).map { cfg -> it.copy(logo = cfg) }
    }

    fun setLogoMode(mode: LogoMode) = mutate {
        client.setLogoMode(mode).map { cfg -> it.copy(logo = cfg) }
    }

    fun setLogoLevel(level: Int) = mutate {
        client.setLogoLevel(level).map { cfg -> it.copy(logo = cfg) }
    }

    fun setLogoSpeed(firmwareSpeed: Int) = mutate {
        client.setLogoSpeed(firmwareSpeed).map { cfg -> it.copy(logo = cfg) }
    }

    fun setLogoColor(color: ColorMode) = mutate {
        client.setLogoColor(color).map { cfg -> it.copy(logo = cfg) }
    }

    fun setBacklightOn(on: Boolean) = mutate {
        client.setBacklightOn(on).map { cfg -> it.copy(backlight = cfg) }
    }

    fun setBacklightLevel(level: Int) = mutate {
        client.setBacklightLevel(level).map { cfg -> it.copy(backlight = cfg) }
    }

    fun setPowerDeep(seconds: Int?) = mutate {
        client.setPowerDeep(seconds).map { secs ->
            it.copy(power = (it.power ?: io.github.jacerle.ctrl87.protocol.PowerConfig()).copy(deepSleepSeconds = secs))
        }
    }

    fun setPowerSlow(mode: PowerSlowMode) = mutate {
        client.setPowerSlow(mode).map { m ->
            it.copy(power = (it.power ?: io.github.jacerle.ctrl87.protocol.PowerConfig()).copy(slowMode = m))
        }
    }

    fun setIdleDim(seconds: Int?) = mutate {
        client.setIdleDim(seconds).map { idle ->
            it.copy(power = (it.power ?: io.github.jacerle.ctrl87.protocol.PowerConfig()).copy(idle = idle))
        }
    }

    fun setIdleOff(seconds: Int?) = mutate {
        client.setIdleOff(seconds).map { idle ->
            it.copy(power = (it.power ?: io.github.jacerle.ctrl87.protocol.PowerConfig()).copy(idle = idle))
        }
    }

    fun setIdlePct(percent: Int) = mutate {
        client.setIdlePct(percent).map { idle ->
            it.copy(power = (it.power ?: io.github.jacerle.ctrl87.protocol.PowerConfig()).copy(idle = idle))
        }
    }

    fun setWirelessOutput(output: WirelessOutput) = mutate {
        client.setWirelessOutput(output).map { w -> it.copy(wireless = w) }
    }

    fun pairRadio() {
        viewModelScope.launch {
            client.pairRadio().fold(
                onSuccess = { msg -> _uiState.value = _uiState.value.copy(message = msg, error = null) },
                onFailure = { err -> _uiState.value = _uiState.value.copy(error = err.message) },
            )
        }
    }

    fun pairBle(slot: Int) {
        viewModelScope.launch {
            client.pairBle(slot).fold(
                onSuccess = { msg -> _uiState.value = _uiState.value.copy(message = msg, error = null) },
                onFailure = { err -> _uiState.value = _uiState.value.copy(error = err.message) },
            )
        }
    }

    fun clearCrashLog() = mutate {
        client.clearCrashLog().map { crash -> it.copy(crashLog = crash) }
    }

    fun resetKeymap() {
        viewModelScope.launch {
            client.resetKeymap().fold(
                onSuccess = {
                    _uiState.value = _uiState.value.copy(
                        message = "Keymap & Vial storage erased — keyboard is rebooting",
                        error = null,
                    )
                },
                onFailure = { err -> _uiState.value = _uiState.value.copy(error = err.message) },
            )
        }
    }

    private fun mutate(block: suspend (KeyboardConfig) -> Result<KeyboardConfig>) {
        val current = _uiState.value.config ?: KeyboardConfig()
        viewModelScope.launch {
            block(current).fold(
                onSuccess = { updated ->
                    _uiState.value = _uiState.value.copy(config = updated, error = null)
                },
                onFailure = { err ->
                    _uiState.value = _uiState.value.copy(error = err.message ?: "Command failed")
                },
            )
        }
    }
}
