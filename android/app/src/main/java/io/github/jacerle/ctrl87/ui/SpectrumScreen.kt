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
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.ExposedDropdownMenuBox
import androidx.compose.material3.ExposedDropdownMenuDefaults
import androidx.compose.material3.FilterChip
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.MenuAnchorType
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.SegmentedButton
import androidx.compose.material3.SegmentedButtonDefaults
import androidx.compose.material3.SingleChoiceSegmentedButtonRow
import androidx.compose.material3.Slider
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import io.github.jacerle.ctrl87.protocol.SpectrumPacket
import io.github.jacerle.ctrl87.protocol.SpectrumStyle
import io.github.jacerle.ctrl87.protocol.SpectrumTarget
import io.github.jacerle.ctrl87.transport.TransportPreference
import kotlin.math.roundToInt

@OptIn(ExperimentalLayoutApi::class, ExperimentalMaterial3Api::class)
@Composable
fun SpectrumScreen(
    viewModel: SpectrumViewModel,
    onStartSpectrum: () -> Unit,
    onStopSpectrum: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val settings by viewModel.settings.collectAsStateWithLifecycle()
    val conn by viewModel.connectionState.collectAsStateWithLifecycle()
    val runtime by viewModel.runtimeState.collectAsStateWithLifecycle()
    val bondedBle by viewModel.bondedBleDevices.collectAsStateWithLifecycle()
    val battery by viewModel.battery.collectAsStateWithLifecycle()
    val statusMsg by viewModel.statusMessage.collectAsStateWithLifecycle()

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
                    var bleExpanded by remember { mutableStateOf(false) }
                    val selectedName = bondedBle.firstOrNull { it.address == settings.selectedBleAddress }?.name
                        ?: "Auto-detect paired CTRL87"
                    ExposedDropdownMenuBox(
                        expanded = bleExpanded,
                        onExpandedChange = {
                            if (it) viewModel.refreshBondedDevices()
                            bleExpanded = it
                        },
                    ) {
                        OutlinedTextField(
                            value = selectedName,
                            onValueChange = {},
                            readOnly = true,
                            label = { Text("Bluetooth Device") },
                            trailingIcon = { ExposedDropdownMenuDefaults.TrailingIcon(expanded = bleExpanded) },
                            modifier = Modifier
                                .fillMaxWidth()
                                .menuAnchor(MenuAnchorType.PrimaryNotEditable),
                        )
                        ExposedDropdownMenu(
                            expanded = bleExpanded,
                            onDismissRequest = { bleExpanded = false },
                        ) {
                            DropdownMenuItem(
                                text = { Text("Auto-detect paired CTRL87") },
                                onClick = {
                                    viewModel.setSelectedBleAddress(null)
                                    bleExpanded = false
                                },
                            )
                            bondedBle.forEach { dev ->
                                DropdownMenuItem(
                                    text = { Text("${dev.name} (${dev.address})") },
                                    onClick = {
                                        viewModel.setSelectedBleAddress(dev.address)
                                        bleExpanded = false
                                    },
                                )
                            }
                        }
                    }
                }
            }
        }

        // Live Spectrum Control & Preview Card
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
                    Column {
                        Text("Live Audio Spectrum", style = MaterialTheme.typography.titleMedium)
                        Text(
                            text = when {
                                runtime.running && runtime.isSilent -> "Streaming (silent — play audio or check app capture)"
                                runtime.running -> "Streaming ${settings.style.label}"
                                else -> "Captures phone media playback"
                            },
                            style = MaterialTheme.typography.bodySmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                    }
                    Button(
                        onClick = { if (runtime.running) onStopSpectrum() else onStartSpectrum() },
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

                Text("Visualizer", style = MaterialTheme.typography.labelLarge)
                FlowRow(
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                    verticalArrangement = Arrangement.spacedBy(6.dp),
                ) {
                    SpectrumStyle.entries.forEach { style ->
                        FilterChip(
                            selected = settings.style == style,
                            onClick = { viewModel.setStyle(style) },
                            label = { Text(style.label) },
                        )
                    }
                }

                // Per-style theme dropdown
                val themes = settings.style.themes
                val activeThemeIdx = settings.themeFor(settings.style)
                var themeExpanded by remember(settings.style) { mutableStateOf(false) }
                ExposedDropdownMenuBox(
                    expanded = themeExpanded,
                    onExpandedChange = { themeExpanded = it },
                ) {
                    OutlinedTextField(
                        value = themes.getOrElse(activeThemeIdx) { "Default" },
                        onValueChange = {},
                        readOnly = true,
                        label = { Text("Colour Theme (${settings.style.label})") },
                        trailingIcon = { ExposedDropdownMenuDefaults.TrailingIcon(expanded = themeExpanded) },
                        modifier = Modifier
                            .fillMaxWidth()
                            .menuAnchor(MenuAnchorType.PrimaryNotEditable),
                    )
                    ExposedDropdownMenu(
                        expanded = themeExpanded,
                        onDismissRequest = { themeExpanded = false },
                    ) {
                        themes.forEachIndexed { idx, name ->
                            DropdownMenuItem(
                                text = { Text(name) },
                                onClick = {
                                    viewModel.setTheme(settings.style, idx)
                                    themeExpanded = false
                                },
                            )
                        }
                    }
                }

                Text("Output Target", style = MaterialTheme.typography.labelLarge)
                SingleChoiceSegmentedButtonRow(modifier = Modifier.fillMaxWidth()) {
                    SpectrumTarget.entries.forEachIndexed { idx, target ->
                        SegmentedButton(
                            selected = settings.target == target,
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
                        onValueChange = { viewModel.setGain(it) },
                        valueRange = 0.2f..3.0f,
                    )
                }
            }
        }

        // Quick Screen Sleep Presets (matches GNOME Quick Settings extension)
        Card(modifier = Modifier.fillMaxWidth()) {
            Column(
                modifier = Modifier.padding(16.dp),
                verticalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                Text("Screen Sleep Shortcut", style = MaterialTheme.typography.titleMedium)
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    OutlinedButton(
                        onClick = { viewModel.applyQuickScreenSleep(120) },
                        enabled = conn.connected,
                        modifier = Modifier.weight(1f),
                    ) { Text("2 min") }
                    OutlinedButton(
                        onClick = { viewModel.applyQuickScreenSleep(600) },
                        enabled = conn.connected,
                        modifier = Modifier.weight(1f),
                    ) { Text("10 min") }
                    OutlinedButton(
                        onClick = { viewModel.applyQuickScreenSleep(null) },
                        enabled = conn.connected,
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
