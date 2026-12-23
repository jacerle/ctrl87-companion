package io.github.jacerle.ctrl87.dsp

import io.github.jacerle.ctrl87.protocol.SpectrumMeta
import io.github.jacerle.ctrl87.protocol.SpectrumPacket
import io.github.jacerle.ctrl87.protocol.SpectrumStyle
import kotlin.math.PI
import kotlin.math.cos
import kotlin.math.ln
import kotlin.math.log10
import kotlin.math.max
import kotlin.math.min
import kotlin.math.pow
import kotlin.math.roundToInt
import kotlin.math.sin
import kotlin.math.sqrt

data class SpectrumFrame(
    val bars: IntArray,
    val meta: SpectrumMeta,
    val isSilent: Boolean,
)

/**
 * 1024-point Hann-windowed radix-2 FFT + 16-band log-spaced AGC spectrum analyzer.
 * Exact port of `crates/ctrl87-core/src/spectrum.rs`.
 */
class SpectrumAnalyzer(
    sampleRate: Int = SAMPLE_RATE,
) {
    companion object {
        const val SAMPLE_RATE = 48_000
        const val FFT_SIZE = 1024
        const val BANDS = SpectrumPacket.BANDS
        const val MAX_BAR = SpectrumPacket.MAX_BAR
        private const val F_MIN = 50.0
        private const val F_MAX = 15_000.0
        private const val FLOOR_DB = -54f
        private const val ATTACK = 0.72f
        private const val DECAY = 0.34f
        private const val AGC_DECAY = 0.992f
        private const val AGC_FLOOR = 0.015f
        private const val NORM = 1f / (32768f * 256f)
    }

    private val window = FloatArray(FFT_SIZE) { i ->
        (0.5 * (1.0 - cos(2.0 * PI * i / (FFT_SIZE - 1)))).toFloat()
    }
    private val bandLo = IntArray(BANDS)
    private val bandHi = IntArray(BANDS)
    private val bandTilt = FloatArray(BANDS)

    private val re = FloatArray(FFT_SIZE)
    private val im = FloatArray(FFT_SIZE)
    private val smoothed = FloatArray(BANDS)
    private val scopeBuf = IntArray(BANDS)
    private var rollingPeak = AGC_FLOOR
    private var scopePeak = 1200f
    private var bassEma = 0f
    private var beatPulse = 0f
    private var silentFrames = 0

    init {
        val ratio = F_MAX / F_MIN
        val maxBin = FFT_SIZE / 2 - 1
        for (b in 0 until BANDS) {
            val f0 = F_MIN * ratio.pow(b.toDouble() / BANDS)
            val f1 = F_MIN * ratio.pow((b + 1).toDouble() / BANDS)
            val lo = ((f0 * FFT_SIZE / sampleRate).toInt()).coerceIn(1, maxBin)
            val hi = max(((f1 * FFT_SIZE / sampleRate).toInt()).coerceAtMost(maxBin), lo)
            bandLo[b] = lo
            bandHi[b] = hi
            val fc = sqrt(f0 * f1)
            bandTilt[b] = (fc / 120.0).pow(0.35).toFloat()
        }
    }

    fun reset() {
        smoothed.fill(0f)
        rollingPeak = AGC_FLOOR
        scopePeak = 1200f
        bassEma = 0f
        beatPulse = 0f
        silentFrames = 0
    }

    /**
     * Analyzes the trailing `FFT_SIZE` samples of `pcm` (48 kHz mono 16-bit signed).
     * Returns quantized 16-bar levels (`0..96`), 4-byte telemetry, and silence-gate state.
     */
    fun analyze(
        pcm: ShortArray,
        sampleCount: Int = pcm.size,
        style: SpectrumStyle = SpectrumStyle.VU,
        gain: Float = 1.0f,
        fps: Int = 30,
    ): SpectrumFrame {
        val start = max(0, sampleCount - FFT_SIZE)
        val avail = min(sampleCount, FFT_SIZE)
        val pad = FFT_SIZE - avail
        for (i in 0 until pad) {
            re[i] = 0f
            im[i] = 0f
        }
        for (i in 0 until avail) {
            re[pad + i] = pcm[start + i].toFloat() * window[pad + i]
            im[pad + i] = 0f
        }

        fftRadix2(re, im)

        val bandRaw = FloatArray(BANDS)
        var frameMax = 0f
        for (b in 0 until BANDS) {
            val lo = bandLo[b]
            val hi = bandHi[b]
            var sumSq = 0f
            for (k in lo..hi) {
                val r = re[k] * NORM
                val j = im[k] * NORM
                sumSq += r * r + j * j
            }
            val rms = sqrt(sumSq / (hi - lo + 1)) * bandTilt[b] * gain
            bandRaw[b] = rms
            if (rms > frameMax) frameMax = rms
        }

        rollingPeak = max(rollingPeak * AGC_DECAY, max(frameMax, AGC_FLOOR))
        val spanDb = max(-FLOOR_DB, 12f)
        val fftBars = IntArray(BANDS)
        var anyNonZero = false

        for (b in 0 until BANDS) {
            val normVal = bandRaw[b] / rollingPeak
            val target = if (normVal <= 1e-6f) {
                0f
            } else {
                val db = 20f * log10(normVal)
                ((db - FLOOR_DB) / spanDb).coerceIn(0f, 1f)
            }
            val prev = smoothed[b]
            val alpha = if (target > prev) ATTACK else DECAY
            val next = prev + alpha * (target - prev)
            smoothed[b] = next
            val q = (next * MAX_BAR).roundToInt().coerceIn(0, MAX_BAR)
            fftBars[b] = if (q <= 2) 0 else q
            if (fftBars[b] > 0) anyNonZero = true
        }

        // Compute bass / mid / high / beat telemetry (0..255)
        val bass = averageRange(fftBars, 0, 3) * 255 / MAX_BAR
        val mid = averageRange(fftBars, 4, 10) * 255 / MAX_BAR
        val high = averageRange(fftBars, 11, 15) * 255 / MAX_BAR
        val bassNorm = bass / 255f
        val delta = max(0f, bassNorm - bassEma)
        bassEma = bassEma * 0.85f + bassNorm * 0.15f
        beatPulse = max(beatPulse * 0.72f, (delta * 4.5f).coerceIn(0f, 1f))
        val beat = (beatPulse * 255f).roundToInt().coerceIn(0, 255)
        val meta = SpectrumMeta(bass = bass, mid = mid, high = high, beat = beat)

        val bars = if (style == SpectrumStyle.SCOPE) {
            computeScopeBars(pcm, start, avail, gain)
        } else {
            fftBars
        }

        val silenceLimit = max(fps * 3 / 2, 1)
        if (anyNonZero) {
            silentFrames = 0
        } else if (silentFrames < silenceLimit) {
            silentFrames++
        }

        return SpectrumFrame(
            bars = bars,
            meta = meta,
            isSilent = silentFrames >= silenceLimit,
        )
    }

    private fun computeScopeBars(pcm: ShortArray, start: Int, avail: Int, gain: Float): IntArray {
        val step = 64
        var localMax = 0f
        for (i in 0 until avail) {
            val a = kotlin.math.abs(pcm[start + i].toFloat()) * gain
            if (a > localMax) localMax = a
        }
        scopePeak = max(scopePeak * 0.96f, max(localMax, 1200f))
        for (i in 0 until BANDS) {
            val idx = i * step
            val sample = if (idx < avail) pcm[start + idx].toFloat() * gain else 0f
            val normalized = (sample / scopePeak).coerceIn(-1f, 1f)
            scopeBuf[i] = ((normalized * 0.5f + 0.5f) * MAX_BAR).roundToInt().coerceIn(0, MAX_BAR)
        }
        return scopeBuf.copyOf()
    }

    private fun averageRange(arr: IntArray, lo: Int, hi: Int): Int {
        var sum = 0
        for (i in lo..hi) sum += arr[i]
        return sum / (hi - lo + 1)
    }

    private fun fftRadix2(re: FloatArray, im: FloatArray) {
        val n = re.size
        var j = 0
        for (i in 1 until n) {
            var bit = n ushr 1
            while ((j and bit) != 0) {
                j = j xor bit
                bit = bit ushr 1
            }
            j = j xor bit
            if (i < j) {
                val tr = re[i]; re[i] = re[j]; re[j] = tr
                val ti = im[i]; im[i] = im[j]; im[j] = ti
            }
        }
        var len = 2
        while (len <= n) {
            val half = len ushr 1
            val ang = -2.0 * PI / len
            val wLenRe = cos(ang).toFloat()
            val wLenIm = sin(ang).toFloat()
            var i = 0
            while (i < n) {
                var wRe = 1f
                var wIm = 0f
                for (k in 0 until half) {
                    val uRe = re[i + k]
                    val uIm = im[i + k]
                    val vRe = re[i + k + half] * wRe - im[i + k + half] * wIm
                    val vIm = re[i + k + half] * wIm + im[i + k + half] * wRe
                    re[i + k] = uRe + vRe
                    im[i + k] = uIm + vIm
                    re[i + k + half] = uRe - vRe
                    im[i + k + half] = uIm - vIm
                    val nextRe = wRe * wLenRe - wIm * wLenIm
                    wIm = wRe * wLenIm + wIm * wLenRe
                    wRe = nextRe
                }
                i += len
            }
            len = len shl 1
        }
    }
}
