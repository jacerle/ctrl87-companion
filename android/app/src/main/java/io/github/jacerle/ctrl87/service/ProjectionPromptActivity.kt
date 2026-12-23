package io.github.jacerle.ctrl87.service

import android.app.Activity
import android.media.projection.MediaProjectionManager
import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.result.contract.ActivityResultContracts

/**
 * Transparent trampoline activity launched by [Ctrl87TileService] so the user can
 * grant one-tap MediaProjection consent directly from Quick Settings.
 */
class ProjectionPromptActivity : ComponentActivity() {
    private val launcher = registerForActivityResult(
        ActivityResultContracts.StartActivityForResult(),
    ) { result ->
        val data = result.data
        if (result.resultCode == Activity.RESULT_OK && data != null) {
            SpectrumForegroundService.start(this, result.resultCode, data)
        }
        finish()
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        val pm = getSystemService(MediaProjectionManager::class.java)
        launcher.launch(pm.createScreenCaptureIntent())
    }
}
