//! Live 16-band audio spectrum analyzer for the CTRL87 `16 × 12` dot-matrix display.
//!
//! Captures system audio output via PipeWire/PulseAudio (`parec --device=@DEFAULT_MONITOR@`,
//! falling back to `pw-record`), computes a 1024-point Hann-windowed radix-2 FFT, maps into
//! 16 log-spaced frequency bands (50 Hz–15 kHz) with rolling AGC and silence gating, and streams
//! 16 bar levels (`0..=96`, 8 sub-levels per LED row) to the keyboard over USB CDC-ACM
//! (`display spec <style> <32hex>`) or the 2.4 GHz dongle (`0xAA 0xC1` fire-and-forget report).
//!
//! Hotplug-aware: if the keyboard is unplugged, asleep, or switches between USB and 2.4 GHz,
//! the transport drops cleanly and retries automatically every 2 seconds.

use std::f32::consts::TAU;
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant, SystemTime};

use serde::{Deserialize, Serialize};

use crate::api::CancelToken;
use crate::device::{self, DONGLE_REPORT_LEN, DongleConsole, RF_VENDOR_MAGIC};
use crate::{Error, Result};

/// Audio capture sample rate (Hz).
pub const SAMPLE_RATE: u32 = 48_000;
/// Radix-2 FFT window size (samples, ~21.3 ms at 48 kHz).
pub const FFT_SIZE: usize = 1024;
/// Number of spectrum columns on the CTRL87 display.
pub const BANDS: usize = 16;
/// Maximum per-column bar level (`12 rows * 8 sub-levels`).
pub const MAX_LEVEL: u8 = 96;
/// 2.4 GHz vendor command byte for fire-and-forget spectrum frames (`0xAA 0xC1`).
const RF_CMD_SPECTRUM: u8 = 0xC1;
/// Minimum interval between reconnect attempts when the keyboard is absent.
const RECONNECT_INTERVAL: Duration = Duration::from_secs(2);

/// On-device visualizer style (`firmware/src/app/spectrum_fx.rs`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum SpectrumStyle {
    /// Classic green → amber → red VU meter with white peak caps.
    #[default]
    Vu = 0,
    /// Follows the keyboard's active display colour / live rainbow (`Fn+PgUp`).
    Theme = 1,
    /// Cyan → magenta → hot-pink synthwave gradient.
    Synth = 2,
    /// Symmetrical Winamp-style mirror bars radiating from center.
    Mirror = 3,
    /// Audio-reactive upward fire heatmap.
    Fire = 4,
    /// Real-time 16-sample time-domain oscilloscope waveform.
    Scope = 5,
    /// Milkdrop-style concentric pulsing tunnel rings.
    Tunnel = 6,
    /// Audio-driven Matrix digital rain.
    Rain = 7,
    /// Hotline Miami Headbopper — Jacket (Rooster Mask) + Miami sunset equalizer.
    Rooster = 8,
    /// Hotline Miami Headbopper — Neon Shades + Miami sunset equalizer.
    Shades = 9,
}

impl SpectrumStyle {
    /// Canonical list of distinct audio visualizations (eliminating colour-only duplicates).
    pub const CANONICAL: [Self; 7] =
        [Self::Vu, Self::Mirror, Self::Fire, Self::Scope, Self::Tunnel, Self::Rain, Self::Rooster];

    /// Wire style ID expected by the CTRL87 firmware (`0..=9`).
    #[must_use]
    pub const fn id(self) -> u8 {
        self as u8
    }

    /// Stable CLI / GSettings identifier for this visualization.
    #[must_use]
    pub const fn cli_id(self) -> &'static str {
        match self {
            Self::Vu => "vu",
            Self::Theme => "theme",
            Self::Synth => "synth",
            Self::Mirror => "mirror",
            Self::Fire => "fire",
            Self::Scope => "scope",
            Self::Tunnel => "tunnel",
            Self::Rain => "rain",
            Self::Rooster => "headbopper",
            Self::Shades => "shades",
        }
    }

    /// Display name shown in the Companion app and GNOME Quick Settings.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Vu => "Spectrum Bars",
            Self::Theme => "Keyboard Theme",
            Self::Synth => "Synthwave",
            Self::Mirror => "Winamp Mirror",
            Self::Fire => "Audio Fire",
            Self::Scope => "Oscilloscope",
            Self::Tunnel => "Milkdrop",
            Self::Rain => "Matrix Rain",
            Self::Rooster => "Headbopper",
            Self::Shades => "Neon Shades",
        }
    }

    /// Short description shown in the Companion app Assets section.
    #[must_use]
    pub const fn description(self) -> &'static str {
        match self {
            Self::Vu | Self::Theme | Self::Synth => "Classic 16-band vertical bar analyzer with peak caps",
            Self::Mirror => "Symmetrical Winamp-style bars radiating from center",
            Self::Fire => "Audio-reactive upward flame heatmap",
            Self::Scope => "2-pixel-wide real-time time-domain waveform",
            Self::Tunnel => "Beat-triggered shockwave rings and audio-warped plasma",
            Self::Rain => "Audio-driven digital rain streaks",
            Self::Rooster | Self::Shades => "Rhythm-bobbing Hotline Miami character head",
        }
    }

    /// Ordered colour-theme (or character) labels for this visualization (`0..N`).
    #[must_use]
    pub const fn themes(self) -> &'static [&'static str] {
        match self {
            Self::Vu | Self::Theme | Self::Synth => &["Classic VU", "Synthwave", "Keyboard Theme", "Ocean", "Sunset"],
            Self::Mirror => &["Rainbow", "Synthwave", "Classic VU", "Ocean", "Keyboard Theme"],
            Self::Fire => &["Classic Fire", "Blue Plasma", "Toxic Green", "Synthwave", "Keyboard Theme"],
            Self::Scope => &["Cyan CRT", "Green Phosphor", "Synthwave", "Amber CRT", "Keyboard Theme"],
            Self::Tunnel => &["Psychedelic Rainbow", "Synthwave", "Sunset Plasma", "Ocean", "Keyboard Theme"],
            Self::Rain => &["Matrix Green", "Cyber Cyan", "Red Alert", "Synthwave", "Keyboard Theme"],
            Self::Rooster | Self::Shades => &["Rooster Mask", "Neon Shades"],
        }
    }
}

/// Persisted per-visualization colour theme selections shared between `ctrl87-companion` and `ctrl87 spectrum`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SpectrumThemeConfig {
    pub vu: u8,
    pub mirror: u8,
    pub fire: u8,
    pub scope: u8,
    pub tunnel: u8,
    pub rain: u8,
    pub headbopper: u8,
}

impl SpectrumThemeConfig {
    /// Default config file path shared between host CLI and Flatpak (`~/.config/ctrl87-companion/spectrum.json`).
    #[must_use]
    pub fn default_config_path() -> Option<PathBuf> {
        // Inside Flatpak, XDG_CONFIG_HOME points to ~/.var/app/<id>/config while
        // `--filesystem=xdg-config/ctrl87-companion:create` exposes ~/.config/ctrl87-companion.
        if !Path::new("/.flatpak-info").exists()
            && let Ok(xdg) = std::env::var("XDG_CONFIG_HOME")
            && !xdg.is_empty()
        {
            return Some(PathBuf::from(xdg).join("ctrl87-companion").join("spectrum.json"));
        }
        std::env::var("HOME")
            .ok()
            .filter(|h| !h.is_empty())
            .map(|h| PathBuf::from(h).join(".config").join("ctrl87-companion").join("spectrum.json"))
    }

    /// Load theme selections from `path`, falling back to defaults if missing or unreadable.
    #[must_use]
    pub fn load(path: &Path) -> Self {
        fs::read_to_string(path).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
    }

    /// Load theme selections from [`Self::default_config_path`].
    #[must_use]
    pub fn load_default() -> Self {
        Self::default_config_path().map_or_else(Self::default, |p| Self::load(&p))
    }

    /// Save theme selections to `path`, creating parent directories as needed.
    pub fn save(&self, path: &Path) -> Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .map_err(|source| Error::Io { context: format!("creating {}", parent.display()), source })?;
        }
        let json = serde_json::to_string_pretty(self).map_err(|e| Error::Asset(e.to_string()))?;
        fs::write(path, json).map_err(|source| Error::Io { context: format!("writing {}", path.display()), source })
    }

    /// Save theme selections to [`Self::default_config_path`].
    pub fn save_default(&self) -> Result<()> {
        let path = Self::default_config_path()
            .ok_or_else(|| Error::Asset("could not resolve config directory for spectrum.json".into()))?;
        self.save(&path)
    }

    /// Active theme index (`0..themes.len()`) for `style`.
    #[must_use]
    pub fn theme_for(&self, style: SpectrumStyle) -> u8 {
        let raw = match style {
            SpectrumStyle::Vu => self.vu,
            SpectrumStyle::Theme => 2,
            SpectrumStyle::Synth | SpectrumStyle::Shades => 1,
            SpectrumStyle::Mirror => self.mirror,
            SpectrumStyle::Fire => self.fire,
            SpectrumStyle::Scope => self.scope,
            SpectrumStyle::Tunnel => self.tunnel,
            SpectrumStyle::Rain => self.rain,
            SpectrumStyle::Rooster => self.headbopper,
        };
        let max = style.themes().len().saturating_sub(1);
        #[allow(clippy::cast_possible_truncation)]
        raw.min(max as u8)
    }

    /// Update the active theme index for `style`.
    pub fn set_theme(&mut self, style: SpectrumStyle, theme: u8) {
        let max = style.themes().len().saturating_sub(1);
        #[allow(clippy::cast_possible_truncation)]
        let clamped = theme.min(max as u8);
        match style {
            SpectrumStyle::Vu | SpectrumStyle::Theme | SpectrumStyle::Synth => self.vu = clamped,
            SpectrumStyle::Mirror => self.mirror = clamped,
            SpectrumStyle::Fire => self.fire = clamped,
            SpectrumStyle::Scope => self.scope = clamped,
            SpectrumStyle::Tunnel => self.tunnel = clamped,
            SpectrumStyle::Rain => self.rain = clamped,
            SpectrumStyle::Rooster | SpectrumStyle::Shades => self.headbopper = clamped,
        }
    }
}

/// Which LED surfaces render the live audio spectrum (`AA C1` flags bits 1–2).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum SpectrumTarget {
    /// 16×12 dot-matrix display only (key backlights stay normal).
    Screen,
    /// 84 key backlights + 5 Esc logo LEDs only (Bank B artwork keeps playing on the screen).
    Keys,
    /// Both 16×12 display and 84 key backlights + 5 Esc logo LEDs.
    #[default]
    Both,
}

impl SpectrumTarget {
    /// Wire target flags for `0xAA 0xC1` `request[3]` and USB `display spec`.
    #[must_use]
    pub const fn flags(self) -> u8 {
        match self {
            Self::Screen => 0x02,
            Self::Keys => 0x04,
            Self::Both => 0x06,
        }
    }
}

/// Extra per-frame audio telemetry carried in `AA C1` bytes `20..24` (`bass`, `mid`, `high`, `beat` in `0..=255`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SpectrumMeta {
    pub bass: u8,
    pub mid: u8,
    pub high: u8,
    pub beat: u8,
}

impl SpectrumMeta {
    #[must_use]
    pub const fn to_bytes(self) -> [u8; 4] {
        [self.bass, self.mid, self.high, self.beat]
    }
}

/// Which keyboard link to stream spectrum frames over.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum SpectrumTransportMode {
    /// Prefer USB CDC-ACM, falling back to the 2.4 GHz dongle (`36b0:2002`).
    #[default]
    Auto,
    /// USB CDC-ACM console (`1209:0001`) only.
    Usb,
    /// 2.4 GHz dongle (`36b0:2002` interface 1 `AA C1`) only.
    Wireless,
}

/// Configuration for [`run_spectrum`].
#[derive(Debug, Clone)]
pub struct SpectrumConfig {
    /// Visual palette / animation style.
    pub style: SpectrumStyle,
    /// Optional explicit colour theme index (`0..=15`); `None` loads and hot-reloads from `spectrum.json`.
    pub theme: Option<u8>,
    /// Target LED surface (`Screen`, `Keys`, or `Both`).
    pub target: SpectrumTarget,
    /// Transport selection mode.
    pub transport: SpectrumTransportMode,
    /// Target frame rate in Hz (clamped to `5..=50`).
    pub fps: u8,
    /// Sensitivity multiplier (`1.0` default).
    pub gain: f32,
    /// Noise floor in dBFS (`-54.0` default).
    pub floor_db: f32,
    /// Optional PulseAudio/PipeWire capture device (default: `@DEFAULT_MONITOR@`).
    pub device: Option<String>,
}

impl Default for SpectrumConfig {
    fn default() -> Self {
        Self {
            style: SpectrumStyle::Vu,
            theme: None,
            target: SpectrumTarget::Both,
            transport: SpectrumTransportMode::Auto,
            fps: 30,
            gain: 1.0,
            floor_db: -54.0,
            device: None,
        }
    }
}

/// Pack target bits (`0..=3`) and colour theme nibble (`4..=7`) into the wire `flags` byte.
#[must_use]
pub const fn encode_flags(target: SpectrumTarget, theme: u8) -> u8 {
    ((theme & 0x0F) << 4) | target.flags()
}

/// Format a USB CDC-ACM `display spec` command line for 16 bar levels (`0..=96`), target/theme flags, and telemetry.
#[must_use]
pub fn format_usb_command(
    style: SpectrumStyle,
    target: SpectrumTarget,
    theme: u8,
    bars: &[u8; BANDS],
    meta: SpectrumMeta,
) -> String {
    use std::fmt::Write as _;

    let mut cmd = String::with_capacity(64);
    let _ = write!(cmd, "display spec {} ", style.id());
    for &b in bars {
        let _ = write!(cmd, "{:02x}", b.min(MAX_LEVEL));
    }
    let m = meta.to_bytes();
    let _ = write!(cmd, " {:02x} {:02x}{:02x}{:02x}{:02x}\r", encode_flags(target, theme), m[0], m[1], m[2], m[3]);
    cmd
}

/// Encode a 33-byte hidraw report (`report_id = 0` + 32-byte `AA C1` vendor frame) for the 2.4 GHz dongle.
#[must_use]
pub fn encode_wireless_report(
    style: SpectrumStyle,
    target: SpectrumTarget,
    theme: u8,
    bars: &[u8; BANDS],
    meta: SpectrumMeta,
    clear: bool,
) -> [u8; DONGLE_REPORT_LEN + 1] {
    let mut pkt = [0u8; DONGLE_REPORT_LEN + 1];
    pkt[1] = RF_VENDOR_MAGIC;
    pkt[2] = RF_CMD_SPECTRUM;
    pkt[3] = style.id();
    pkt[4] = if clear { 0x01 } else { encode_flags(target, theme) };
    if !clear {
        for (dst, &src) in pkt[5..21].iter_mut().zip(bars.iter()) {
            *dst = src.min(MAX_LEVEL);
        }
        pkt[21..25].copy_from_slice(&meta.to_bytes());
    }
    pkt
}

/// Send an immediate spectrum-clear command so the keyboard returns to its Bank B display slot without waiting for the
/// 2-second firmware idle timeout.
pub fn clear_spectrum(mode: SpectrumTransportMode) -> Result<()> {
    let mut link = SpectrumLink::connect(mode)?;
    link.clear();
    Ok(())
}

/// Precomputed bit-reversal, Hann window, and twiddle tables for real-input radix-2 FFT.
struct FastFft {
    bitrev: [usize; FFT_SIZE],
    window: [f32; FFT_SIZE],
    stages: Vec<(usize, Vec<f32>, Vec<f32>)>,
}

impl FastFft {
    #[allow(clippy::cast_precision_loss)]
    fn new() -> Self {
        let bits = FFT_SIZE.trailing_zeros();
        let mut bitrev = [0usize; FFT_SIZE];
        for (i, slot) in bitrev.iter_mut().enumerate() {
            *slot = i.reverse_bits() >> (usize::BITS - bits);
        }

        let mut window = [0.0f32; FFT_SIZE];
        let denom = (FFT_SIZE - 1) as f32;
        for (i, slot) in window.iter_mut().enumerate() {
            *slot = 0.5 * (1.0 - (TAU * i as f32 / denom).cos());
        }

        let mut stages = Vec::new();
        let mut size = 2usize;
        while size <= FFT_SIZE {
            let half = size / 2;
            let angle = -TAU / size as f32;
            let mut wr = Vec::with_capacity(half);
            let mut wi = Vec::with_capacity(half);
            for k in 0..half {
                let a = angle * k as f32;
                wr.push(a.cos());
                wi.push(a.sin());
            }
            stages.push((size, wr, wi));
            size *= 2;
        }

        Self { bitrev, window, stages }
    }

    #[allow(clippy::cast_precision_loss)]
    fn magnitudes(&self, samples: &[i16; FFT_SIZE], out: &mut [f32; FFT_SIZE / 2]) {
        let scale = 1.0 / (32768.0 * (FFT_SIZE as f32 / 4.0));
        let mut re = [0.0f32; FFT_SIZE];
        let mut im = [0.0f32; FFT_SIZE];

        for (slot, &idx) in re.iter_mut().zip(self.bitrev.iter()) {
            *slot = f32::from(samples[idx]) * self.window[idx] * scale;
        }

        for (size, wr, wi) in &self.stages {
            let half = size / 2;
            for start in (0..FFT_SIZE).step_by(*size) {
                for k in 0..half {
                    let i = start + k;
                    let j = i + half;
                    let cr = wr[k];
                    let ci = wi[k];
                    let tr = cr * re[j] - ci * im[j];
                    let ti = cr * im[j] + ci * re[j];
                    re[j] = re[i] - tr;
                    im[j] = im[i] - ti;
                    re[i] += tr;
                    im[i] += ti;
                }
            }
        }

        for k in 0..(FFT_SIZE / 2) {
            out[k] = re[k].hypot(im[k]);
        }
    }
}

/// Log-spaced FFT bin range `(lo, hi, tilt_gain)` for one display column.
#[derive(Debug, Clone, Copy)]
struct BandEdge {
    lo: usize,
    hi: usize,
    tilt: f32,
}

#[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn build_band_edges() -> [BandEdge; BANDS] {
    let f_min = 50.0_f32;
    let f_max = 15_000.0_f32;
    let bin_hz = SAMPLE_RATE as f32 / FFT_SIZE as f32;
    let ratio = (f_max / f_min).powf(1.0 / BANDS as f32);

    let mut edges = [BandEdge { lo: 1, hi: 2, tilt: 1.0 }; BANDS];
    let mut prev_hi = 1usize;
    for (b, slot) in edges.iter_mut().enumerate() {
        let f0 = f_min * ratio.powi(i32::try_from(b).unwrap_or(0));
        let f1 = f_min * ratio.powi(i32::try_from(b + 1).unwrap_or(1));
        let lo = prev_hi.max((f0 / bin_hz).round() as usize);
        let hi = (lo + 1).max((f1 / bin_hz).round() as usize).min(FFT_SIZE / 2);
        let lo = lo.min(hi - 1);
        prev_hi = hi;
        let fc = (f0 * f1).sqrt();
        let tilt = (fc / 120.0).powf(0.35);
        *slot = BandEdge { lo, hi, tilt };
    }
    edges
}

enum SpectrumLink {
    Usb(Box<dyn serialport::SerialPort>),
    Wireless(DongleConsole),
}

impl SpectrumLink {
    fn connect(mode: SpectrumTransportMode) -> Result<Self> {
        match mode {
            SpectrumTransportMode::Usb => Ok(Self::Usb(device::open_serial_console()?)),
            SpectrumTransportMode::Wireless => Ok(Self::Wireless(device::open_dongle_console()?)),
            SpectrumTransportMode::Auto => match device::open_serial_console() {
                Ok(port) => Ok(Self::Usb(port)),
                Err(_) => Ok(Self::Wireless(device::open_dongle_console()?)),
            },
        }
    }

    fn send_frame(
        &mut self,
        style: SpectrumStyle,
        target: SpectrumTarget,
        theme: u8,
        bars: &[u8; BANDS],
        meta: SpectrumMeta,
    ) -> Result<()> {
        match self {
            Self::Usb(port) => {
                let _ = port.clear(serialport::ClearBuffer::Input);
                let cmd = format_usb_command(style, target, theme, bars, meta);
                port.write_all(cmd.as_bytes()).map_err(|e| Error::Usb(format!("writing spectrum over USB: {e}")))
            }
            Self::Wireless(dongle) => {
                let report = encode_wireless_report(style, target, theme, bars, meta, false);
                dongle.write_raw(&report)
            }
        }
    }

    fn clear(&mut self) {
        match self {
            Self::Usb(port) => {
                let _ = port.write_all(b"display spec off\r");
                let _ = port.clear(serialport::ClearBuffer::Input);
            }
            Self::Wireless(dongle) => {
                let report = encode_wireless_report(
                    SpectrumStyle::Vu,
                    SpectrumTarget::Both,
                    0,
                    &[0; BANDS],
                    SpectrumMeta::default(),
                    true,
                );
                let _ = dongle.write_raw(&report);
            }
        }
    }
}

struct ChildGuard(Child);

impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn spawn_audio_capture(device: Option<&str>) -> Result<ChildGuard> {
    let dev = device.unwrap_or("@DEFAULT_MONITOR@");
    let parec = Command::new("parec")
        .args([
            "--format=s16le",
            &format!("--rate={SAMPLE_RATE}"),
            "--channels=1",
            "--latency-msec=20",
            &format!("--device={dev}"),
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn();

    if let Ok(child) = parec {
        return Ok(ChildGuard(child));
    }

    let mut pw = Command::new("pw-record");
    pw.args(["--format", "s16", "--rate", &SAMPLE_RATE.to_string(), "--channels", "1", "-"]);
    if let Some(target) = device {
        pw.args(["--target", target]);
    }
    let child = pw
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|source| Error::Io { context: "spawning parec or pw-record".into(), source })?;
    Ok(ChildGuard(child))
}

#[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn sample_waveform(samples: &[i16; FFT_SIZE], gain: f32, scope_peak: &mut f32) -> [u8; BANDS] {
    let mut max_abs = 0.0_f32;
    for &s in samples {
        let a = f32::from(s).abs();
        if a > max_abs {
            max_abs = a;
        }
    }
    *scope_peak = max_abs.max(*scope_peak * 0.96).max(1200.0);
    let mut wave = [MAX_LEVEL / 2; BANDS];
    let step = FFT_SIZE / BANDS;
    for (i, dst) in wave.iter_mut().enumerate() {
        let v = (f32::from(samples[i * step]) * gain / *scope_peak).clamp(-1.0, 1.0);
        *dst = ((v * 0.5 + 0.5) * f32::from(MAX_LEVEL)).round().clamp(0.0, f32::from(MAX_LEVEL)) as u8;
    }
    wave
}

/// Run the live spectrum analyzer loop until `cancel` is triggered or audio capture ends.
#[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation, clippy::cast_sign_loss, clippy::too_many_lines)]
pub fn run_spectrum(cfg: &SpectrumConfig, cancel: &CancelToken) -> Result<()> {
    let fps = u32::from(cfg.fps.clamp(5, 50));
    let frame_samples = ((SAMPLE_RATE / fps) as usize).max(FFT_SIZE);
    let chunk_bytes = frame_samples * 2;
    let silence_gate = (fps * 3) / 2; // 1.5 s

    let mut child = spawn_audio_capture(cfg.device.as_deref())?;
    let mut stdout = child.0.stdout.take().ok_or_else(|| Error::Asset("audio capture stdout unavailable".into()))?;

    let fft = FastFft::new();
    let edges = build_band_edges();
    let mut raw = vec![0u8; chunk_bytes];
    let mut samples = [0i16; FFT_SIZE];
    let mut mags = [0.0f32; FFT_SIZE / 2];
    let mut smooth = [0.0f32; BANDS];
    let mut agc_ref = 0.08_f32;
    let mut scope_peak = 2000.0_f32;
    let mut bass_ema = 0.0_f32;
    let mut beat_pulse = 0.0_f32;
    let mut silent_frames = 0u32;
    let mut active = false;

    let yield_lock = device::SpectrumYieldLock::open();
    let mut link: Option<SpectrumLink> = SpectrumLink::connect(cfg.transport).ok();
    let mut last_attempt = Instant::now();

    let theme_path = SpectrumThemeConfig::default_config_path();
    let mut last_theme_check = Instant::now();
    let mut last_theme_mtime: Option<SystemTime> =
        theme_path.as_deref().and_then(|p| fs::metadata(p).ok()?.modified().ok());
    let mut active_theme = cfg
        .theme
        .unwrap_or_else(|| theme_path.as_deref().map_or(0, |p| SpectrumThemeConfig::load(p).theme_for(cfg.style)));

    let floor_db = cfg.floor_db;
    let span_db = (-floor_db).max(12.0);

    while !cancel.is_cancelled() {
        if stdout.read_exact(&mut raw).is_err() {
            break;
        }

        // Analyze the latest FFT_SIZE samples for minimal latency.
        let tail = &raw[raw.len() - FFT_SIZE * 2..];
        for (dst, pair) in samples.iter_mut().zip(tail.chunks_exact(2)) {
            *dst = i16::from_le_bytes([pair[0], pair[1]]);
        }
        fft.magnitudes(&samples, &mut mags);

        let mut band_vals = [0.0f32; BANDS];
        let mut frame_peak = 0.0f32;
        for (slot, edge) in band_vals.iter_mut().zip(edges.iter()) {
            let mut acc = 0.0f32;
            for &m in &mags[edge.lo..edge.hi] {
                acc += m * m;
            }
            let count = (edge.hi - edge.lo).max(1) as f32;
            let rms = (acc / count).sqrt() * edge.tilt * cfg.gain;
            if rms > frame_peak {
                frame_peak = rms;
            }
            *slot = rms;
        }

        agc_ref = frame_peak.max(agc_ref * 0.992).max(0.015);

        let mut bars = [0u8; BANDS];
        let mut any_lit = false;
        for i in 0..BANDS {
            let norm = band_vals[i] / agc_ref;
            let db = 20.0 * (norm + 1e-9).log10();
            let target = ((db - floor_db) / span_db).clamp(0.0, 1.0);
            let alpha = if target > smooth[i] { 0.72 } else { 0.34 };
            smooth[i] += (target - smooth[i]) * alpha;
            let lvl = (smooth[i] * f32::from(MAX_LEVEL)).round() as u8;
            if lvl <= 2 {
                bars[i] = 0;
            } else {
                any_lit = true;
                bars[i] = lvl.min(MAX_LEVEL);
            }
        }

        let avg_range = |lo: usize, hi: usize| -> f32 {
            let sum: f32 = smooth[lo..hi].iter().sum();
            (sum / (hi - lo) as f32).clamp(0.0, 1.0)
        };
        let bass_f = avg_range(0, 4);
        let mid_f = avg_range(4, 10);
        let high_f = avg_range(10, 16);
        bass_ema = bass_ema * 0.92 + bass_f * 0.08;
        if bass_f > (bass_ema * 1.15 + 0.05) {
            beat_pulse = 1.0;
        } else {
            beat_pulse *= 0.82;
        }
        let meta = SpectrumMeta {
            bass: (bass_f * 255.0).round() as u8,
            mid: (mid_f * 255.0).round() as u8,
            high: (high_f * 255.0).round() as u8,
            beat: (beat_pulse.clamp(0.0, 1.0) * 255.0).round() as u8,
        };

        // For Oscilloscope mode, replace the 16 payload bytes with 16 normalized time-domain samples centered at 48.
        let payload =
            if cfg.style == SpectrumStyle::Scope { sample_waveform(&samples, cfg.gain, &mut scope_peak) } else { bars };

        let should_send = if any_lit {
            silent_frames = 0;
            active = true;
            true
        } else {
            silent_frames = silent_frames.saturating_add(1);
            if active && silent_frames <= silence_gate {
                true
            } else {
                active = false;
                false
            }
        };

        if !should_send {
            continue;
        }

        if link.is_none() && last_attempt.elapsed() >= RECONNECT_INTERVAL {
            last_attempt = Instant::now();
            link = SpectrumLink::connect(cfg.transport).ok();
        }

        if cfg.theme.is_none()
            && last_theme_check.elapsed() >= Duration::from_secs(1)
            && let Some(path) = theme_path.as_deref()
        {
            last_theme_check = Instant::now();
            let mtime = fs::metadata(path).ok().and_then(|m| m.modified().ok());
            if mtime != last_theme_mtime {
                last_theme_mtime = mtime;
                active_theme = SpectrumThemeConfig::load(path).theme_for(cfg.style);
            }
        }

        if let Some(conn) = link.as_mut() {
            // Yield cleanly whenever ctrl87-companion or another CLI command holds ConsoleLock.
            if let Some(Err(_)) =
                yield_lock.with_shared(|| conn.send_frame(cfg.style, cfg.target, active_theme, &payload, meta))
            {
                link = None;
                last_attempt = Instant::now();
            }
        }
    }

    if let Some(mut conn) = link {
        conn.clear();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
    fn fft_detects_synthetic_tones() {
        let fft = FastFft::new();
        let mut samples = [0i16; FFT_SIZE];
        for (i, s) in samples.iter_mut().enumerate() {
            let t = i as f32 / SAMPLE_RATE as f32;
            let v = 14_000.0 * (TAU * 200.0 * t).sin() + 10_000.0 * (TAU * 4_000.0 * t).sin();
            *s = v as i16;
        }
        let mut mags = [0.0f32; FFT_SIZE / 2];
        fft.magnitudes(&samples, &mut mags);

        let bin_hz = SAMPLE_RATE as f32 / FFT_SIZE as f32;
        let low_peak = mags[1..20].iter().enumerate().max_by(|a, b| a.1.total_cmp(b.1)).unwrap().0 + 1;
        let high_peak = mags[60..120].iter().enumerate().max_by(|a, b| a.1.total_cmp(b.1)).unwrap().0 + 60;
        let low_hz = low_peak as f32 * bin_hz;
        let high_hz = high_peak as f32 * bin_hz;
        assert!((180.0..=240.0).contains(&low_hz), "unexpected low peak: {low_hz} Hz");
        assert!((3900.0..=4100.0).contains(&high_hz), "unexpected high peak: {high_hz} Hz");
    }

    #[test]
    fn band_edges_are_monotonic_and_in_bounds() {
        let edges = build_band_edges();
        for (i, e) in edges.iter().enumerate() {
            assert!(e.lo >= 1 && e.hi > e.lo && e.hi <= FFT_SIZE / 2, "band {i}: {e:?}");
            if i > 0 {
                assert!(e.lo >= edges[i - 1].hi - 1);
            }
        }
    }

    #[test]
    fn wire_formats_clamp_and_encode() {
        let mut bars = [0u8; BANDS];
        bars[0] = 255;
        bars[15] = 48;
        let meta = SpectrumMeta { bass: 0xAA, mid: 0x55, high: 0x10, beat: 0xFF };

        let usb = format_usb_command(SpectrumStyle::Rooster, SpectrumTarget::Both, 1, &bars, meta);
        assert!(usb.starts_with("display spec 8 60"));
        assert!(usb.ends_with("30 16 aa5510ff\r"));

        let rf = encode_wireless_report(SpectrumStyle::Vu, SpectrumTarget::Keys, 2, &bars, meta, false);
        assert_eq!(&rf[0..5], &[0x00, 0xAA, 0xC1, 0, 0x24]);
        assert_eq!(rf[5], MAX_LEVEL);
        assert_eq!(rf[20], 48);
        assert_eq!(&rf[21..25], &[0xAA, 0x55, 0x10, 0xFF]);

        let rf_clear = encode_wireless_report(SpectrumStyle::Vu, SpectrumTarget::Both, 3, &bars, meta, true);
        assert_eq!(&rf_clear[0..5], &[0x00, 0xAA, 0xC1, 0, 1]);
        assert!(rf_clear[5..25].iter().all(|&b| b == 0));
    }

    #[test]
    fn theme_config_clamps_and_roundtrips() {
        let mut cfg = SpectrumThemeConfig::default();
        cfg.set_theme(SpectrumStyle::Vu, 2);
        cfg.set_theme(SpectrumStyle::Rooster, 99);
        assert_eq!(cfg.theme_for(SpectrumStyle::Vu), 2);
        assert_eq!(cfg.theme_for(SpectrumStyle::Rooster), 1);

        let dir = std::env::temp_dir().join(format!("ctrl87-spec-test-{}", std::process::id()));
        let path = dir.join("spectrum.json");
        cfg.save(&path).expect("save spectrum.json");
        let loaded = SpectrumThemeConfig::load(&path);
        assert_eq!(loaded, cfg);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn console_lock_yields_spectrum_while_held() {
        let yield_lock = device::SpectrumYieldLock::open();
        let exclusive = device::ConsoleLock::acquire_exclusive();
        assert!(yield_lock.with_shared(|| 42).is_none());
        drop(exclusive);
        assert_eq!(yield_lock.with_shared(|| 42), Some(42));
    }
}
