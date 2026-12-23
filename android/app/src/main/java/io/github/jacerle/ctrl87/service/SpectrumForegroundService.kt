package io.github.jacerle.ctrl87.service

import android.Manifest
import android.annotation.SuppressLint
import android.app.Activity
import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.content.pm.ServiceInfo
import android.media.AudioAttributes
import android.media.AudioFormat
import android.media.AudioPlaybackCaptureConfiguration
import android.media.AudioRecord
import android.media.MediaRecorder
import android.media.audiofx.Visualizer
import android.media.projection.MediaProjection
import android.media.projection.MediaProjectionManager
import android.os.Build
import android.os.Handler
import android.os.IBinder
import android.os.Looper
import android.service.quicksettings.TileService
import androidx.core.app.NotificationCompat
import androidx.core.content.ContextCompat
import io.github.jacerle.ctrl87.Ctrl87Application
import io.github.jacerle.ctrl87.MainActivity
import io.github.jacerle.ctrl87.R
import io.github.jacerle.ctrl87.data.AudioCaptureSource
import io.github.jacerle.ctrl87.data.SpectrumSettings
import io.github.jacerle.ctrl87.dsp.SpectrumAnalyzer
import io.github.jacerle.ctrl87.protocol.SpectrumPacket
import io.github.jacerle.ctrl87.transport.TransportKind
import kotlin.math.max
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch

data class SpectrumRuntimeState(
    val running: Boolean = false,
    val bars: IntArray = IntArray(SpectrumPacket.BANDS),
    val isSilent: Boolean = false,
    val error: String? = null,
) {
    override fun equals(other: Any?): Boolean {
        if (this === other) return true
        if (other !is SpectrumRuntimeState) return false
        return running == other.running &&
            isSilent == other.isSilent &&
            error == other.error &&
            bars.contentEquals(other.bars)
    }

    override fun hashCode(): Int {
        var r = running.hashCode()
        r = 31 * r + bars.contentHashCode()
        r = 31 * r + isSilent.hashCode()
        r = 31 * r + (error?.hashCode() ?: 0)
        return r
    }
}

/**
 * Foreground service streaming 16-band audio spectrum frames to Ctrl87 via:
 *  - [AudioCaptureSource.OUTPUT_MIX]: Android [Visualizer] on session 0 (no screen-share prompt)
 *  - [AudioCaptureSource.MICROPHONE]: phone microphone [AudioRecord] (no screen-share prompt)
 *  - [AudioCaptureSource.PLAYBACK_CAPTURE]: Android 10+ [AudioPlaybackCaptureConfiguration]
 */
class SpectrumForegroundService : Service() {

    companion object {
        const val ACTION_START = "io.github.jacerle.ctrl87.START_SPECTRUM"
        const val ACTION_START_DIRECT = "io.github.jacerle.ctrl87.START_SPECTRUM_DIRECT"
        const val ACTION_STOP = "io.github.jacerle.ctrl87.STOP_SPECTRUM"
        const val EXTRA_RESULT_CODE = "result_code"
        const val EXTRA_RESULT_DATA = "result_data"
        const val EXTRA_AUDIO_SOURCE = "audio_source"
        private const val CHANNEL_ID = "ctrl87_spectrum"
        private const val NOTIFICATION_ID = 8701

        private val _runtimeState = MutableStateFlow(SpectrumRuntimeState())
        val runtimeState: StateFlow<SpectrumRuntimeState> = _runtimeState.asStateFlow()

        fun startDirect(context: Context, source: AudioCaptureSource) {
            val intent = Intent(context, SpectrumForegroundService::class.java).apply {
                action = ACTION_START_DIRECT
                putExtra(EXTRA_AUDIO_SOURCE, source.cliId)
            }
            context.startForegroundService(intent)
        }

        fun startWithProjection(context: Context, resultCode: Int, data: Intent) {
            val intent = Intent(context, SpectrumForegroundService::class.java).apply {
                action = ACTION_START
                putExtra(EXTRA_RESULT_CODE, resultCode)
                putExtra(EXTRA_RESULT_DATA, data)
            }
            context.startForegroundService(intent)
        }

        fun stop(context: Context) {
            val intent = Intent(context, SpectrumForegroundService::class.java).apply {
                action = ACTION_STOP
            }
            context.startService(intent)
        }
    }

    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Default)
    private var captureJob: Job? = null
    private var settingsJob: Job? = null
    private var mediaProjection: MediaProjection? = null
    private var activeSource: AudioCaptureSource? = null
    @Volatile
    private var currentSettings = SpectrumSettings()

    private val projectionCallback = object : MediaProjection.Callback() {
        override fun onStop() {
            stopStreamingAndSelf()
        }
    }

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onCreate() {
        super.onCreate()
        ensureNotificationChannel()
        val app = application as Ctrl87Application
        settingsJob = scope.launch {
            app.settings.settingsFlow.collect { updated ->
                val styleChanged = updated.style != currentSettings.style
                val sourceChanged = activeSource != null && updated.audioSource != activeSource
                currentSettings = updated
                if (styleChanged && _runtimeState.value.running) {
                    val nm = getSystemService(NotificationManager::class.java)
                    nm.notify(NOTIFICATION_ID, buildNotification(updated.style.label))
                    updateQuickSettingsTile()
                }
                if (sourceChanged && _runtimeState.value.running) {
                    if (updated.audioSource == AudioCaptureSource.PLAYBACK_CAPTURE) {
                        stopStreamingAndSelf()
                    } else {
                        beginDirectCapture(updated.audioSource)
                    }
                }
            }
        }
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        when (intent?.action) {
            ACTION_STOP -> {
                stopStreamingAndSelf()
                return START_NOT_STICKY
            }
            ACTION_START_DIRECT -> {
                val source = AudioCaptureSource.fromCliId(
                    intent.getStringExtra(EXTRA_AUDIO_SOURCE) ?: AudioCaptureSource.OUTPUT_MIX.cliId,
                )
                beginDirectCapture(source)
            }
            ACTION_START -> {
                val resultCode = intent.getIntExtra(EXTRA_RESULT_CODE, Activity.RESULT_CANCELED)
                val resultData: Intent? = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
                    intent.getParcelableExtra(EXTRA_RESULT_DATA, Intent::class.java)
                } else {
                    @Suppress("DEPRECATION")
                    intent.getParcelableExtra(EXTRA_RESULT_DATA)
                }
                if (resultCode != Activity.RESULT_OK || resultData == null) {
                    _runtimeState.value = SpectrumRuntimeState(error = "Media projection consent cancelled")
                    stopSelf()
                    return START_NOT_STICKY
                }
                beginForegroundAndCapture(resultCode, resultData)
            }
        }
        return START_NOT_STICKY
    }

    private fun connectedDeviceFlag(): Int {
        val hasBt = Build.VERSION.SDK_INT < Build.VERSION_CODES.S ||
            ContextCompat.checkSelfPermission(this, Manifest.permission.BLUETOOTH_CONNECT) ==
            PackageManager.PERMISSION_GRANTED
        return if (hasBt) ServiceInfo.FOREGROUND_SERVICE_TYPE_CONNECTED_DEVICE else 0
    }

    private fun releaseProjection() {
        mediaProjection?.unregisterCallback(projectionCallback)
        runCatching { mediaProjection?.stop() }
        mediaProjection = null
    }

    @SuppressLint("MissingPermission")
    private fun beginDirectCapture(source: AudioCaptureSource) {
        releaseProjection()
        activeSource = source
        val notif = buildNotification(currentSettings.style.label)
        val serviceType = ServiceInfo.FOREGROUND_SERVICE_TYPE_MICROPHONE or connectedDeviceFlag()
        startForeground(NOTIFICATION_ID, notif, serviceType)

        captureJob?.cancel()
        captureJob = scope.launch {
            when (source) {
                AudioCaptureSource.OUTPUT_MIX -> runVisualizerLoop()
                AudioCaptureSource.MICROPHONE -> runMicrophoneLoop()
                AudioCaptureSource.PLAYBACK_CAPTURE -> stopStreamingAndSelf()
            }
        }
    }

    @SuppressLint("MissingPermission")
    private fun beginForegroundAndCapture(resultCode: Int, resultData: Intent) {
        activeSource = AudioCaptureSource.PLAYBACK_CAPTURE
        val notif = buildNotification(currentSettings.style.label)
        val serviceType = ServiceInfo.FOREGROUND_SERVICE_TYPE_MEDIA_PROJECTION or connectedDeviceFlag()
        startForeground(NOTIFICATION_ID, notif, serviceType)

        val projectionManager = getSystemService(MediaProjectionManager::class.java)
        val projection = projectionManager.getMediaProjection(resultCode, resultData)
        if (projection == null) {
            _runtimeState.value = SpectrumRuntimeState(error = "Could not obtain MediaProjection session")
            stopSelf()
            return
        }
        releaseProjection()
        mediaProjection = projection
        projection.registerCallback(projectionCallback, Handler(Looper.getMainLooper()))

        captureJob?.cancel()
        captureJob = scope.launch {
            runPlaybackCaptureLoop(projection)
        }
    }

    private suspend fun ensureConnected() {
        val app = application as Ctrl87Application
        val transport = app.transportManager
        if (!transport.state.value.connected) {
            val s = currentSettings
            transport.connect(s.transportPreference, s.selectedBleAddress)
        }
    }

    private suspend fun runVisualizerLoop() {
        val app = application as Ctrl87Application
        val transport = app.transportManager
        ensureConnected()

        val visualizer = try {
            Visualizer(0).apply {
                enabled = false
                val range = Visualizer.getCaptureSizeRange()
                captureSize = SpectrumAnalyzer.FFT_SIZE.coerceIn(range[0], range[1])
                scalingMode = Visualizer.SCALING_MODE_AS_PLAYED
                enabled = true
            }
        } catch (t: Throwable) {
            stopStreamingAndSelf(
                error = "Audio Output unavailable on this device (${t.message}). Switch Audio Source to Playback Capture or Microphone.",
            )
            return
        }

        val sampleRateHz = (visualizer.samplingRate / 1000)
            .takeIf { it in 8000..192000 } ?: SpectrumAnalyzer.SAMPLE_RATE
        val captureSize = visualizer.captureSize
        val waveBuf = ByteArray(captureSize)
        val pcmBuf = ShortArray(captureSize)
        val analyzer = SpectrumAnalyzer(sampleRateHz)
        var sentClearOnSilence = false

        _runtimeState.value = SpectrumRuntimeState(running = true)
        updateQuickSettingsTile()

        try {
            while (scope.isActive) {
                val s = currentSettings
                val effectiveFps = if (transport.state.value.kind == TransportKind.BLE) {
                    s.fps.coerceAtMost(25)
                } else {
                    s.fps
                }.coerceIn(5, 50)

                val status = visualizer.getWaveForm(waveBuf)
                if (status == Visualizer.SUCCESS) {
                    for (i in 0 until captureSize) {
                        pcmBuf[i] = (((waveBuf[i].toInt() and 0xFF) - 128) shl 8).toShort()
                    }
                    val frame = analyzer.analyze(
                        pcm = pcmBuf,
                        sampleCount = captureSize,
                        style = s.style,
                        gain = s.gain,
                        fps = effectiveFps,
                    )

                    _runtimeState.value = SpectrumRuntimeState(
                        running = true,
                        bars = frame.bars,
                        isSilent = frame.isSilent,
                    )

                    if (transport.state.value.connected) {
                        if (frame.isSilent) {
                            if (!sentClearOnSilence) {
                                transport.clearSpectrum()
                                sentClearOnSilence = true
                            }
                        } else {
                            sentClearOnSilence = false
                            transport.sendSpectrumFrame(
                                style = s.style,
                                target = s.target,
                                theme = s.themeFor(s.style),
                                bars = frame.bars,
                                meta = frame.meta,
                            )
                        }
                    }
                }
                delay(1000L / effectiveFps)
            }
        } finally {
            runCatching { visualizer.enabled = false }
            runCatching { visualizer.release() }
            runCatching { transport.clearSpectrum() }
            if (captureJob == null || !scope.isActive) {
                _runtimeState.value = SpectrumRuntimeState(running = false)
                updateQuickSettingsTile()
            }
        }
    }

    @SuppressLint("MissingPermission")
    private suspend fun runMicrophoneLoop() {
        ensureConnected()
        val format = buildAudioFormat()
        val minBuf = AudioRecord.getMinBufferSize(
            SpectrumAnalyzer.SAMPLE_RATE,
            AudioFormat.CHANNEL_IN_MONO,
            AudioFormat.ENCODING_PCM_16BIT,
        )
        val record = try {
            AudioRecord.Builder()
                .setAudioSource(MediaRecorder.AudioSource.MIC)
                .setAudioFormat(format)
                .setBufferSizeInBytes(max(minBuf * 2, SpectrumAnalyzer.FFT_SIZE * 4))
                .build()
        } catch (t: Throwable) {
            stopStreamingAndSelf(error = "Microphone capture init failed: ${t.message}")
            return
        }
        runAudioRecordLoop(record)
    }

    @SuppressLint("MissingPermission")
    private suspend fun runPlaybackCaptureLoop(projection: MediaProjection) {
        ensureConnected()
        val config = AudioPlaybackCaptureConfiguration.Builder(projection)
            .addMatchingUsage(AudioAttributes.USAGE_MEDIA)
            .addMatchingUsage(AudioAttributes.USAGE_GAME)
            .addMatchingUsage(AudioAttributes.USAGE_UNKNOWN)
            .build()

        val format = buildAudioFormat()
        val minBuf = AudioRecord.getMinBufferSize(
            SpectrumAnalyzer.SAMPLE_RATE,
            AudioFormat.CHANNEL_IN_MONO,
            AudioFormat.ENCODING_PCM_16BIT,
        )
        val record = try {
            AudioRecord.Builder()
                .setAudioFormat(format)
                .setBufferSizeInBytes(max(minBuf * 2, SpectrumAnalyzer.FFT_SIZE * 4))
                .setAudioPlaybackCaptureConfig(config)
                .build()
        } catch (t: Throwable) {
            stopStreamingAndSelf(error = "Audio capture init failed: ${t.message}")
            return
        }
        runAudioRecordLoop(record)
    }

    private fun buildAudioFormat(): AudioFormat = AudioFormat.Builder()
        .setEncoding(AudioFormat.ENCODING_PCM_16BIT)
        .setSampleRate(SpectrumAnalyzer.SAMPLE_RATE)
        .setChannelMask(AudioFormat.CHANNEL_IN_MONO)
        .build()

    private suspend fun runAudioRecordLoop(record: AudioRecord) {
        val app = application as Ctrl87Application
        val transport = app.transportManager

        val analyzer = SpectrumAnalyzer(SpectrumAnalyzer.SAMPLE_RATE)
        val ring = ShortArray(SpectrumAnalyzer.FFT_SIZE)
        var ringFilled = 0
        var sentClearOnSilence = false

        _runtimeState.value = SpectrumRuntimeState(running = true)
        updateQuickSettingsTile()

        try {
            record.startRecording()
            var readBuf = ShortArray(SpectrumAnalyzer.SAMPLE_RATE / 30)

            while (scope.isActive) {
                val s = currentSettings
                val effectiveFps = if (transport.state.value.kind == TransportKind.BLE) {
                    s.fps.coerceAtMost(25)
                } else {
                    s.fps
                }
                val chunkSize = (SpectrumAnalyzer.SAMPLE_RATE / effectiveFps.coerceIn(5, 50)).coerceAtLeast(256)
                if (readBuf.size != chunkSize) {
                    readBuf = ShortArray(chunkSize)
                }
                val read = record.read(readBuf, 0, chunkSize, AudioRecord.READ_BLOCKING)
                if (read <= 0) continue

                // Maintain trailing FFT_SIZE sample window
                if (read >= SpectrumAnalyzer.FFT_SIZE) {
                    readBuf.copyInto(ring, destinationOffset = 0, startIndex = read - SpectrumAnalyzer.FFT_SIZE, endIndex = read)
                    ringFilled = SpectrumAnalyzer.FFT_SIZE
                } else {
                    val keep = (SpectrumAnalyzer.FFT_SIZE - read).coerceAtLeast(0)
                    ring.copyInto(ring, destinationOffset = 0, startIndex = SpectrumAnalyzer.FFT_SIZE - keep, endIndex = SpectrumAnalyzer.FFT_SIZE)
                    readBuf.copyInto(ring, destinationOffset = keep, startIndex = 0, endIndex = read)
                    ringFilled = (ringFilled + read).coerceAtMost(SpectrumAnalyzer.FFT_SIZE)
                }

                val frame = analyzer.analyze(
                    pcm = ring,
                    sampleCount = ringFilled,
                    style = s.style,
                    gain = s.gain,
                    fps = effectiveFps,
                )

                _runtimeState.value = SpectrumRuntimeState(
                    running = true,
                    bars = frame.bars,
                    isSilent = frame.isSilent,
                )

                if (transport.state.value.connected) {
                    if (frame.isSilent) {
                        if (!sentClearOnSilence) {
                            transport.clearSpectrum()
                            sentClearOnSilence = true
                        }
                    } else {
                        sentClearOnSilence = false
                        transport.sendSpectrumFrame(
                            style = s.style,
                            target = s.target,
                            theme = s.themeFor(s.style),
                            bars = frame.bars,
                            meta = frame.meta,
                        )
                    }
                }
            }
        } finally {
            runCatching { record.stop() }
            runCatching { record.release() }
            runCatching { transport.clearSpectrum() }
            if (captureJob == null || !scope.isActive) {
                _runtimeState.value = SpectrumRuntimeState(running = false)
                updateQuickSettingsTile()
            }
        }
    }

    private fun stopStreamingAndSelf(error: String? = null) {
        activeSource = null
        captureJob?.cancel()
        captureJob = null
        releaseProjection()
        _runtimeState.value = SpectrumRuntimeState(running = false, error = error)
        updateQuickSettingsTile()
        stopForeground(STOP_FOREGROUND_REMOVE)
        stopSelf()
    }

    override fun onDestroy() {
        stopStreamingAndSelf()
        settingsJob?.cancel()
        scope.cancel()
        super.onDestroy()
    }

    private fun ensureNotificationChannel() {
        val nm = getSystemService(NotificationManager::class.java)
        val channel = NotificationChannel(
            CHANNEL_ID,
            getString(R.string.notif_channel_name),
            NotificationManager.IMPORTANCE_LOW,
        ).apply {
            description = getString(R.string.notif_channel_desc)
        }
        nm.createNotificationChannel(channel)
    }

    private fun buildNotification(styleLabel: String): Notification {
        val openIntent = PendingIntent.getActivity(
            this,
            0,
            Intent(this, MainActivity::class.java),
            PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
        )
        val stopIntent = PendingIntent.getService(
            this,
            1,
            Intent(this, SpectrumForegroundService::class.java).apply { action = ACTION_STOP },
            PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
        )
        return NotificationCompat.Builder(this, CHANNEL_ID)
            .setSmallIcon(R.drawable.ic_tile_spectrum)
            .setContentTitle("Ctrl87 Spectrum Active")
            .setContentText("Visualizer: $styleLabel")
            .setOngoing(true)
            .setContentIntent(openIntent)
            .addAction(0, "Stop", stopIntent)
            .build()
    }

    private fun updateQuickSettingsTile() {
        runCatching {
            TileService.requestListeningState(
                this,
                ComponentName(this, Ctrl87TileService::class.java),
            )
        }
    }
}
