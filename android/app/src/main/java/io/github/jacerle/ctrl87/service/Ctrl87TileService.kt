package io.github.jacerle.ctrl87.service

import android.Manifest
import android.app.PendingIntent
import android.content.Intent
import android.content.pm.PackageManager
import android.os.Build
import android.service.quicksettings.Tile
import android.service.quicksettings.TileService
import androidx.core.content.ContextCompat
import io.github.jacerle.ctrl87.Ctrl87Application
import io.github.jacerle.ctrl87.MainActivity
import io.github.jacerle.ctrl87.data.AudioCaptureSource
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.runBlocking

/** Android Quick Settings tile mirroring the GNOME Shell Ctrl87 Spectrum toggle. */
class Ctrl87TileService : TileService() {

    override fun onStartListening() {
        super.onStartListening()
        refreshTile()
    }

    override fun onClick() {
        super.onClick()
        if (SpectrumForegroundService.runtimeState.value.running) {
            SpectrumForegroundService.stop(this)
            refreshTile()
            return
        }
        val app = application as? Ctrl87Application
        val source = runCatching { runBlocking { app?.settings?.settingsFlow?.first()?.audioSource } }
            .getOrNull() ?: AudioCaptureSource.OUTPUT_MIX
        val hasAudio = ContextCompat.checkSelfPermission(this, Manifest.permission.RECORD_AUDIO) ==
            PackageManager.PERMISSION_GRANTED

        if (hasAudio && source != AudioCaptureSource.PLAYBACK_CAPTURE) {
            SpectrumForegroundService.startDirect(this, source)
            refreshTile()
            return
        }

        val targetClass = if (!hasAudio) MainActivity::class.java else ProjectionPromptActivity::class.java
        val promptIntent = Intent(this, targetClass).apply {
            addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
        }
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE) {
            val pi = PendingIntent.getActivity(
                this,
                0,
                promptIntent,
                PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
            )
            startActivityAndCollapse(pi)
        } else {
            @Suppress("DEPRECATION", "StartActivityAndCollapseDeprecated")
            startActivityAndCollapse(promptIntent)
        }
    }

    private fun refreshTile() {
        val tile = qsTile ?: return
        val running = SpectrumForegroundService.runtimeState.value.running
        tile.state = if (running) Tile.STATE_ACTIVE else Tile.STATE_INACTIVE
        val subtitle = if (running) {
            val app = application as? Ctrl87Application
            runCatching { runBlocking { app?.settings?.settingsFlow?.first()?.style?.label } }
                .getOrNull() ?: "Active"
        } else {
            "Off"
        }
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
            tile.subtitle = subtitle
        }
        tile.updateTile()
    }
}
