package io.github.jacerle.ctrl87.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.Card
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.FilterChip
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.Slider
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import io.github.jacerle.ctrl87.protocol.ColorMode
import io.github.jacerle.ctrl87.protocol.LogoMode
import io.github.jacerle.ctrl87.protocol.PRESET_COLORS
import io.github.jacerle.ctrl87.protocol.PowerSlowMode
import io.github.jacerle.ctrl87.protocol.SPEED_LABELS
import io.github.jacerle.ctrl87.protocol.WirelessOutput
import io.github.jacerle.ctrl87.protocol.firmwareSpeedToUi
import io.github.jacerle.ctrl87.protocol.uiSpeedToFirmware
import io.github.jacerle.ctrl87.transport.TransportKind
import kotlin.math.roundToInt

@OptIn(ExperimentalLayoutApi::class)
@Composable
fun ConfigScreen(
    viewModel: ConfigViewModel,
    modifier: Modifier = Modifier,
) {
    val conn by viewModel.connectionState.collectAsStateWithLifecycle()
    val state by viewModel.uiState.collectAsStateWithLifecycle()

    LaunchedEffect(conn.connected) {
        if (conn.connected && state.config == null) {
            viewModel.refresh()
        }
    }

    var pendingOutputSwitch by remember { mutableStateOf<WirelessOutput?>(null) }
    var showCrashDialog by remember { mutableStateOf(false) }
    var showKeymapResetDialog by remember { mutableStateOf(false) }

    Column(
        modifier = modifier
            .fillMaxSize()
            .verticalScroll(rememberScrollState())
            .padding(16.dp),
        verticalArrangement = Arrangement.spacedBy(16.dp),
    ) {
        Row(
            modifier = Modifier.fillMaxWidth(),
            horizontalArrangement = Arrangement.SpaceBetween,
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Text("Keyboard Configuration", style = MaterialTheme.typography.titleLarge)
            OutlinedButton(
                onClick = { viewModel.refresh() },
                enabled = conn.connected && !state.loading,
            ) {
                Text(if (state.loading) "Reading..." else "Refresh")
            }
        }

        if (!conn.connected) {
            Card(modifier = Modifier.fillMaxWidth()) {
                Text(
                    text = "Connect your Ctrl87 over USB-C, 2.4 GHz dongle, or Bluetooth LE in the Spectrum tab to load and edit keyboard settings.",
                    modifier = Modifier.padding(16.dp),
                    style = MaterialTheme.typography.bodyMedium,
                )
            }
            return@Column
        }

        if (state.loading && state.config == null) {
            Box(modifier = Modifier.fillMaxWidth().padding(24.dp), contentAlignment = Alignment.Center) {
                CircularProgressIndicator()
            }
        }

        state.error?.let { err ->
            Card(modifier = Modifier.fillMaxWidth()) {
                Row(
                    modifier = Modifier.fillMaxWidth().padding(12.dp),
                    horizontalArrangement = Arrangement.SpaceBetween,
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Text(err, color = MaterialTheme.colorScheme.error, modifier = Modifier.weight(1f))
                    TextButton(onClick = { viewModel.clearBanner() }) { Text("Dismiss") }
                }
            }
        }

        state.message?.let { msg ->
            Card(modifier = Modifier.fillMaxWidth()) {
                Row(
                    modifier = Modifier.fillMaxWidth().padding(12.dp),
                    horizontalArrangement = Arrangement.SpaceBetween,
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Text(msg, color = MaterialTheme.colorScheme.primary, modifier = Modifier.weight(1f))
                    TextButton(onClick = { viewModel.clearBanner() }) { Text("OK") }
                }
            }
        }

        val cfg = state.config ?: return@Column
        val feat = cfg.features

        // 1. Battery & Wireless
        Card(modifier = Modifier.fillMaxWidth()) {
            Column(modifier = Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(12.dp)) {
                Text("Battery & Wireless", style = MaterialTheme.typography.titleMedium)
                cfg.battery?.let { bat ->
                    Text(
                        text = "${bat.percent}% (${bat.millivolts} mV) — ${bat.state}",
                        style = MaterialTheme.typography.bodyMedium,
                    )
                }
                val outputs = listOf(
                    WirelessOutput.Usb,
                    WirelessOutput.Radio24G,
                    WirelessOutput.Ble(1),
                    WirelessOutput.Ble(2),
                    WirelessOutput.Ble(3),
                )
                FlowRow(horizontalArrangement = Arrangement.spacedBy(8.dp), verticalArrangement = Arrangement.spacedBy(4.dp)) {
                    outputs.forEach { out ->
                        val outEnabled = when (out) {
                            WirelessOutput.Usb -> true
                            WirelessOutput.Radio24G -> feat.radio
                            is WirelessOutput.Ble -> feat.ble
                        }
                        FilterChip(
                            selected = cfg.wireless?.activeOutput == out,
                            enabled = outEnabled,
                            onClick = {
                                if (conn.kind == TransportKind.BLE && out != cfg.wireless?.activeOutput) {
                                    pendingOutputSwitch = out
                                } else {
                                    viewModel.setWirelessOutput(out)
                                }
                            },
                            label = { Text(out.label) },
                        )
                    }
                }
                if (!feat.radio || !feat.ble) {
                    val disabled = buildList {
                        if (!feat.radio) add("2.4 GHz radio")
                        if (!feat.ble) add("Bluetooth LE")
                    }.joinToString(" and ")
                    Text(
                        text = "Disabled in this firmware build: $disabled",
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                }
                Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    OutlinedButton(
                        onClick = { viewModel.pairRadio() },
                        enabled = feat.radio,
                    ) { Text("Pair 2.4 GHz") }
                }
                Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    (1..3).forEach { slot ->
                        OutlinedButton(
                            onClick = { viewModel.pairBle(slot) },
                            enabled = feat.ble,
                            modifier = Modifier.weight(1f),
                        ) { Text("Re-pair BT$slot") }
                    }
                }
            }
        }

        // 2. Display (16x12)
        if (!feat.display) {
            DisabledFeatureCard("Display (16×12)")
        } else cfg.display?.let { disp ->
            Card(modifier = Modifier.fillMaxWidth()) {
                Column(modifier = Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(12.dp)) {
                    Text("Display (16×12)", style = MaterialTheme.typography.titleMedium)
                    SwitchRow("Display Enabled", disp.on) { viewModel.setDisplayOn(it) }

                    val maxSlots = (disp.slotCount ?: 3).coerceAtLeast(1)
                    SimpleDropdown(
                        label = "Animation Slot",
                        options = listOf("Off (Blank)") + (1..maxSlots).map { "Slot $it" },
                        selectedIndex = disp.slot.coerceIn(0, maxSlots),
                        onSelect = { viewModel.setDisplaySlot(it) },
                    )

                    DebouncedSliderRow(
                        label = "Brightness",
                        value = disp.level,
                        range = 0..10,
                        valueText = { "$it / 10" },
                        onFinished = { viewModel.setDisplayLevel(it) },
                    )

                    SimpleDropdown(
                        label = "Animation Speed",
                        options = SPEED_LABELS,
                        selectedIndex = firmwareSpeedToUi(disp.speed),
                        onSelect = { viewModel.setDisplaySpeed(uiSpeedToFirmware(it)) },
                    )

                    ColorPickerSection(
                        colorMode = disp.color,
                        onSelect = { viewModel.setDisplayColor(it) },
                    )

                    disp.labels?.let { labelsOn ->
                        SwitchRow("Show Key Labels", labelsOn) { viewModel.setDisplayLabels(it) }
                    }
                }
            }
        }

        // 3. Esc Logo LEDs
        if (!feat.backlight) {
            DisabledFeatureCard("Esc Logo LEDs")
        } else cfg.logo?.let { logo ->
            Card(modifier = Modifier.fillMaxWidth()) {
                Column(modifier = Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(12.dp)) {
                    Text("Esc Logo LEDs", style = MaterialTheme.typography.titleMedium)
                    SwitchRow("Logo Enabled", logo.on) { viewModel.setLogoOn(it) }

                    SimpleDropdown(
                        label = "Effect",
                        options = LogoMode.entries.map { it.label },
                        selectedIndex = LogoMode.entries.indexOf(logo.mode).coerceAtLeast(0),
                        onSelect = { viewModel.setLogoMode(LogoMode.entries[it]) },
                    )

                    DebouncedSliderRow(
                        label = "Brightness",
                        value = logo.level,
                        range = 0..10,
                        valueText = { "$it / 10" },
                        onFinished = { viewModel.setLogoLevel(it) },
                    )

                    SimpleDropdown(
                        label = "Effect Speed",
                        options = SPEED_LABELS,
                        selectedIndex = firmwareSpeedToUi(logo.speed),
                        onSelect = { viewModel.setLogoSpeed(uiSpeedToFirmware(it)) },
                    )

                    ColorPickerSection(
                        colorMode = logo.color,
                        onSelect = { viewModel.setLogoColor(it) },
                    )
                }
            }
        }

        // 4. Backlight
        if (!feat.backlight) {
            DisabledFeatureCard("Key Backlight")
        } else cfg.backlight?.let { bl ->
            Card(modifier = Modifier.fillMaxWidth()) {
                Column(modifier = Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(12.dp)) {
                    Text("Key Backlight", style = MaterialTheme.typography.titleMedium)
                    SwitchRow("Backlight Enabled", bl.on) { viewModel.setBacklightOn(it) }
                    DebouncedSliderRow(
                        label = "Brightness",
                        value = bl.level,
                        range = 0..10,
                        valueText = { "$it / 10" },
                        onFinished = { viewModel.setBacklightLevel(it) },
                    )
                }
            }
        }

        // 5. Power & Sleep
        cfg.power?.let { pwr ->
            Card(modifier = Modifier.fillMaxWidth()) {
                Column(modifier = Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(12.dp)) {
                    Text("Power & Sleep", style = MaterialTheme.typography.titleMedium)
                    SwitchRow("Deep Sleep", pwr.deepSleepSeconds != null) { enabled ->
                        viewModel.setPowerDeep(if (enabled) 300 else null)
                    }
                    pwr.deepSleepSeconds?.let { secs ->
                        DebouncedSliderRow(
                            label = "Deep Sleep Timeout",
                            value = secs,
                            range = 10..3600,
                            valueText = { "${it}s" },
                            onFinished = { viewModel.setPowerDeep(it) },
                        )
                    }

                    if (!feat.backlight) {
                        Text(
                            text = "Lighting idle dim/off is disabled in this firmware build.",
                            style = MaterialTheme.typography.bodySmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                    } else pwr.idle?.let { idle ->
                        SwitchRow("Idle Dim", idle.dimSeconds != null) { enabled ->
                            viewModel.setIdleDim(if (enabled) 120 else null)
                        }
                        idle.dimSeconds?.let { secs ->
                            DebouncedSliderRow(
                                label = "Idle Dim Delay",
                                value = secs,
                                range = 10..3600,
                                valueText = { "${it}s" },
                                onFinished = { viewModel.setIdleDim(it) },
                            )
                        }
                        DebouncedSliderRow(
                            label = "Idle Dim Brightness",
                            value = idle.dimPercent,
                            range = 5..90,
                            valueText = { "$it%" },
                            onFinished = { viewModel.setIdlePct(it) },
                        )
                        SwitchRow("Idle Off", idle.offSeconds != null) { enabled ->
                            viewModel.setIdleOff(if (enabled) 600 else null)
                        }
                        idle.offSeconds?.let { secs ->
                            DebouncedSliderRow(
                                label = "Idle Off Delay",
                                value = secs,
                                range = 10..3600,
                                valueText = { "${it}s" },
                                onFinished = { viewModel.setIdleOff(it) },
                            )
                        }
                    }

                    pwr.slowMode?.let { slow ->
                        SimpleDropdown(
                            label = "Idle Clock Scaling",
                            options = PowerSlowMode.entries.map { it.label },
                            selectedIndex = PowerSlowMode.entries.indexOf(slow).coerceAtLeast(0),
                            onSelect = { viewModel.setPowerSlow(PowerSlowMode.entries[it]) },
                        )
                    }
                }
            }
        }

        // 6. Maintenance & Diagnostics
        Card(modifier = Modifier.fillMaxWidth()) {
            Column(modifier = Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(12.dp)) {
                Text("Maintenance & Diagnostics", style = MaterialTheme.typography.titleMedium)
                cfg.firmware?.let { fw ->
                    Text("Firmware: ${fw.version}", style = MaterialTheme.typography.bodyMedium)
                }
                cfg.crashLog?.let { crash ->
                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        horizontalArrangement = Arrangement.SpaceBetween,
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        Text(
                            text = if (crash.hasCrash) "Crash log recorded" else "No crash log",
                            color = if (crash.hasCrash) MaterialTheme.colorScheme.error else MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                        if (crash.hasCrash) {
                            OutlinedButton(onClick = { showCrashDialog = true }) { Text("Inspect") }
                        }
                    }
                }
                state.keymapStatus?.let { km ->
                    Text(km.summary, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
                }
                OutlinedButton(
                    onClick = { showKeymapResetDialog = true },
                    colors = ButtonDefaults.outlinedButtonColors(contentColor = MaterialTheme.colorScheme.error),
                ) {
                    Text("Reset Keymap & Vial Settings")
                }
            }
        }

        Spacer(Modifier.height(16.dp))
    }

    pendingOutputSwitch?.let { target ->
        AlertDialog(
            onDismissRequest = { pendingOutputSwitch = null },
            title = { Text("Switch wireless output?") },
            text = { Text("Switching to ${target.label} will disconnect this Bluetooth LE session.") },
            confirmButton = {
                Button(onClick = {
                    viewModel.setWirelessOutput(target)
                    pendingOutputSwitch = null
                }) { Text("Switch") }
            },
            dismissButton = {
                TextButton(onClick = { pendingOutputSwitch = null }) { Text("Cancel") }
            },
        )
    }

    if (showCrashDialog) {
        AlertDialog(
            onDismissRequest = { showCrashDialog = false },
            title = { Text("Keyboard Crash Log") },
            text = { Text(state.config?.crashLog?.rawText ?: "No details") },
            confirmButton = {
                Button(onClick = {
                    viewModel.clearCrashLog()
                    showCrashDialog = false
                }) { Text("Clear Crash Log") }
            },
            dismissButton = {
                TextButton(onClick = { showCrashDialog = false }) { Text("Close") }
            },
        )
    }

    if (showKeymapResetDialog) {
        AlertDialog(
            onDismissRequest = { showKeymapResetDialog = false },
            title = { Text("Reset Keymap & Vial Settings?") },
            text = { Text("This erases custom RMK keymaps, macros, and Vial settings and immediately reboots the keyboard.") },
            confirmButton = {
                Button(
                    onClick = {
                        viewModel.resetKeymap()
                        showKeymapResetDialog = false
                    },
                    colors = ButtonDefaults.buttonColors(containerColor = MaterialTheme.colorScheme.error),
                ) { Text("Reset & Reboot") }
            },
            dismissButton = {
                TextButton(onClick = { showKeymapResetDialog = false }) { Text("Cancel") }
            },
        )
    }
}

@Composable
private fun SwitchRow(label: String, checked: Boolean, onCheckedChange: (Boolean) -> Unit) {
    Row(
        modifier = Modifier.fillMaxWidth(),
        horizontalArrangement = Arrangement.SpaceBetween,
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Text(label, style = MaterialTheme.typography.bodyLarge)
        Switch(checked = checked, onCheckedChange = onCheckedChange)
    }
}

@Composable
private fun DebouncedSliderRow(
    label: String,
    value: Int,
    range: IntRange,
    valueText: (Int) -> String,
    onFinished: (Int) -> Unit,
) {
    var local by remember(value) { mutableFloatStateOf(value.toFloat()) }
    Column {
        Row(modifier = Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.SpaceBetween) {
            Text(label, style = MaterialTheme.typography.bodyMedium)
            Text(valueText(local.roundToInt()), style = MaterialTheme.typography.bodyMedium)
        }
        Slider(
            value = local,
            onValueChange = { local = it },
            onValueChangeFinished = { onFinished(local.roundToInt()) },
            valueRange = range.first.toFloat()..range.last.toFloat(),
        )
    }
}

@Composable
private fun SimpleDropdown(
    label: String,
    options: List<String>,
    selectedIndex: Int,
    onSelect: (Int) -> Unit,
) {
    SelectorField(
        label = label,
        selectedText = options.getOrElse(selectedIndex) { "" },
        options = options,
        selectedIndex = selectedIndex,
        onSelect = onSelect,
    )
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun ColorPickerSection(colorMode: ColorMode, onSelect: (ColorMode) -> Unit) {
    val isRainbow = colorMode is ColorMode.Rainbow
    SwitchRow("Rainbow Colour Cycle", isRainbow) { enabled ->
        onSelect(if (enabled) ColorMode.Rainbow else ColorMode.Fixed(0))
    }
    if (!isRainbow) {
        val activeIdx = (colorMode as? ColorMode.Fixed)?.index ?: 0
        FlowRow(horizontalArrangement = Arrangement.spacedBy(10.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
            PRESET_COLORS.forEach { preset ->
                val selected = preset.index == activeIdx
                Box(
                    modifier = Modifier
                        .size(34.dp)
                        .clip(CircleShape)
                        .background(Color(preset.argb))
                        .border(
                            width = if (selected) 3.dp else 1.dp,
                            color = if (selected) MaterialTheme.colorScheme.primary else MaterialTheme.colorScheme.outline,
                            shape = CircleShape,
                        )
                        .clickable { onSelect(ColorMode.Fixed(preset.index)) },
                )
            }
        }
    }
}

@Composable
private fun DisabledFeatureCard(title: String) {
    Card(modifier = Modifier.fillMaxWidth()) {
        Column(modifier = Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
            Text(
                text = title,
                style = MaterialTheme.typography.titleMedium,
                color = MaterialTheme.colorScheme.onSurface.copy(alpha = 0.38f),
            )
            Text(
                text = "Disabled in this firmware build",
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant.copy(alpha = 0.6f),
            )
        }
    }
}
