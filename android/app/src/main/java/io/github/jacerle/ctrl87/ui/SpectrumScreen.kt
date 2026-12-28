package io.github.jacerle.ctrl87.ui

import androidx.compose.foundation.Canvas
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.Card
import androidx.compose.material3.FilterChip
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.SegmentedButton
import androidx.compose.material3.SegmentedButtonDefaults
import androidx.compose.material3.SingleChoiceSegmentedButtonRow
import androidx.compose.material3.Slider
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import io.github.jacerle.ctrl87.data.AudioCaptureSource
import io.github.jacerle.ctrl87.protocol.SpectrumPacket
import io.github.jacerle.ctrl87.protocol.SpectrumStyle
import io.github.jacerle.ctrl87.protocol.SpectrumTarget
import io.github.jacerle.ctrl87.service.SpectrumRuntimeState
import io.github.jacerle.ctrl87.transport.TransportPreference
import kotlin.math.roundToInt
import kotlinx.coroutines.flow.StateFlow

@OptIn(ExperimentalLayoutApi::class)
@Composable
fun SpectrumScreen(
    viewModel: SpectrumViewModel,
    onStartSpectrum: (AudioCaptureSource) -> Unit,
    onStopSpectrum: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val settings by viewModel.settings.collectAsStateWithLifecycle()
    val conn by viewModel.connectionState.collectAsStateWithLifecycle()
    val bondedBle by viewModel.bondedBleDevices.collectAsStateWithLifecycle()
    val battery by viewModel.battery.collectAsStateWithLifecycle()
    val features by viewModel.firmwareFeatures.collectAsStateWithLifecycle()
    val statusMsg by viewModel.statusMessage.collectAsStateWithLifecycle()
    val spectrumAvailable = !conn.connected || (features.spectrum && (features.display || features.backlight))

    Column(
        modifier = modifier
            .fillMaxSize()
            .verticalScroll(rememberScrollState())
            .padding(16.dp),
        verticalArrangement = Arrangement.spacedBy(16.dp),
    ) {
        // Connection Card
        Card(modifier = Modifier.fillMaxWidth()) {
            Column(
                modifier = Modifier.padding(16.dp),
                verticalArrangement = Arrangement.spacedBy(12.dp),
            ) {
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.SpaceBetween,
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Column(modifier = Modifier.weight(1f)) {
                        Text(
                            text = if (conn.connected) conn.label else "Not Connected",
                            style = MaterialTheme.typography.titleMedium,
                        )
                        battery?.let { bat ->
                            Text(
                                text = "Battery: ${bat.percent}% (${bat.millivolts} mV, ${bat.state})",
                                style = MaterialTheme.typography.bodySmall,
                                color = MaterialTheme.colorScheme.onSurfaceVariant,
                            )
                        }
                        conn.error?.let { err ->
                            Text(
                                text = err,
                                style = MaterialTheme.typography.bodySmall,
                                color = MaterialTheme.colorScheme.error,
                            )
                        }
                    }
                    if (conn.connected) {
                        OutlinedButton(onClick = { viewModel.disconnect() }) {
                            Text("Disconnect")
                        }
                    } else {
                        Button(onClick = {
                            viewModel.refreshBondedDevices()
                            viewModel.connect()
                        }) {
                            Text("Connect")
                        }
                    }
                }

                FlowRow(
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                    verticalArrangement = Arrangement.spacedBy(4.dp),
                ) {
                    TransportPreference.entries.forEach { pref ->
                        FilterChip(
                            selected = settings.transportPreference == pref,
                            onClick = { viewModel.setTransportPreference(pref) },
                            label = { Text(pref.label) },
                        )
                    }
                }

                if (settings.transportPreference == TransportPreference.BLE ||
                    settings.transportPreference == TransportPreference.AUTO
                ) {
                    val selectedIdx = bondedBle.indexOfFirst { it.address == settings.selectedBleAddress }
                    val selectedName = bondedBle.getOrNull(selectedIdx)?.name
                        ?: "Auto-detect paired CTRL87"
                    val options = buildList {
                        add("Auto-detect paired CTRL87")
                        bondedBle.forEach { dev -> add("${dev.name} (${dev.address})") }
                    }
                    SelectorField(
                        label = "Bluetooth Device",
                        selectedText = selectedName,
                        options = options,
                        selectedIndex = if (selectedIdx >= 0) selectedIdx + 1 else 0,
                        onOpen = { viewModel.refreshBondedDevices() },
                        onSelect = { idx ->
                            val addr = if (idx == 0) null else bondedBle.getOrNull(idx - 1)?.address
                            viewModel.setSelectedBleAddress(addr)
                        },
                    )
                }
            }
        }

        // Live Spectrum Control & Preview Card
        Card(modifier = Modifier.fillMaxWidth()) {
            Column(
                modifier = Modifier.padding(16.dp),
                verticalArrangement = Arrangement.spacedBy(12.dp),
            ) {
                LiveSpectrumPreviewSection(
                    runtimeState = viewModel.runtimeState,
                    styleLabel = settings.style.label,
                    audioSource = settings.audioSource,
                    enabled = spectrumAvailable,
                    disabledReason = if (!spectrumAvailable) {
                        "Disabled in this firmware build (feat-spectrum is turned off)"
                    } else {
                        null
                    },
                    onStart = { onStartSpectrum(settings.audioSource) },
                    onStop = onStopSpectrum,
                )

                SelectorField(
                    label = "Audio Source",
                    selectedText = settings.audioSource.label,
                    options = AudioCaptureSource.entries.map { "${it.label} — ${it.description}" },
                    selectedIndex = AudioCaptureSource.entries.indexOf(settings.audioSource),
                    enabled = spectrumAvailable,
                    onSelect = { idx ->
                        AudioCaptureSource.entries.getOrNull(idx)?.let { viewModel.setAudioSource(it) }
                    },
                )

                Text("Visualizer", style = MaterialTheme.typography.labelLarge)
                FlowRow(
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                    verticalArrangement = Arrangement.spacedBy(6.dp),
                ) {
                    SpectrumStyle.entries.forEach { style ->
                        FilterChip(
                            selected = settings.style == style,
                            enabled = spectrumAvailable,
                            onClick = { viewModel.setStyle(style) },
                            label = { Text(style.label) },
                        )
                    }
                }

                // Per-style theme picker
                val themes = settings.style.themes
                val activeThemeIdx = settings.themeFor(settings.style)
                SelectorField(
                    label = "Colour Theme (${settings.style.label})",
                    selectedText = themes.getOrElse(activeThemeIdx) { "Default" },
                    options = themes,
                    selectedIndex = activeThemeIdx,
                    enabled = spectrumAvailable,
                    onSelect = { idx -> viewModel.setTheme(settings.style, idx) },
                )

                Text("Output Target", style = MaterialTheme.typography.labelLarge)
                SingleChoiceSegmentedButtonRow(modifier = Modifier.fillMaxWidth()) {
                    SpectrumTarget.entries.forEachIndexed { idx, target ->
                        val targetEnabled = spectrumAvailable && when (target) {
                            SpectrumTarget.SCREEN -> !conn.connected || features.display
                            SpectrumTarget.KEYS -> !conn.connected || features.backlight
                            SpectrumTarget.BOTH -> !conn.connected || (features.display && features.backlight)
                        }
                        SegmentedButton(
                            selected = settings.target == target,
                            enabled = targetEnabled,
                            onClick = { viewModel.setTarget(target) },
                            shape = SegmentedButtonDefaults.itemShape(idx, SpectrumTarget.entries.size),
                        ) {
                            Text(target.label)
                        }
                    }
                }

                Column {
                    Text(
                        text = "Frame Rate: ${settings.fps} fps" +
                            if (conn.kind?.name == "BLE" && settings.fps > 25) " (capped to 25 over BLE)" else "",
                        style = MaterialTheme.typography.bodyMedium,
                    )
                    Slider(
                        value = settings.fps.toFloat(),
                        enabled = spectrumAvailable,
                        onValueChange = { viewModel.setFps(it.roundToInt()) },
                        valueRange = 5f..50f,
                    )
                }

                Column {
                    Text(
                        text = "Input Gain: ${"%.1fx".format(settings.gain)}",
                        style = MaterialTheme.typography.bodyMedium,
                    )
                    Slider(
                        value = settings.gain,
                        enabled = spectrumAvailable,
                        onValueChange = { viewModel.setGain(it) },
                        valueRange = 0.2f..3.0f,
                    )
                }
            }
        }

        // Quick Screen Sleep Presets (matches GNOME Quick Settings extension)
        val idleOffAvailable = conn.connected && features.backlight
        Card(modifier = Modifier.fillMaxWidth()) {
            Column(
                modifier = Modifier.padding(16.dp),
                verticalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                Text("Screen Sleep Shortcut", style = MaterialTheme.typography.titleMedium)
                if (conn.connected && !features.backlight) {
                    Text(
                        text = "Disabled in this firmware build (feat-backlight is turned off)",
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                }
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    OutlinedButton(
                        onClick = { viewModel.applyQuickScreenSleep(120) },
                        enabled = idleOffAvailable,
                        modifier = Modifier.weight(1f),
                    ) { Text("2 min") }
                    OutlinedButton(
                        onClick = { viewModel.applyQuickScreenSleep(600) },
                        enabled = idleOffAvailable,
                        modifier = Modifier.weight(1f),
                    ) { Text("10 min") }
                    OutlinedButton(
                        onClick = { viewModel.applyQuickScreenSleep(null) },
                        enabled = idleOffAvailable,
                        modifier = Modifier.weight(1f),
                    ) { Text("Never") }
                }
                statusMsg?.let { msg ->
                    Text(msg, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.primary)
                }
            }
        }

        Spacer(Modifier.height(16.dp))
    }
}

@Composable
private fun LiveSpectrumPreviewSection(
    runtimeState: StateFlow<SpectrumRuntimeState>,
    styleLabel: String,
    audioSource: AudioCaptureSource,
    enabled: Boolean,
    disabledReason: String?,
    onStart: () -> Unit,
    onStop: () -> Unit,
) {
    val runtime by runtimeState.collectAsStateWithLifecycle()

    Row(
        modifier = Modifier.fillMaxWidth(),
        horizontalArrangement = Arrangement.SpaceBetween,
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Column(modifier = Modifier.weight(1f)) {
            Text("Live Audio Spectrum", style = MaterialTheme.typography.titleMedium)
            Text(
                text = when {
                    disabledReason != null -> disabledReason
                    runtime.running && runtime.isSilent -> when (audioSource) {
                        AudioCaptureSource.OUTPUT_MIX -> "Streaming (silent — play audio, or switch to Playback Capture)"
                        AudioCaptureSource.MICROPHONE -> "Streaming (silent — listening via microphone)"
                        AudioCaptureSource.PLAYBACK_CAPTURE -> "Streaming (silent — play audio or check app capture)"
                    }
                    runtime.running -> "Streaming $styleLabel"
                    else -> audioSource.description
                },
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
        }
        Button(
            onClick = { if (runtime.running) onStop() else onStart() },
            enabled = enabled || runtime.running,
            colors = if (runtime.running) {
                ButtonDefaults.buttonColors(containerColor = MaterialTheme.colorScheme.error)
            } else {
                ButtonDefaults.buttonColors()
            },
        ) {
            Text(if (runtime.running) "Stop" else "Start")
        }
    }

    SpectrumBarsCanvas(
        bars = runtime.bars,
        modifier = Modifier
            .fillMaxWidth()
            .height(84.dp),
    )

    runtime.error?.let { err ->
        Text(err, color = MaterialTheme.colorScheme.error, style = MaterialTheme.typography.bodySmall)
    }
}

@Composable
private fun SpectrumBarsCanvas(bars: IntArray, modifier: Modifier = Modifier) {
    val barColor = MaterialTheme.colorScheme.primary
    val trackColor = MaterialTheme.colorScheme.surfaceVariant
    Canvas(modifier = modifier) {
        val count = SpectrumPacket.BANDS
        val gap = 6f
        val barWidth = (size.width - gap * (count - 1)) / count
        for (i in 0 until count) {
            val left = i * (barWidth + gap)
            drawRoundRect(
                color = trackColor,
                topLeft = Offset(left, 0f),
                size = Size(barWidth, size.height),
                cornerRadius = CornerRadius(4f, 4f),
            )
            val level = if (i < bars.size) bars[i].coerceIn(0, SpectrumPacket.MAX_BAR) else 0
            val frac = level / SpectrumPacket.MAX_BAR.toFloat()
            val h = size.height * frac
            if (h > 1f) {
                drawRoundRect(
                    color = barColor,
                    topLeft = Offset(left, size.height - h),
                    size = Size(barWidth, h),
                    cornerRadius = CornerRadius(4f, 4f),
                )
            }
        }
    }
}
