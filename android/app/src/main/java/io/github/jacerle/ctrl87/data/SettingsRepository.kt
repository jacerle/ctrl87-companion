package io.github.jacerle.ctrl87.data

import android.content.Context
import androidx.datastore.core.DataStore
import androidx.datastore.preferences.core.Preferences
import androidx.datastore.preferences.core.edit
import androidx.datastore.preferences.core.floatPreferencesKey
import androidx.datastore.preferences.core.intPreferencesKey
import androidx.datastore.preferences.core.stringPreferencesKey
import androidx.datastore.preferences.preferencesDataStore
import io.github.jacerle.ctrl87.protocol.SpectrumStyle
import io.github.jacerle.ctrl87.protocol.SpectrumTarget
import io.github.jacerle.ctrl87.transport.TransportPreference
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.map

private val Context.dataStore: DataStore<Preferences> by preferencesDataStore(name = "ctrl87_prefs")

enum class AudioCaptureSource(
    val cliId: String,
    val label: String,
    val description: String,
) {
    OUTPUT_MIX(
        cliId = "output_mix",
        label = "Audio Output",
        description = "System audio mix — no screen share prompt",
    ),
    MICROPHONE(
        cliId = "mic",
        label = "Microphone",
        description = "Phone microphone — no screen share prompt",
    ),
    PLAYBACK_CAPTURE(
        cliId = "playback",
        label = "Playback Capture",
        description = "Full PCM capture — requires Android screen-share consent",
    );

    companion object {
        fun fromCliId(id: String): AudioCaptureSource =
            entries.firstOrNull { it.cliId == id } ?: OUTPUT_MIX
    }
}

data class SpectrumSettings(
    val style: SpectrumStyle = SpectrumStyle.VU,
    val target: SpectrumTarget = SpectrumTarget.BOTH,
    val fps: Int = 30,
    val gain: Float = 1.0f,
    val themes: Map<SpectrumStyle, Int> = emptyMap(),
    val transportPreference: TransportPreference = TransportPreference.AUTO,
    val selectedBleAddress: String? = null,
    val audioSource: AudioCaptureSource = AudioCaptureSource.OUTPUT_MIX,
) {
    fun themeFor(style: SpectrumStyle): Int =
        (themes[style] ?: 0).coerceIn(0, (style.themes.size - 1).coerceAtLeast(0))
}

class SettingsRepository(private val context: Context) {
    private object Keys {
        val STYLE = stringPreferencesKey("spectrum_style")
        val TARGET = stringPreferencesKey("spectrum_target")
        val FPS = intPreferencesKey("spectrum_fps")
        val GAIN = floatPreferencesKey("spectrum_gain")
        val TRANSPORT = stringPreferencesKey("transport_preference")
        val BLE_ADDR = stringPreferencesKey("selected_ble_address")
        val AUDIO_SOURCE = stringPreferencesKey("audio_capture_source")

        fun themeKey(style: SpectrumStyle) = intPreferencesKey("theme_${style.cliId}")
    }

    val settingsFlow: Flow<SpectrumSettings> = context.dataStore.data.map { prefs ->
        val themeMap = SpectrumStyle.entries.associateWith { style ->
            prefs[Keys.themeKey(style)] ?: 0
        }
        SpectrumSettings(
            style = SpectrumStyle.fromCliId(prefs[Keys.STYLE] ?: SpectrumStyle.VU.cliId),
            target = SpectrumTarget.fromCliId(prefs[Keys.TARGET] ?: SpectrumTarget.BOTH.cliId),
            fps = (prefs[Keys.FPS] ?: 30).coerceIn(5, 50),
            gain = (prefs[Keys.GAIN] ?: 1.0f).coerceIn(0.2f, 3.0f),
            themes = themeMap,
            transportPreference = TransportPreference.fromCliId(
                prefs[Keys.TRANSPORT] ?: TransportPreference.AUTO.cliId,
            ),
            selectedBleAddress = prefs[Keys.BLE_ADDR],
            audioSource = AudioCaptureSource.fromCliId(
                prefs[Keys.AUDIO_SOURCE] ?: AudioCaptureSource.OUTPUT_MIX.cliId,
            ),
        )
    }

    suspend fun setStyle(style: SpectrumStyle) {
        context.dataStore.edit { it[Keys.STYLE] = style.cliId }
    }

    suspend fun setTarget(target: SpectrumTarget) {
        context.dataStore.edit { it[Keys.TARGET] = target.cliId }
    }

    suspend fun setTheme(style: SpectrumStyle, themeIndex: Int) {
        context.dataStore.edit { it[Keys.themeKey(style)] = themeIndex.coerceAtLeast(0) }
    }

    suspend fun setFps(fps: Int) {
        context.dataStore.edit { it[Keys.FPS] = fps.coerceIn(5, 50) }
    }

    suspend fun setGain(gain: Float) {
        context.dataStore.edit { it[Keys.GAIN] = gain.coerceIn(0.2f, 3.0f) }
    }

    suspend fun setTransportPreference(pref: TransportPreference) {
        context.dataStore.edit { it[Keys.TRANSPORT] = pref.cliId }
    }

    suspend fun setSelectedBleAddress(address: String?) {
        context.dataStore.edit { prefs ->
            if (address == null) prefs.remove(Keys.BLE_ADDR) else prefs[Keys.BLE_ADDR] = address
        }
    }

    suspend fun setAudioSource(source: AudioCaptureSource) {
        context.dataStore.edit { it[Keys.AUDIO_SOURCE] = source.cliId }
    }
}
