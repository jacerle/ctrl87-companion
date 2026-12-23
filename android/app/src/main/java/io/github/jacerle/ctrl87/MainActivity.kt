package io.github.jacerle.ctrl87

import android.Manifest
import android.app.Activity
import android.content.pm.PackageManager
import android.media.projection.MediaProjectionConfig
import android.media.projection.MediaProjectionManager
import android.os.Build
import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.layout.padding
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.GraphicEq
import androidx.compose.material.icons.filled.Tune
import androidx.compose.material3.Icon
import androidx.compose.material3.NavigationBar
import androidx.compose.material3.NavigationBarItem
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Text
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.core.content.ContextCompat
import androidx.lifecycle.viewmodel.compose.viewModel
import io.github.jacerle.ctrl87.data.AudioCaptureSource
import io.github.jacerle.ctrl87.service.SpectrumForegroundService
import io.github.jacerle.ctrl87.ui.ConfigScreen
import io.github.jacerle.ctrl87.ui.ConfigViewModel
import io.github.jacerle.ctrl87.ui.Ctrl87Theme
import io.github.jacerle.ctrl87.ui.SpectrumScreen
import io.github.jacerle.ctrl87.ui.SpectrumViewModel

class MainActivity : ComponentActivity() {

    private val projectionLauncher = registerForActivityResult(
        ActivityResultContracts.StartActivityForResult(),
    ) { result ->
        val data = result.data
        if (result.resultCode == Activity.RESULT_OK && data != null) {
            SpectrumForegroundService.startWithProjection(this, result.resultCode, data)
        }
    }

    private val permissionLauncher = registerForActivityResult(
        ActivityResultContracts.RequestMultiplePermissions(),
    ) { granted ->
        val pending = pendingAudioSource
        if (granted[Manifest.permission.RECORD_AUDIO] == true && pending != null) {
            pendingAudioSource = null
            launchSpectrumCapture(pending)
        }
    }

    private var pendingAudioSource: AudioCaptureSource? = null

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        enableEdgeToEdge()
        requestStartupPermissions()

        setContent {
            Ctrl87Theme {
                var selectedTab by rememberSaveable { mutableIntStateOf(0) }
                val spectrumVm: SpectrumViewModel = viewModel()
                val configVm: ConfigViewModel = viewModel()

                Scaffold(
                    bottomBar = {
                        NavigationBar {
                            NavigationBarItem(
                                selected = selectedTab == 0,
                                onClick = { selectedTab = 0 },
                                icon = { Icon(Icons.Filled.GraphicEq, contentDescription = "Spectrum") },
                                label = { Text("Spectrum") },
                            )
                            NavigationBarItem(
                                selected = selectedTab == 1,
                                onClick = { selectedTab = 1 },
                                icon = { Icon(Icons.Filled.Tune, contentDescription = "Configure") },
                                label = { Text("Configure") },
                            )
                        }
                    },
                ) { innerPadding ->
                    when (selectedTab) {
                        0 -> SpectrumScreen(
                            viewModel = spectrumVm,
                            onStartSpectrum = { source -> startSpectrumWithChecks(source) },
                            onStopSpectrum = { SpectrumForegroundService.stop(this) },
                            modifier = Modifier.padding(innerPadding),
                        )
                        else -> ConfigScreen(
                            viewModel = configVm,
                            modifier = Modifier.padding(innerPadding),
                        )
                    }
                }
            }
        }
    }

    private fun requestStartupPermissions() {
        val needed = buildList {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
                add(Manifest.permission.BLUETOOTH_CONNECT)
                add(Manifest.permission.BLUETOOTH_SCAN)
            }
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
                add(Manifest.permission.POST_NOTIFICATIONS)
            }
        }.filter { ContextCompat.checkSelfPermission(this, it) != PackageManager.PERMISSION_GRANTED }
        if (needed.isNotEmpty()) {
            permissionLauncher.launch(needed.toTypedArray())
        }
    }

    private fun startSpectrumWithChecks(source: AudioCaptureSource) {
        val hasAudio = ContextCompat.checkSelfPermission(this, Manifest.permission.RECORD_AUDIO) ==
            PackageManager.PERMISSION_GRANTED
        if (!hasAudio) {
            pendingAudioSource = source
            permissionLauncher.launch(arrayOf(Manifest.permission.RECORD_AUDIO))
            return
        }
        launchSpectrumCapture(source)
    }

    private fun launchSpectrumCapture(source: AudioCaptureSource) {
        if (source == AudioCaptureSource.PLAYBACK_CAPTURE) {
            val pm = getSystemService(MediaProjectionManager::class.java)
            val intent = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE) {
                pm.createScreenCaptureIntent(MediaProjectionConfig.createConfigForDefaultDisplay())
            } else {
                pm.createScreenCaptureIntent()
            }
            projectionLauncher.launch(intent)
        } else {
            SpectrumForegroundService.startDirect(this, source)
        }
    }
}
