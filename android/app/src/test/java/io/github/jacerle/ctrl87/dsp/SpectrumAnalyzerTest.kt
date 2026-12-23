package io.github.jacerle.ctrl87.dsp

import io.github.jacerle.ctrl87.protocol.SpectrumStyle
import kotlin.math.PI
import kotlin.math.roundToInt
import kotlin.math.sin
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class SpectrumAnalyzerTest {
    @Test
    fun oneKilohertzSinePeaksInMidBandsAndPopulatesMidTelemetry() {
        val analyzer = SpectrumAnalyzer()
        val pcm = ShortArray(SpectrumAnalyzer.FFT_SIZE) { i ->
            (sin(2.0 * PI * 1000.0 * i / SpectrumAnalyzer.SAMPLE_RATE) * 18000.0).roundToInt().toShort()
        }
        var frame = analyzer.analyze(pcm)
        repeat(5) { frame = analyzer.analyze(pcm) }

        val peakBand = frame.bars.indices.maxBy { frame.bars[it] }
        assertTrue("Expected 1 kHz peak in mid bands 6..10, got band $peakBand", peakBand in 6..10)
        assertTrue("Expected strong peak level, got ${frame.bars[peakBand]}", frame.bars[peakBand] > 50)
        assertTrue("Expected non-zero mid telemetry, got ${frame.meta.mid}", frame.meta.mid > 0)
        assertFalse(frame.isSilent)
    }

    @Test
    fun silenceGatesAfterConfiguredFrames() {
        val analyzer = SpectrumAnalyzer()
        val zeros = ShortArray(SpectrumAnalyzer.FFT_SIZE)
        val fps = 10
        val limit = fps * 3 / 2 // 15 frames
        var silent = false
        for (i in 1..limit) {
            val frame = analyzer.analyze(zeros, fps = fps)
            if (i < limit) {
                assertFalse("Should not be silent at frame $i", frame.isSilent)
            } else {
                silent = frame.isSilent
            }
        }
        assertTrue("Expected silence gate after $limit zero frames", silent)
    }

    @Test
    fun scopeModeCentersZeroPcmAroundMidpoint() {
        val analyzer = SpectrumAnalyzer()
        val zeros = ShortArray(SpectrumAnalyzer.FFT_SIZE)
        val frame = analyzer.analyze(zeros, style = SpectrumStyle.SCOPE)
        for (v in frame.bars) {
            assertTrue("Expected centered scope sample near 48, got $v", v in 46..50)
        }
    }
}
