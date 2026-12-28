//! Live keyboard configuration, telemetry, and diagnostics over the Ctrl87 CDC-ACM console.

use std::fmt::Write as _;

use serde::{Deserialize, Serialize};

use crate::device;
use crate::key_layout::CTRL87_KEY_COUNT;
use crate::{Error, Result};

/// Minimum idle timeout (seconds) accepted by the Ctrl87 firmware for deep sleep and lighting idle timers.
pub const DEEP_SLEEP_MIN_SECS: u16 = 10;
/// Maximum idle timeout (seconds) accepted by the Ctrl87 firmware for deep sleep and lighting idle timers.
pub const DEEP_SLEEP_MAX_SECS: u16 = 3600;
/// Default idle timeout (seconds) offered when enabling automatic deep sleep.
pub const DEEP_SLEEP_DEFAULT_SECS: u16 = 600;

/// Default lighting idle dim timeout (seconds).
pub const IDLE_DIM_DEFAULT_SECS: u16 = 60;
/// Default lighting idle shutoff timeout (seconds).
pub const IDLE_OFF_DEFAULT_SECS: u16 = 120;
/// Minimum dimmed brightness percentage (`5..=90`).
pub const IDLE_DIM_PCT_MIN: u8 = 5;
/// Maximum dimmed brightness percentage (`5..=90`).
pub const IDLE_DIM_PCT_MAX: u8 = 90;
/// Default dimmed brightness percentage.
pub const IDLE_DIM_PCT_DEFAULT: u8 = 25;

/// Maximum perceptual brightness level for the 16 × 12 dot-matrix display (`0..=10`).
pub const DISPLAY_MAX_LEVEL: u8 = 10;
/// Maximum speed index for the 16 × 12 dot-matrix display (`0..=4`, where `0` is fastest and `4` is slowest).
pub const DISPLAY_MAX_SPEED: u8 = 4;
/// Maximum perceptual Esc logo brightness level (`0..=10`).
pub const LOGO_MAX_LEVEL: u8 = 10;
/// Maximum Esc logo speed index (`0..=4`, where `0` is fastest and `4` is slowest).
pub const LOGO_MAX_SPEED: u8 = 4;
/// Maximum perceptual key backlight brightness level (`0..=10`).
pub const BACKLIGHT_MAX_LEVEL: u8 = 10;
/// Maximum firmware preset colour index (`0..=7`).
pub const COLOUR_MAX_INDEX: u8 = 7;

/// Automatic deep sleep configuration reported by or sent to the Ctrl87 firmware.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeepSleep {
    /// Automatic deep sleep is disabled (`deep=0s`).
    Off,
    /// Enter deep sleep after the given number of idle seconds (`10..=3600`).
    AfterSeconds(u16),
}

/// Colour mode for a lighting zone (16 × 12 display or Esc logo LEDs).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ZoneColour {
    /// Automatic hue cycling (`rainbow`).
    Rainbow,
    /// One of the 8 fixed firmware preset colours (`0..=7`).
    Fixed(u8),
}

/// Full 16 × 12 dot-matrix display settings reported by `display`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DisplayConfig {
    /// Whether the display is enabled.
    pub on: bool,
    /// Active animation slot (`0` = dark/off, `1..=slot_count` = Bank B Asset Partition slots).
    pub slot: u8,
    /// Total animation slots available in the Bank B Asset Partition.
    pub slot_count: u8,
    /// Perceptual brightness level (`0..=10`).
    pub level: u8,
    /// Speed index (`0` = fastest .. `4` = slowest).
    pub speed: u8,
    /// Active colour or rainbow mode.
    pub colour: ZoneColour,
    /// Whether pressed key labels are shown on the display.
    pub key_labels: bool,
}

/// Effect mode for the 5 Esc logo LEDs (LEDs 0–4), matching `LOGO_NAMES` in `ctrl87-rmk`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum LogoMode {
    /// Logo LEDs dark (`0`: `OFF`).
    Off = 0,
    /// Colour wave across LEDs 0–4 (`1`: `WAVE`).
    Wave = 1,
    /// Smooth colour cycle (`2`: `CYCL`).
    ColourCycle = 2,
    /// Breathing pulse (`3`: `BRTH`).
    Breathing = 3,
    /// Solid static colour (`4`: `STAT`).
    Static = 4,
    /// Mirrors the Esc key's colour (`5`: `ESC`).
    MatchEscKey = 5,
}

impl LogoMode {
    /// All Esc logo effect modes in firmware index order (`0..=5`).
    pub const ALL: [Self; 6] =
        [Self::Off, Self::Wave, Self::ColourCycle, Self::Breathing, Self::Static, Self::MatchEscKey];

    /// Converts a firmware mode number (`0..=5`) into a [`LogoMode`].
    #[must_use]
    pub const fn from_u8(v: u8) -> Option<Self> {
        match v {
            0 => Some(Self::Off),
            1 => Some(Self::Wave),
            2 => Some(Self::ColourCycle),
            3 => Some(Self::Breathing),
            4 => Some(Self::Static),
            5 => Some(Self::MatchEscKey),
            _ => None,
        }
    }

    /// Returns the numeric firmware mode (`0..=5`).
    #[must_use]
    pub const fn as_u8(self) -> u8 {
        self as u8
    }

    /// Human-readable label for UI display.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Off => "Off",
            Self::Wave => "Wave",
            Self::ColourCycle => "Colour Cycle",
            Self::Breathing => "Breathing",
            Self::Static => "Static",
            Self::MatchEscKey => "Match Esc Key",
        }
    }

    /// Whether the speed control applies to this effect mode.
    #[must_use]
    pub const fn uses_speed(self) -> bool {
        matches!(self, Self::Wave | Self::ColourCycle | Self::Breathing)
    }

    /// Whether colour / rainbow controls apply to this effect mode.
    #[must_use]
    pub const fn uses_colour(self) -> bool {
        !matches!(self, Self::Off | Self::MatchEscKey)
    }
}

/// Esc logo LEDs (LEDs 0–4) settings reported by `logo`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LogoConfig {
    /// Whether the logo zone is turned on.
    pub on: bool,
    /// Active effect mode (`0..=5`).
    pub mode: LogoMode,
    /// Brightness level (`0..=5`).
    pub level: u8,
    /// Speed index (`0` = fastest .. `4` = slowest).
    pub speed: u8,
    /// Active colour or rainbow mode.
    pub colour: ZoneColour,
}

/// Idle clock scaling mode reported by `power` (`slow=off|pll|idle`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SlowSleepMode {
    /// No idle clock scaling (`off`).
    Off,
    /// Disable PLL while idle (`pll`).
    Pll,
    /// Low-voltage idle mode (`idle`).
    Idle,
}

impl SlowSleepMode {
    /// All modes in UI order.
    pub const ALL: [Self; 3] = [Self::Off, Self::Pll, Self::Idle];

    /// Console command token (`off`, `pll`, or `idle`).
    #[must_use]
    pub const fn as_cmd(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Pll => "pll",
            Self::Idle => "idle",
        }
    }

    /// Human-readable label for UI display.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Off => "Off",
            Self::Pll => "PLL Off",
            Self::Idle => "Low-Voltage Idle",
        }
    }

    /// Parses a console token (`off`, `pll`, `idle`).
    #[must_use]
    pub fn parse_token(s: &str) -> Option<Self> {
        match s {
            "off" => Some(Self::Off),
            "pll" => Some(Self::Pll),
            "idle" => Some(Self::Idle),
            _ => None,
        }
    }
}

/// Lighting and display idle dimming / shutoff timeouts reported by `backlight idle`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LightingIdleConfig {
    /// Seconds of inactivity before dimming (`0` = disabled, else `10..=3600`).
    pub dim_after_secs: u16,
    /// Seconds of inactivity before turning off (`0` = disabled, else `10..=3600`).
    pub off_after_secs: u16,
    /// Brightness percentage while dimmed (`5..=90`).
    pub dim_percent: u8,
}

/// Battery charge state reported by `battery`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BatteryChargeState {
    /// Running on battery (`discharging`).
    Discharging,
    /// Actively charging (`charging`).
    Charging,
    /// Fully charged on external power (`full`).
    Full,
}

/// Live battery telemetry reported by `battery`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BatteryStatus {
    /// Cell voltage in millivolts (`0` if not yet measured).
    pub millivolts: u16,
    /// Estimated state of charge (`0..=100`).
    pub percent: u8,
    /// Current charging state.
    pub state: BatteryChargeState,
}

/// Active keystroke output transport.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WirelessOutput {
    /// Wired USB HID.
    Usb,
    /// 2.4 GHz proprietary dongle.
    Radio24G,
    /// Bluetooth LE slot (`1..=3`).
    Ble(u8),
}

/// Bluetooth LE link state reported by `ble`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BleLinkState {
    /// BLE radio is off.
    Off,
    /// BLE is enabled but idle.
    Idle,
    /// BLE is advertising.
    Advertising,
    /// BLE is connected to a host.
    Connected,
}

/// Combined wireless status reported by `radio` and `ble`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WirelessStatus {
    /// Active keystroke output transport.
    pub output: WirelessOutput,
    /// Whether the 2.4 GHz radio is currently active.
    pub radio_on: bool,
    /// Current 2.4 GHz radio channel if active.
    pub radio_channel: Option<u8>,
    /// Current BLE link state if reported.
    pub ble_state: Option<BleLinkState>,
    /// Active BLE slot (`1..=3`) if reported.
    pub ble_slot: Option<u8>,
}

/// Compile-time diagnostic feature flags reported by `info` (`diag: ...`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DiagFeatures {
    /// `diag-crash` (`crash` command and crash dump persistence).
    pub crash: bool,
    /// `diag-logs` (boot and status log ring buffer).
    pub logs: bool,
    /// `diag-console` (bring-up and extra console diagnostics).
    pub console: bool,
}

/// Compile-time user feature flags reported by `info` (`feat: ...`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools)]
pub struct FirmwareFeatures {
    /// `feat-ble`: Bluetooth LE stack and BT1–BT3 profiles.
    pub ble: bool,
    /// `feat-radio`: 2.4 GHz SmartRF dongle link.
    pub radio: bool,
    /// `feat-display`: 16 × 12 dot-matrix display animations and `display` command.
    pub display: bool,
    /// `feat-backlight`: Key backlight effects, Esc logo LEDs, and per-key lighting.
    pub backlight: bool,
    /// `feat-spectrum`: Live audio spectrum visualizer on display & keys.
    pub spectrum: bool,
}

impl FirmwareFeatures {
    /// All user features enabled (assumed for older firmware without a `feat:` line).
    pub const ALL: Self = Self { ble: true, radio: true, display: true, backlight: true, spectrum: true };
}

impl Default for FirmwareFeatures {
    fn default() -> Self {
        Self::ALL
    }
}

/// Firmware build and diagnostic summary reported by `info`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FirmwareInfo {
    /// Firmware version string (e.g. `M4 0.58.0 (RMK 0.9 + BLE)`).
    pub version: String,
    /// Unused stack bytes reported by `stack <free>/<total> free`.
    pub stack_free: Option<u32>,
    /// Total stack bytes reported by `stack <free>/<total> free`.
    pub stack_total: Option<u32>,
    /// Compile-time `diag-*` features (`None` on older firmware without a `diag:` line).
    pub diag: Option<DiagFeatures>,
    /// Compile-time `feat-*` user features (`None` on older firmware without a `feat:` line).
    pub features: Option<FirmwareFeatures>,
    /// USB connection state reported by `usb: <state>`.
    pub usb_state: Option<String>,
    /// Active output reported by `output: <out>; radio: ...`.
    pub output: Option<String>,
    /// Radio status suffix from `output: ...; radio: <summary>`.
    pub radio_summary: Option<String>,
}

/// Crash log state reported by `crash`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CrashLogStatus {
    /// Firmware was built without `diag-crash` (`crash: not available`).
    Unavailable,
    /// Firmware reported crash telemetry.
    Available {
        /// `true` when `latest:` contains a recorded crash (not `none recorded`).
        has_crash: bool,
        /// Total recorded crash count.
        crashes: u32,
        /// Unacknowledged crash alert count.
        alert: u32,
        /// Cleaned raw console text suitable for display and copying.
        raw: String,
    },
}

/// RMK keymap storage status reported by `keymap`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeymapStatus {
    /// Storage start address in flash.
    pub start: u32,
    /// Storage end address in flash.
    pub end: u32,
    /// Whether RMK flagged the storage region as unreadable.
    pub unreadable: bool,
    /// Keymap CRC32 reported by RMK.
    pub crc: u32,
    /// Storage error count.
    pub errors: u32,
    /// Cleaned raw console text.
    pub raw: String,
}

/// Persisted custom per-key static RGB colour map (84 keys = LEDs `5..=88`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PerKeyColors {
    /// RGB `[R, G, B]` for each key index `0..84`.
    pub keys: [[u8; 3]; CTRL87_KEY_COUNT],
}

impl Default for PerKeyColors {
    fn default() -> Self {
        Self { keys: [[0; 3]; CTRL87_KEY_COUNT] }
    }
}

#[derive(Serialize, Deserialize)]
struct PerKeyColorsJson {
    format: String,
    keys: Vec<String>,
}

impl PerKeyColors {
    /// Serializes the 84-key colour map to a portable JSON string (`#RRGGBB` array).
    pub fn to_json_string(&self) -> Result<String> {
        let payload = PerKeyColorsJson {
            format: String::from("ctrl87-per-key-rgb-v1"),
            keys: self.keys.iter().map(|[r, g, b]| format!("#{r:02X}{g:02X}{b:02X}")).collect(),
        };
        serde_json::to_string_pretty(&payload).map_err(|e| Error::Protocol(format!("encoding per-key JSON: {e}")))
    }

    /// Parses a portable JSON colour map (`84` `#RRGGBB` or `RRGGBB` hex entries).
    pub fn from_json_str(text: &str) -> Result<Self> {
        let payload: PerKeyColorsJson =
            serde_json::from_str(text).map_err(|e| Error::Protocol(format!("invalid per-key JSON: {e}")))?;
        if payload.keys.len() != CTRL87_KEY_COUNT {
            return Err(Error::Protocol(format!(
                "expected {CTRL87_KEY_COUNT} key colours in JSON, found {}",
                payload.keys.len()
            )));
        }
        let mut keys = [[0u8; 3]; CTRL87_KEY_COUNT];
        for (dst, hex) in keys.iter_mut().zip(&payload.keys) {
            let clean = hex.trim().strip_prefix('#').unwrap_or(hex.trim());
            *dst = parse_rgb_hex(clean)
                .ok_or_else(|| Error::Protocol(format!("invalid RGB hex entry '{hex}' in per-key JSON")))?;
        }
        Ok(Self { keys })
    }
}

/// Key backlight power and brightness reported by `backlight` (`keys: ...`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BacklightConfig {
    /// Whether the key backlight is enabled.
    pub on: bool,
    /// Perceptual brightness level (`0..=10`).
    pub level: u8,
}

/// Live configuration read from a connected Ctrl87 keyboard.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct KeyboardConfig {
    /// Compile-time user features reported by `info` (`FirmwareFeatures::ALL` on older firmware).
    pub features: FirmwareFeatures,
    /// Whether pressed key labels are shown on the 16 × 12 dot-matrix display (`None` if not reported).
    pub display_key_labels: Option<bool>,
    /// Full 16 × 12 dot-matrix display settings (`None` on older firmware that only reports labels).
    pub display: Option<DisplayConfig>,
    /// Esc logo LEDs (LEDs 0–4) settings (`None` on older firmware).
    pub logo: Option<LogoConfig>,
    /// Key backlight power and brightness (`None` on older firmware that only reports `idle:`).
    pub backlight: Option<BacklightConfig>,
    /// Automatic deep sleep setting (`None` if not reported by this firmware).
    pub deep_sleep: Option<DeepSleep>,
    /// Idle clock scaling mode (`None` if not reported).
    pub slow_sleep: Option<SlowSleepMode>,
    /// Lighting & display idle dim/off timeouts (`None` on older firmware).
    pub lighting_idle: Option<LightingIdleConfig>,
    /// Live battery status (`None` if not reported).
    pub battery: Option<BatteryStatus>,
    /// Active wireless output and radio/BLE state (`None` if not reported).
    pub wireless: Option<WirelessStatus>,
    /// Crash log status (`None` if not queried/reported).
    pub crash_log: Option<CrashLogStatus>,
}

// ---------------------------------------------------------------------------
// Pure console response parsers
// ---------------------------------------------------------------------------

/// Parses the `display:` response line from the Ctrl87 console for key label visibility.
///
/// Only matches lines whose trimmed text starts with `"display:"`, ignoring echoed commands such as
/// `"display labels on"`.
#[must_use]
pub fn parse_display_labels(text: &str) -> Option<bool> {
    for line in text.lines() {
        let trimmed = line.trim();
        if !trimmed.starts_with("display:") {
            continue;
        }
        if let Some((_, rest)) = trimmed.split_once(", labels ") {
            if let Some(after) = rest.strip_prefix("on")
                && is_label_boundary(after)
            {
                return Some(true);
            }
            if let Some(after) = rest.strip_prefix("off")
                && is_label_boundary(after)
            {
                return Some(false);
            }
        }
    }
    None
}

fn is_label_boundary(after: &str) -> bool {
    after.is_empty() || after.starts_with(|c: char| c.is_ascii_whitespace() || c == '(' || c == ',')
}

/// Parses a full `display:` response line such as:
/// `display: on, slot 1 level 2 speed 2 colour rainbow, labels on (5 slot(s) in bank B)`
#[must_use]
pub fn parse_display_config(text: &str) -> Option<DisplayConfig> {
    for line in text.lines() {
        let trimmed = line.trim();
        let Some(rest) = trimmed.strip_prefix("display:") else {
            continue;
        };
        let rest = rest.trim();
        let (on_str, rest) = rest.split_once(',')?;
        let on = match on_str.trim() {
            "on" => true,
            "off" => false,
            _ => continue,
        };
        let (middle, labels_part) = rest.split_once(", labels ")?;
        let key_labels = if let Some(after) = labels_part.strip_prefix("on")
            && is_label_boundary(after)
        {
            true
        } else if let Some(after) = labels_part.strip_prefix("off")
            && is_label_boundary(after)
        {
            false
        } else {
            continue;
        };

        let mut tokens = middle.split_whitespace();
        let mut slot = None;
        let mut level = None;
        let mut speed = None;
        let mut colour = None;
        while let Some(tok) = tokens.next() {
            match tok {
                "slot" => slot = tokens.next().and_then(|v| v.parse::<u8>().ok()),
                "level" => level = tokens.next().and_then(|v| v.parse::<u8>().ok()),
                "speed" => speed = tokens.next().and_then(|v| v.parse::<u8>().ok()),
                "colour" => colour = tokens.next().and_then(parse_zone_colour),
                _ => {}
            }
        }
        let (Some(slot), Some(level), Some(speed), Some(colour)) = (slot, level, speed, colour) else {
            continue;
        };
        if level > DISPLAY_MAX_LEVEL || speed > DISPLAY_MAX_SPEED {
            continue;
        }
        let slot_count = labels_part
            .split_once('(')
            .and_then(|(_, after)| after.split_whitespace().next())
            .and_then(|n| n.parse::<u8>().ok())
            .unwrap_or(0);
        return Some(DisplayConfig { on, slot, slot_count, level, speed, colour, key_labels });
    }
    None
}

fn parse_zone_colour(token: &str) -> Option<ZoneColour> {
    let clean = token.trim_end_matches(',');
    if clean == "rainbow" {
        return Some(ZoneColour::Rainbow);
    }
    let idx: u8 = clean.parse().ok()?;
    (idx <= COLOUR_MAX_INDEX).then_some(ZoneColour::Fixed(idx))
}

/// Parses a `logo:` response line such as:
/// `logo: off, mode 1 level 3 speed 3 colour rainbow`
#[must_use]
pub fn parse_logo_config(text: &str) -> Option<LogoConfig> {
    for line in text.lines() {
        let trimmed = line.trim();
        let Some(rest) = trimmed.strip_prefix("logo:") else {
            continue;
        };
        let rest = rest.trim();
        let Some((on_str, middle)) = rest.split_once(',') else {
            continue;
        };
        let on = match on_str.trim() {
            "on" => true,
            "off" => false,
            _ => continue,
        };
        let mut tokens = middle.split_whitespace();
        let mut mode = None;
        let mut level = None;
        let mut speed = None;
        let mut colour = None;
        while let Some(tok) = tokens.next() {
            match tok {
                "mode" => mode = tokens.next().and_then(|v| v.parse::<u8>().ok()).and_then(LogoMode::from_u8),
                "level" => level = tokens.next().and_then(|v| v.parse::<u8>().ok()),
                "speed" => speed = tokens.next().and_then(|v| v.parse::<u8>().ok()),
                "colour" => colour = tokens.next().and_then(parse_zone_colour),
                _ => {}
            }
        }
        if let (Some(mode), Some(level), Some(speed), Some(colour)) = (mode, level, speed, colour)
            && level <= LOGO_MAX_LEVEL
            && speed <= LOGO_MAX_SPEED
        {
            return Some(LogoConfig { on, mode, level, speed, colour });
        }
    }
    None
}

/// Parses the `power:` response line from the Ctrl87 console for the automatic deep sleep setting.
///
/// Only matches lines whose trimmed text starts with `"power:"`, ignoring echoed commands such as
/// `"power deep 300"`.
#[must_use]
pub fn parse_power_deep_sleep(text: &str) -> Option<DeepSleep> {
    for line in text.lines() {
        let trimmed = line.trim();
        if !trimmed.starts_with("power:") {
            continue;
        }
        for token in trimmed.split_whitespace() {
            if let Some(secs_str) = token.strip_prefix("deep=").and_then(|s| s.strip_suffix('s')) {
                let secs: u16 = secs_str.parse().ok()?;
                return match secs {
                    0 => Some(DeepSleep::Off),
                    DEEP_SLEEP_MIN_SECS..=DEEP_SLEEP_MAX_SECS => Some(DeepSleep::AfterSeconds(secs)),
                    _ => None,
                };
            }
        }
    }
    None
}

/// Parses `slow=off|pll|idle` from a `power:` response line.
#[must_use]
pub fn parse_power_slow(text: &str) -> Option<SlowSleepMode> {
    for line in text.lines() {
        let trimmed = line.trim();
        if !trimmed.starts_with("power:") {
            continue;
        }
        for token in trimmed.split_whitespace() {
            if let Some(val) = token.strip_prefix("slow=") {
                return SlowSleepMode::parse_token(val);
            }
        }
    }
    None
}

/// Parses a `keys:` response line from `backlight` such as:
/// `keys: on, mode 1 level 7 speed 1 colour rainbow`
#[must_use]
pub fn parse_backlight_config(text: &str) -> Option<BacklightConfig> {
    for line in text.lines() {
        let trimmed = line.trim();
        let Some(rest) = trimmed.strip_prefix("keys:") else {
            continue;
        };
        let rest = rest.trim();
        let Some((on_str, middle)) = rest.split_once(',') else {
            continue;
        };
        let on = match on_str.trim() {
            "on" => true,
            "off" => false,
            _ => continue,
        };
        let mut tokens = middle.split_whitespace();
        let mut level = None;
        while let Some(tok) = tokens.next() {
            if tok == "level" {
                level = tokens.next().and_then(|v| v.parse::<u8>().ok());
            }
        }
        if let Some(level) = level
            && level <= BACKLIGHT_MAX_LEVEL
        {
            return Some(BacklightConfig { on, level });
        }
    }
    None
}

/// Parses `idle: dim=60s off=120s pct=25%` from `backlight` / `backlight idle`.
#[must_use]
pub fn parse_lighting_idle(text: &str) -> Option<LightingIdleConfig> {
    for line in text.lines() {
        let trimmed = line.trim();
        if !trimmed.starts_with("idle:") {
            continue;
        }
        let mut dim = None;
        let mut off = None;
        let mut pct = None;
        for token in trimmed.split_whitespace() {
            if let Some(v) = token.strip_prefix("dim=").and_then(|s| s.strip_suffix('s')) {
                dim = v.parse::<u16>().ok();
            } else if let Some(v) = token.strip_prefix("off=").and_then(|s| s.strip_suffix('s')) {
                off = v.parse::<u16>().ok();
            } else if let Some(v) = token.strip_prefix("pct=").and_then(|s| s.strip_suffix('%')) {
                pct = v.parse::<u8>().ok();
            }
        }
        if let (Some(dim_after_secs), Some(off_after_secs), Some(dim_percent)) = (dim, off, pct) {
            let dim_ok = dim_after_secs == 0 || (DEEP_SLEEP_MIN_SECS..=DEEP_SLEEP_MAX_SECS).contains(&dim_after_secs);
            let off_ok = off_after_secs == 0 || (DEEP_SLEEP_MIN_SECS..=DEEP_SLEEP_MAX_SECS).contains(&off_after_secs);
            let pct_ok = (IDLE_DIM_PCT_MIN..=IDLE_DIM_PCT_MAX).contains(&dim_percent);
            if dim_ok && off_ok && pct_ok {
                return Some(LightingIdleConfig { dim_after_secs, off_after_secs, dim_percent });
            }
        }
    }
    None
}

/// Parses `battery: 4056 mV, 84%, charging` from `battery`.
#[must_use]
pub fn parse_battery(text: &str) -> Option<BatteryStatus> {
    for line in text.lines() {
        let trimmed = line.trim();
        let Some(rest) = trimmed.strip_prefix("battery:") else {
            continue;
        };
        let parts: Vec<&str> = rest.split(',').map(str::trim).collect();
        if parts.len() < 3 {
            continue;
        }
        let millivolts: u16 = parts[0].strip_suffix("mV")?.trim().parse().ok()?;
        let percent: u8 = parts[1].strip_suffix('%')?.trim().parse().ok()?;
        if percent > 100 {
            continue;
        }
        let state = match parts[2] {
            "charging" => BatteryChargeState::Charging,
            "full" => BatteryChargeState::Full,
            "discharging" => BatteryChargeState::Discharging,
            _ => continue,
        };
        return Some(BatteryStatus { millivolts, percent, state });
    }
    None
}

/// Parses `output: USB; radio: off` or `output: 2.4G; radio: ch 12 ok=5 loss=0`.
#[must_use]
pub fn parse_radio_status(text: &str) -> Option<(WirelessOutput, bool, Option<u8>)> {
    for line in text.lines() {
        let trimmed = line.trim();
        let Some(rest) = trimmed.strip_prefix("output:") else {
            continue;
        };
        let Some((out_part, radio_part)) = rest.split_once("; radio:") else {
            continue;
        };
        let output = match out_part.trim() {
            "USB" => WirelessOutput::Usb,
            "2.4G" => WirelessOutput::Radio24G,
            "BLE" => WirelessOutput::Ble(1),
            _ => continue,
        };
        let radio_part = radio_part.trim();
        if radio_part == "off" {
            return Some((output, false, None));
        }
        let channel =
            radio_part.strip_prefix("ch ").and_then(|s| s.split_whitespace().next()).and_then(|s| s.parse::<u8>().ok());
        return Some((output, true, channel));
    }
    None
}

/// Parses `ble: {off|idle|adv|conn} p{0..2} ...` from `ble`.
///
/// Converts RMK's 0-based profile `p0..p2` to 1-based user slot `1..=3`.
#[must_use]
pub fn parse_ble_status(text: &str) -> Option<(BleLinkState, u8)> {
    for line in text.lines() {
        let trimmed = line.trim();
        let Some(rest) = trimmed.strip_prefix("ble:") else {
            continue;
        };
        let mut tokens = rest.split_whitespace();
        let state = match tokens.next()? {
            "off" => BleLinkState::Off,
            "idle" => BleLinkState::Idle,
            "adv" => BleLinkState::Advertising,
            "conn" => BleLinkState::Connected,
            _ => continue,
        };
        let profile_tok = tokens.next()?;
        let profile_idx: u8 = profile_tok.strip_prefix('p')?.parse().ok()?;
        if profile_idx > 2 {
            continue;
        }
        return Some((state, profile_idx + 1));
    }
    None
}

/// Parses `info` output for firmware version, stack headroom, `diag:`/`feat:` flags, USB state, and radio output.
#[must_use]
pub fn parse_firmware_info(text: &str) -> Option<FirmwareInfo> {
    let mut version = None;
    let mut stack_free = None;
    let mut stack_total = None;
    let mut diag = None;
    let mut features = None;
    let mut usb_state = None;
    let mut output = None;
    let mut radio_summary = None;

    for line in text.lines() {
        let trimmed = line.trim();
        if version.is_none() {
            if let Some((ver, after)) = trimmed.split_once("; stack ") {
                version = Some(ver.trim().to_owned());
                if let Some(ratio) = after.split_whitespace().next()
                    && let Some((free_s, total_s)) = ratio.split_once('/')
                {
                    stack_free = free_s.parse::<u32>().ok();
                    stack_total = total_s.parse::<u32>().ok();
                }
            } else if let Some((ver, _)) = trimmed.split_once("; sysclk") {
                version = Some(ver.trim().to_owned());
            }
        }
        if let Some(rest) = trimmed.strip_prefix("diag:") {
            let mut f = DiagFeatures { crash: false, logs: false, console: false };
            for item in rest.split(',').map(str::trim) {
                match item {
                    "crash" => f.crash = true,
                    "logs" => f.logs = true,
                    "console" => f.console = true,
                    _ => {}
                }
            }
            diag = Some(f);
        } else if let Some(rest) = trimmed.strip_prefix("feat:") {
            let mut f =
                FirmwareFeatures { ble: false, radio: false, display: false, backlight: false, spectrum: false };
            for item in rest.split(',').map(str::trim) {
                match item {
                    "ble" => f.ble = true,
                    "radio" => f.radio = true,
                    "display" => f.display = true,
                    "backlight" => f.backlight = true,
                    "spectrum" => f.spectrum = true,
                    _ => {}
                }
            }
            features = Some(f);
        } else if let Some(rest) = trimmed.strip_prefix("usb:") {
            let s = rest.trim();
            if !s.is_empty() {
                usb_state = Some(s.to_owned());
            }
        } else if let Some(rest) = trimmed.strip_prefix("output:")
            && let Some((out_part, radio_part)) = rest.split_once("; radio:")
        {
            output = Some(out_part.trim().to_owned());
            radio_summary = Some(radio_part.trim().to_owned());
        }
    }

    let version = version?;
    Some(FirmwareInfo { version, stack_free, stack_total, diag, features, usb_state, output, radio_summary })
}

/// Parses `crash` / `crash clear` output into [`CrashLogStatus`].
#[must_use]
pub fn parse_crash_log(text: &str) -> Option<CrashLogStatus> {
    let mut crashes = None;
    let mut alert = None;
    let mut has_crash = None;
    let mut relevant_lines = Vec::new();

    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed == "crash: not available" {
            return Some(CrashLogStatus::Unavailable);
        }
        if trimmed.starts_with("crash: start ") {
            relevant_lines.push(trimmed);
            for tok in trimmed.split_whitespace() {
                if let Some(v) = tok.strip_prefix("crashes=") {
                    crashes = v.parse::<u32>().ok();
                } else if let Some(v) = tok.strip_prefix("alert=") {
                    alert = v.parse::<u32>().ok();
                }
            }
        } else if let Some(rest) = trimmed.strip_prefix("latest:") {
            relevant_lines.push(trimmed);
            let rest = rest.trim();
            has_crash = Some(!rest.starts_with("none recorded"));
        } else if trimmed.starts_with("crash alert dismissed") {
            relevant_lines.push(trimmed);
        }
    }

    if let (Some(crashes), Some(alert), Some(has_crash)) = (crashes, alert, has_crash) {
        return Some(CrashLogStatus::Available { has_crash, crashes, alert, raw: relevant_lines.join("\n") });
    }
    None
}

/// Parses `keymap` output into [`KeymapStatus`].
#[must_use]
pub fn parse_keymap_status(text: &str) -> Option<KeymapStatus> {
    let mut start = None;
    let mut end = None;
    let mut unreadable = false;
    let mut crc = None;
    let mut errors = None;
    let mut relevant_lines = Vec::new();

    for line in text.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("storage:") {
            relevant_lines.push(trimmed);
            let mut tokens = rest.split_whitespace();
            if let Some(range) = tokens.next()
                && let Some((s, e)) = range.split_once("..")
            {
                start = parse_hex_u32(s);
                end = parse_hex_u32(e);
            }
            while let Some(tok) = tokens.next() {
                match tok {
                    "UNREADABLE" => unreadable = true,
                    "crc" => crc = tokens.next().and_then(|v| u32::from_str_radix(v, 16).ok()),
                    "err" => errors = tokens.next().and_then(|v| v.parse::<u32>().ok()),
                    _ => {}
                }
            }
        } else if trimmed.starts_with("start:") {
            relevant_lines.push(trimmed);
        }
    }

    if let (Some(start), Some(end), Some(crc), Some(errors)) = (start, end, crc, errors) {
        return Some(KeymapStatus { start, end, unreadable, crc, errors, raw: relevant_lines.join("\n") });
    }
    None
}

fn parse_hex_u32(s: &str) -> Option<u32> {
    let s = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")).unwrap_or(s);
    u32::from_str_radix(s, 16).ok()
}

/// Parses `backlight custom` / `backlight custom get` output (6 lines of 14 keys each: `custom 0:` .. `custom 70:`).
#[must_use]
pub fn parse_per_key_colors(text: &str) -> Option<PerKeyColors> {
    let mut keys = [[0u8; 3]; CTRL87_KEY_COUNT];
    let mut seen_blocks = [false; 6];

    for line in text.lines() {
        let trimmed = line.trim();
        let Some(rest) = trimmed.strip_prefix("custom ") else {
            continue;
        };
        let Some((base_str, hex_part)) = rest.split_once(':') else {
            continue;
        };
        let Ok(base) = base_str.trim().parse::<usize>() else {
            continue;
        };
        if !base.is_multiple_of(14) || base >= CTRL87_KEY_COUNT {
            continue;
        }
        let hex = hex_part.trim();
        if hex.len() != 14 * 6 {
            continue;
        }
        let mut ok = true;
        for i in 0..14 {
            let chunk = &hex[i * 6..(i + 1) * 6];
            if let Some(rgb) = parse_rgb_hex(chunk) {
                keys[base + i] = rgb;
            } else {
                ok = false;
                break;
            }
        }
        if ok {
            seen_blocks[base / 14] = true;
        }
    }

    seen_blocks.iter().all(|&b| b).then_some(PerKeyColors { keys })
}

fn parse_rgb_hex(hex: &str) -> Option<[u8; 3]> {
    if hex.len() != 6 || !hex.is_ascii() {
        return None;
    }
    let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
    let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
    let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
    Some([r, g, b])
}

fn is_error_or_usage_line(text: &str) -> bool {
    text.lines().any(|l| {
        let t = l.trim();
        t.starts_with("usage:") || t.starts_with("unknown") || t.ends_with(": not available")
    })
}

fn query_wireless_on_port(port: &mut device::ConsoleTransport) -> Result<Option<WirelessStatus>> {
    let radio_text = device::console_query_text(
        port,
        "radio\r",
        |s| parse_radio_status(s).is_some() || is_error_or_usage_line(s),
        false,
    )?;
    let Some((mut output, radio_on, radio_channel)) = parse_radio_status(&radio_text) else {
        return Ok(None);
    };
    let ble_text = device::console_query_text(
        port,
        "ble\r",
        |s| parse_ble_status(s).is_some() || is_error_or_usage_line(s),
        false,
    )?;
    let (ble_state, ble_slot) = match parse_ble_status(&ble_text) {
        Some((st, slot)) => (Some(st), Some(slot)),
        None => (None, None),
    };
    if matches!(output, WirelessOutput::Ble(_))
        && let Some(slot) = ble_slot
    {
        output = WirelessOutput::Ble(slot);
    }
    Ok(Some(WirelessStatus { output, radio_on, radio_channel, ble_state, ble_slot }))
}

// ---------------------------------------------------------------------------
// Live CDC-ACM console operations
// ---------------------------------------------------------------------------

/// Reads firmware build and diagnostic details from `info`.
pub fn read_firmware_info() -> Result<FirmwareInfo> {
    let mut port = device::open_console()?;
    let text = device::console_query_text(
        &mut port,
        "info\r",
        |s| {
            let has_ver = parse_firmware_info(s).is_some();
            let has_end = s.lines().any(|l| l.trim().starts_with("output:"));
            has_ver && has_end
        },
        false,
    )?;
    parse_firmware_info(&text).ok_or_else(|| Error::Protocol("keyboard did not return a valid `info` response".into()))
}

/// Reads the current live configuration from the connected Ctrl87 keyboard over its CDC-ACM console.
pub fn read_config() -> Result<KeyboardConfig> {
    let mut port = device::open_console()?;

    let info_text = device::console_query_text(
        &mut port,
        "info\r",
        |s| {
            let has_ver = parse_firmware_info(s).is_some();
            has_ver && (s.contains("output:") || s.contains("aon:"))
        },
        false,
    )
    .ok();
    let fw_info = info_text.as_deref().and_then(parse_firmware_info);
    let features = fw_info.as_ref().and_then(|i| i.features).unwrap_or(FirmwareFeatures::ALL);
    let diag_crash = fw_info.as_ref().and_then(|i| i.diag).is_none_or(|d| d.crash);

    let (display, display_key_labels) = if features.display {
        let display_text = device::console_query_text(
            &mut port,
            "display\r",
            |s| parse_display_labels(s).is_some() || is_error_or_usage_line(s),
            false,
        )?;
        let display = parse_display_config(&display_text);
        let labels = display.map(|d| d.key_labels).or_else(|| parse_display_labels(&display_text));
        (display, labels)
    } else {
        (None, None)
    };

    let (logo, backlight, lighting_idle) = if features.backlight {
        let logo_text = device::console_query_text(
            &mut port,
            "logo\r",
            |s| parse_logo_config(s).is_some() || is_error_or_usage_line(s),
            false,
        )?;
        let logo = parse_logo_config(&logo_text);

        let backlight_text = device::console_query_text(
            &mut port,
            "backlight\r",
            |s| parse_lighting_idle(s).is_some() || is_error_or_usage_line(s),
            false,
        )?;
        let backlight = parse_backlight_config(&backlight_text);
        let lighting_idle = parse_lighting_idle(&backlight_text);
        (logo, backlight, lighting_idle)
    } else {
        (None, None, None)
    };

    let power_text = device::console_query_text(
        &mut port,
        "power\r",
        |s| parse_power_deep_sleep(s).is_some() || parse_power_slow(s).is_some() || is_error_or_usage_line(s),
        false,
    )?;
    let deep_sleep = parse_power_deep_sleep(&power_text);
    let slow_sleep = parse_power_slow(&power_text);

    let battery_text = device::console_query_text(
        &mut port,
        "battery\r",
        |s| parse_battery(s).is_some() || is_error_or_usage_line(s),
        false,
    )?;
    let battery = parse_battery(&battery_text);

    let wireless = query_wireless_on_port(&mut port)?;

    let crash_log = if diag_crash {
        let crash_text = device::console_query_text(
            &mut port,
            "crash\r",
            |s| parse_crash_log(s).is_some() || is_error_or_usage_line(s),
            false,
        )?;
        parse_crash_log(&crash_text)
    } else {
        Some(CrashLogStatus::Unavailable)
    };

    Ok(KeyboardConfig {
        features,
        display_key_labels,
        display,
        logo,
        backlight,
        deep_sleep,
        slow_sleep,
        lighting_idle,
        battery,
        wireless,
        crash_log,
    })
}

/// Enables or disables key labels on the 16 × 12 display and verifies the keyboard's confirmation line.
pub fn set_display_key_labels(enabled: bool) -> Result<bool> {
    let mut port = device::open_console()?;
    let cmd = if enabled { "display labels on\r" } else { "display labels off\r" };
    match device::console_query(&mut port, cmd, parse_display_labels)? {
        Some(actual) if actual == enabled => Ok(actual),
        Some(actual) => Err(Error::Protocol(format!(
            "keyboard reported display key labels={}, expected {}",
            if actual { "on" } else { "off" },
            if enabled { "on" } else { "off" }
        ))),
        None => Err(Error::Protocol("keyboard did not confirm display key labels change".into())),
    }
}

fn run_display_cmd(cmd: &str) -> Result<DisplayConfig> {
    let mut port = device::open_console()?;
    let text = device::console_query_text(
        &mut port,
        cmd,
        |s| parse_display_config(s).is_some() || is_error_or_usage_line(s),
        false,
    )?;
    parse_display_config(&text).ok_or_else(|| Error::Protocol("keyboard did not confirm display setting change".into()))
}

/// Turns the 16 × 12 dot-matrix display on or off.
pub fn set_display_on(on: bool) -> Result<DisplayConfig> {
    run_display_cmd(if on { "display on\r" } else { "display off\r" })
}

/// Selects the active animation slot on the 16 × 12 dot-matrix display (`0..=slot_count`).
pub fn set_display_slot(slot: u8) -> Result<DisplayConfig> {
    run_display_cmd(&format!("display slot {slot}\r"))
}

/// Sets the 16 × 12 dot-matrix display brightness level (`0..=10`).
pub fn set_display_level(level: u8) -> Result<DisplayConfig> {
    if level > DISPLAY_MAX_LEVEL {
        return Err(Error::Protocol(format!("display brightness {level} is outside 0..={DISPLAY_MAX_LEVEL}")));
    }
    run_display_cmd(&format!("display level {level}\r"))
}

/// Sets the 16 × 12 dot-matrix display animation speed (`0..=4`, where `0` = fastest, `4` = slowest).
pub fn set_display_speed(speed: u8) -> Result<DisplayConfig> {
    if speed > DISPLAY_MAX_SPEED {
        return Err(Error::Protocol(format!("display speed {speed} is outside 0..={DISPLAY_MAX_SPEED}")));
    }
    run_display_cmd(&format!("display speed {speed}\r"))
}

/// Sets the 16 × 12 dot-matrix display colour (`rainbow` or preset `0..=7`).
pub fn set_display_colour(colour: ZoneColour) -> Result<DisplayConfig> {
    let cmd = match colour {
        ZoneColour::Rainbow => String::from("display colour rainbow\r"),
        ZoneColour::Fixed(idx) => {
            if idx > COLOUR_MAX_INDEX {
                return Err(Error::Protocol(format!("display colour {idx} is outside 0..={COLOUR_MAX_INDEX}")));
            }
            format!("display colour {idx}\r")
        }
    };
    run_display_cmd(&cmd)
}

fn run_logo_cmd(cmd: &str) -> Result<LogoConfig> {
    let mut port = device::open_console()?;
    let text = device::console_query_text(
        &mut port,
        cmd,
        |s| parse_logo_config(s).is_some() || is_error_or_usage_line(s),
        false,
    )?;
    parse_logo_config(&text).ok_or_else(|| Error::Protocol("keyboard did not confirm Esc logo setting change".into()))
}

/// Turns the Esc logo LEDs (LEDs 0–4) on or off.
pub fn set_logo_on(on: bool) -> Result<LogoConfig> {
    run_logo_cmd(if on { "logo on\r" } else { "logo off\r" })
}

/// Selects the Esc logo LED effect mode (`0..=5`).
pub fn set_logo_mode(mode: LogoMode) -> Result<LogoConfig> {
    run_logo_cmd(&format!("logo mode {}\r", mode.as_u8()))
}

/// Sets the Esc logo LED brightness level (`0..=10`).
pub fn set_logo_level(level: u8) -> Result<LogoConfig> {
    if level > LOGO_MAX_LEVEL {
        return Err(Error::Protocol(format!("logo brightness {level} is outside 0..={LOGO_MAX_LEVEL}")));
    }
    run_logo_cmd(&format!("logo level {level}\r"))
}

fn run_backlight_cmd(cmd: &str) -> Result<BacklightConfig> {
    let mut port = device::open_console()?;
    let text = device::console_query_text(
        &mut port,
        cmd,
        |s| parse_backlight_config(s).is_some() || is_error_or_usage_line(s),
        false,
    )?;
    parse_backlight_config(&text)
        .ok_or_else(|| Error::Protocol("keyboard did not confirm key backlight setting change".into()))
}

/// Turns the key backlight on or off (`backlight on|off`).
pub fn set_backlight_on(on: bool) -> Result<BacklightConfig> {
    run_backlight_cmd(if on { "backlight on\r" } else { "backlight off\r" })
}

/// Sets the key backlight perceptual brightness level (`0..=10`).
pub fn set_backlight_level(level: u8) -> Result<BacklightConfig> {
    if level > BACKLIGHT_MAX_LEVEL {
        return Err(Error::Protocol(format!("key backlight brightness {level} is outside 0..={BACKLIGHT_MAX_LEVEL}")));
    }
    run_backlight_cmd(&format!("backlight level {level}\r"))
}

/// Sets the Esc logo LED animation speed (`0..=4`, where `0` = fastest, `4` = slowest).
pub fn set_logo_speed(speed: u8) -> Result<LogoConfig> {
    if speed > LOGO_MAX_SPEED {
        return Err(Error::Protocol(format!("logo speed {speed} is outside 0..={LOGO_MAX_SPEED}")));
    }
    run_logo_cmd(&format!("logo speed {speed}\r"))
}

/// Sets the Esc logo LED colour (`rainbow` or preset `0..=7`).
pub fn set_logo_colour(colour: ZoneColour) -> Result<LogoConfig> {
    let cmd = match colour {
        ZoneColour::Rainbow => String::from("logo colour rainbow\r"),
        ZoneColour::Fixed(idx) => {
            if idx > COLOUR_MAX_INDEX {
                return Err(Error::Protocol(format!("logo colour {idx} is outside 0..={COLOUR_MAX_INDEX}")));
            }
            format!("logo colour {idx}\r")
        }
    };
    run_logo_cmd(&cmd)
}

/// Sets automatic deep sleep on the keyboard and verifies the keyboard's confirmation line.
pub fn set_deep_sleep(setting: DeepSleep) -> Result<DeepSleep> {
    let cmd = match setting {
        DeepSleep::Off => String::from("power deep off\r"),
        DeepSleep::AfterSeconds(secs) => {
            if !(DEEP_SLEEP_MIN_SECS..=DEEP_SLEEP_MAX_SECS).contains(&secs) {
                return Err(Error::Protocol(format!(
                    "deep sleep timeout {secs}s is outside {DEEP_SLEEP_MIN_SECS}..={DEEP_SLEEP_MAX_SECS}s"
                )));
            }
            format!("power deep {secs}\r")
        }
    };
    let mut port = device::open_console()?;
    match device::console_query(&mut port, &cmd, parse_power_deep_sleep)? {
        Some(actual) if actual == setting => Ok(actual),
        Some(actual) => Err(Error::Protocol(format!("keyboard reported deep sleep {actual:?}, expected {setting:?}"))),
        None => Err(Error::Protocol("keyboard did not confirm deep sleep change".into())),
    }
}

/// Sets the idle clock scaling mode (`power slow off|pll|idle`).
pub fn set_slow_sleep(mode: SlowSleepMode) -> Result<SlowSleepMode> {
    let mut port = device::open_console()?;
    let cmd = format!("power slow {}\r", mode.as_cmd());
    match device::console_query(&mut port, &cmd, parse_power_slow)? {
        Some(actual) if actual == mode => Ok(actual),
        Some(actual) => Err(Error::Protocol(format!("keyboard reported slow sleep {actual:?}, expected {mode:?}"))),
        None => Err(Error::Protocol("keyboard did not confirm idle clock scaling change".into())),
    }
}

fn run_idle_cmd(cmd: &str) -> Result<LightingIdleConfig> {
    let mut port = device::open_console()?;
    let text = device::console_query_text(
        &mut port,
        cmd,
        |s| parse_lighting_idle(s).is_some() || is_error_or_usage_line(s),
        false,
    )?;
    parse_lighting_idle(&text)
        .ok_or_else(|| Error::Protocol("keyboard did not confirm lighting idle setting change".into()))
}

/// Sets the lighting & display idle dim timeout (`None` = off, `Some(10..=3600)` = seconds).
pub fn set_lighting_idle_dim(secs: Option<u16>) -> Result<LightingIdleConfig> {
    let cmd = match secs {
        None => String::from("backlight idle dim off\r"),
        Some(s) => {
            if !(DEEP_SLEEP_MIN_SECS..=DEEP_SLEEP_MAX_SECS).contains(&s) {
                return Err(Error::Protocol(format!(
                    "dim timeout {s}s is outside {DEEP_SLEEP_MIN_SECS}..={DEEP_SLEEP_MAX_SECS}s"
                )));
            }
            format!("backlight idle dim {s}\r")
        }
    };
    run_idle_cmd(&cmd)
}

/// Sets the lighting & display idle shutoff timeout (`None` = off, `Some(10..=3600)` = seconds).
pub fn set_lighting_idle_off(secs: Option<u16>) -> Result<LightingIdleConfig> {
    let cmd = match secs {
        None => String::from("backlight idle off off\r"),
        Some(s) => {
            if !(DEEP_SLEEP_MIN_SECS..=DEEP_SLEEP_MAX_SECS).contains(&s) {
                return Err(Error::Protocol(format!(
                    "shutoff timeout {s}s is outside {DEEP_SLEEP_MIN_SECS}..={DEEP_SLEEP_MAX_SECS}s"
                )));
            }
            format!("backlight idle off {s}\r")
        }
    };
    run_idle_cmd(&cmd)
}

/// Sets the dimmed brightness percentage (`5..=90`).
pub fn set_lighting_idle_percent(pct: u8) -> Result<LightingIdleConfig> {
    if !(IDLE_DIM_PCT_MIN..=IDLE_DIM_PCT_MAX).contains(&pct) {
        return Err(Error::Protocol(format!(
            "dimmed brightness {pct}% is outside {IDLE_DIM_PCT_MIN}..={IDLE_DIM_PCT_MAX}%"
        )));
    }
    run_idle_cmd(&format!("backlight idle pct {pct}\r"))
}

/// Reads the persisted 84-key static RGB colour map from the keyboard (`backlight custom get`).
pub fn read_per_key_colors() -> Result<PerKeyColors> {
    let mut port = device::open_console()?;
    let text = device::console_query_text(
        &mut port,
        "backlight custom get\r",
        |s| parse_per_key_colors(s).is_some() || is_error_or_usage_line(s),
        false,
    )?;
    parse_per_key_colors(&text)
        .ok_or_else(|| Error::Protocol("keyboard did not return custom per-key colours (update firmware?)".into()))
}

fn send_custom_chunk(port: &mut device::ConsoleTransport, start_idx: usize, chunk: &[[u8; 3]]) -> Result<()> {
    let mut cmd = format!("backlight custom set {start_idx} ");
    for [r, g, b] in chunk {
        let _ = write!(cmd, "{r:02x}{g:02x}{b:02x}");
    }
    cmd.push('\r');
    let text = device::console_query_text(port, &cmd, |s| s.lines().any(|l| l.trim().starts_with("custom:")), false)?;
    if text.lines().any(|l| l.trim() == "custom: ok") {
        Ok(())
    } else {
        Err(Error::Protocol(format!("keyboard rejected per-key colour chunk at index {start_idx}")))
    }
}

/// Writes all 84 custom per-key RGB colours to the keyboard in 8-key chunks, optionally activating custom mode.
pub fn write_per_key_colors(colors: &PerKeyColors, activate_custom_mode: bool) -> Result<()> {
    let mut port = device::open_console()?;
    for (chunk_idx, chunk) in colors.keys.chunks(8).enumerate() {
        send_custom_chunk(&mut port, chunk_idx * 8, chunk)?;
    }
    if activate_custom_mode {
        let text = device::console_query_text(
            &mut port,
            "backlight custom mode\r",
            |s| s.lines().any(|l| l.trim().starts_with("custom:")),
            false,
        )?;
        if !text.lines().any(|l| l.trim() == "custom: mode on") {
            return Err(Error::Protocol("keyboard did not confirm custom backlight mode activation".into()));
        }
    }
    Ok(())
}

/// Writes a contiguous slice of `1..=8` keys starting at `start_idx` (used for live preview painting).
pub fn write_per_key_range(start_idx: u8, rgb: &[[u8; 3]]) -> Result<()> {
    let start = usize::from(start_idx);
    if rgb.is_empty() || rgb.len() > 8 || start + rgb.len() > CTRL87_KEY_COUNT {
        return Err(Error::Protocol(format!(
            "invalid per-key slice: start={start_idx}, len={} (must be 1..=8 within 0..{CTRL87_KEY_COUNT})",
            rgb.len()
        )));
    }
    let mut port = device::open_console()?;
    send_custom_chunk(&mut port, start, rgb)
}

/// Fills all 84 custom per-key RGB colours with a single colour (`backlight custom fill RRGGBB`).
pub fn fill_per_key_colors(rgb: [u8; 3]) -> Result<()> {
    let mut port = device::open_console()?;
    let cmd = format!("backlight custom fill {:02x}{:02x}{:02x}\r", rgb[0], rgb[1], rgb[2]);
    let text =
        device::console_query_text(&mut port, &cmd, |s| s.lines().any(|l| l.trim().starts_with("custom:")), false)?;
    if text.lines().any(|l| l.trim() == "custom: ok") {
        Ok(())
    } else {
        Err(Error::Protocol("keyboard did not confirm custom backlight fill".into()))
    }
}

/// Switches the main key backlight into custom static per-key mode (`backlight custom mode`).
pub fn activate_custom_backlight_mode() -> Result<()> {
    let mut port = device::open_console()?;
    let text = device::console_query_text(
        &mut port,
        "backlight custom mode\r",
        |s| s.lines().any(|l| l.trim().starts_with("custom:")),
        false,
    )?;
    if text.lines().any(|l| l.trim() == "custom: mode on") {
        Ok(())
    } else {
        Err(Error::Protocol("keyboard did not confirm custom backlight mode".into()))
    }
}

/// Reads live battery telemetry from `battery`.
pub fn read_battery() -> Result<BatteryStatus> {
    let mut port = device::open_console()?;
    let text = device::console_query_text(
        &mut port,
        "battery\r",
        |s| parse_battery(s).is_some() || is_error_or_usage_line(s),
        false,
    )?;
    parse_battery(&text).ok_or_else(|| Error::Protocol("keyboard did not return battery status".into()))
}

/// Reads active wireless output, 2.4 GHz radio state, and BLE status.
pub fn read_wireless_status() -> Result<WirelessStatus> {
    let mut port = device::open_console()?;
    query_wireless_on_port(&mut port)?
        .ok_or_else(|| Error::Protocol("keyboard did not return wireless output status".into()))
}

/// Switches the keyboard's active keystroke output (`USB`, `2.4 GHz`, or `BT1`–`BT3`).
pub fn set_wireless_output(output: WirelessOutput) -> Result<WirelessStatus> {
    let mut port = device::open_console()?;
    match output {
        WirelessOutput::Usb => {
            let _ = device::console_query_text(
                &mut port,
                "radio off\r",
                |s| parse_radio_status(s).is_some() || is_error_or_usage_line(s),
                false,
            )?;
            let _ = device::console_query_text(
                &mut port,
                "ble off\r",
                |s| s.lines().any(|l| l.trim().starts_with("ble:")),
                false,
            )?;
        }
        WirelessOutput::Radio24G => {
            let text = device::console_query_text(
                &mut port,
                "radio on\r",
                |s| parse_radio_status(s).is_some() || is_error_or_usage_line(s),
                false,
            )?;
            if let Some(reason) = text.lines().find_map(|l| l.trim().strip_prefix("output: stays USB (console): ")) {
                return Err(Error::Protocol(format!("cannot switch to 2.4 GHz dongle: {reason}")));
            }
        }
        WirelessOutput::Ble(slot) => {
            if !(1..=3).contains(&slot) {
                return Err(Error::Protocol(format!("Bluetooth slot {slot} is outside 1..=3")));
            }
            let text = device::console_query_text(
                &mut port,
                &format!("ble slot {slot}\r"),
                |s| s.lines().any(|l| l.trim().starts_with("ble:") || l.trim().starts_with("usage:")),
                false,
            )?;
            if !text.lines().any(|l| l.trim() == format!("ble: BT{slot}")) {
                return Err(Error::Protocol(format!("keyboard did not confirm switch to Bluetooth {slot}")));
            }
        }
    }
    query_wireless_on_port(&mut port)?
        .ok_or_else(|| Error::Protocol("keyboard did not report updated wireless status".into()))
}

/// Starts 2.4 GHz dongle pairing (`radio pair`).
pub fn pair_radio() -> Result<String> {
    let mut port = device::open_console()?;
    let text = device::console_query_text(
        &mut port,
        "radio pair\r",
        |s| parse_radio_status(s).is_some() || s.contains("eFuse read failed"),
        false,
    )?;
    if text.contains("eFuse read failed") {
        return Err(Error::Protocol("2.4 GHz pairing failed: keyboard eFuse read failed".into()));
    }
    if let Some(line) = text.lines().find(|l| l.trim().starts_with("radio: pairing")) {
        return Ok(line.trim().to_owned());
    }
    Ok(String::from("Started 2.4 GHz dongle pairing — replug the dongle to pair"))
}

/// Clears any existing bond and starts Bluetooth pairing on `slot` (`1..=3`).
pub fn pair_ble(slot: u8) -> Result<String> {
    if !(1..=3).contains(&slot) {
        return Err(Error::Protocol(format!("Bluetooth slot {slot} is outside 1..=3")));
    }
    let mut port = device::open_console()?;
    let text = device::console_query_text(
        &mut port,
        &format!("ble pair {slot}\r"),
        |s| s.lines().any(|l| l.trim().starts_with("ble:") || l.trim().starts_with("usage:")),
        false,
    )?;
    if text.lines().any(|l| l.trim() == format!("ble: pair BT{slot}")) {
        Ok(format!("Bluetooth {slot} bond cleared — keyboard is now advertising for pairing"))
    } else {
        Err(Error::Protocol(format!("keyboard did not confirm Bluetooth {slot} pairing")))
    }
}

/// Reads the keyboard crash log (`crash`).
pub fn read_crash_log() -> Result<CrashLogStatus> {
    let mut port = device::open_console()?;
    let text = device::console_query_text(
        &mut port,
        "crash\r",
        |s| parse_crash_log(s).is_some() || is_error_or_usage_line(s),
        false,
    )?;
    parse_crash_log(&text).ok_or_else(|| Error::Protocol("keyboard did not return crash log status".into()))
}

/// Clears the keyboard crash log alert (`crash clear`).
pub fn clear_crash_log() -> Result<CrashLogStatus> {
    let mut port = device::open_console()?;
    let text = device::console_query_text(
        &mut port,
        "crash clear\r",
        |s| parse_crash_log(s).is_some() || is_error_or_usage_line(s),
        false,
    )?;
    parse_crash_log(&text).ok_or_else(|| Error::Protocol("keyboard did not confirm crash log clear".into()))
}

/// Reads RMK keymap storage status (`keymap`).
pub fn read_keymap_status() -> Result<KeymapStatus> {
    let mut port = device::open_console()?;
    let text = device::console_query_text(
        &mut port,
        "keymap\r",
        |s| parse_keymap_status(s).is_some() && s.lines().any(|l| l.trim().starts_with("start:")),
        false,
    )?;
    parse_keymap_status(&text).ok_or_else(|| Error::Protocol("keyboard did not return keymap storage status".into()))
}

/// Erases RMK keymap & Vial settings storage (`keymap reset`); the keyboard reboots immediately afterward.
pub fn reset_keymap() -> Result<()> {
    let mut port = device::open_console()?;
    let text = device::console_query_text(
        &mut port,
        "keymap reset\r",
        |s| s.contains("storage erased, rebooting") || s.contains("erase failed:"),
        true,
    )?;
    if let Some(line) = text.lines().find(|l| l.trim().starts_with("erase failed:")) {
        return Err(Error::Protocol(line.trim().to_owned()));
    }
    if text.contains("storage erased, rebooting") {
        return Ok(());
    }
    Err(Error::Protocol("keyboard did not confirm keymap reset".into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_display_labels_handles_firmware_output_and_echoes() {
        let off = "display\r\ndisplay: on, slot 1 level 2 speed 2 colour rainbow, labels off (3 slot(s) in bank B)\r\n";
        assert_eq!(parse_display_labels(off), Some(false));

        let on = "display labels on\r\n[log] something else\r\ndisplay: on, slot 1 level 2 speed 2 colour rainbow, labels on (3 slot(s) in bank B)\r\n";
        assert_eq!(parse_display_labels(on), Some(true));

        let eol = "display: off, labels on\r\n";
        assert_eq!(parse_display_labels(eol), Some(true));

        let paren = "display: on, labels off(3)\r\n";
        assert_eq!(parse_display_labels(paren), Some(false));

        // Echoed command alone must never match.
        assert_eq!(parse_display_labels("display labels on\r\n"), None);
        assert_eq!(parse_display_labels("display labels off\r\n"), None);

        // Older firmware without labels field or unrelated log lines.
        assert_eq!(parse_display_labels("display: on, slot 1 level 2 speed 2 colour rainbow\r\n"), None);
        assert_eq!(parse_display_labels("lighting: mode 3, labels on\r\n"), None);
        assert_eq!(parse_display_labels("display: on, labels online\r\n"), None);
    }

    #[test]
    fn parse_display_config_handles_full_and_legacy_lines() {
        let full = "display\r\ndisplay: on, slot 1 level 2 speed 3 colour rainbow, labels on (5 slot(s) in bank B)\r\n";
        assert_eq!(
            parse_display_config(full),
            Some(DisplayConfig {
                on: true,
                slot: 1,
                slot_count: 5,
                level: 2,
                speed: 3,
                colour: ZoneColour::Rainbow,
                key_labels: true,
            })
        );

        let fixed = "display: off, slot 0 level 4 speed 0 colour 6, labels off (0 slot(s) in bank B)\r\n";
        assert_eq!(
            parse_display_config(fixed),
            Some(DisplayConfig {
                on: false,
                slot: 0,
                slot_count: 0,
                level: 4,
                speed: 0,
                colour: ZoneColour::Fixed(6),
                key_labels: false,
            })
        );

        // Legacy firmware with only labels does not match full DisplayConfig.
        assert_eq!(parse_display_config("display: on, labels on\r\n"), None);
        // High perceptual level (10) accepted; out-of-range level (11) / colour (8) rejected.
        assert_eq!(
            parse_display_config("display: on, slot 1 level 10 speed 2 colour 0, labels on (1 slot(s) in bank B)\r\n")
                .map(|d| d.level),
            Some(10)
        );
        assert_eq!(
            parse_display_config("display: on, slot 1 level 11 speed 2 colour 0, labels on (1 slot(s) in bank B)\r\n"),
            None
        );
        assert_eq!(
            parse_display_config("display: on, slot 1 level 2 speed 2 colour 8, labels on (1 slot(s) in bank B)\r\n"),
            None
        );
    }

    #[test]
    fn parse_logo_config_handles_rainbow_and_fixed() {
        let rainbow = "logo\r\nlogo: off, mode 1 level 3 speed 3 colour rainbow\r\n";
        assert_eq!(
            parse_logo_config(rainbow),
            Some(LogoConfig { on: false, mode: LogoMode::Wave, level: 3, speed: 3, colour: ZoneColour::Rainbow })
        );

        assert_eq!(
            parse_backlight_config(
                "backlight\r\nkeys: on, mode 1 level 7 speed 1 colour rainbow\r\nidle: dim=60s off=120s pct=25%\r\n"
            ),
            Some(BacklightConfig { on: true, level: 7 })
        );
        assert_eq!(
            parse_backlight_config("keys: off, mode custom level 10 speed 0 colour 0\r\n"),
            Some(BacklightConfig { on: false, level: 10 })
        );
        assert_eq!(parse_backlight_config("keys: on, mode 1 level 11 speed 1 colour 0\r\n"), None);

        let fixed = "logo: on, mode 5 level 5 speed 0 colour 2\r\n";
        assert_eq!(
            parse_logo_config(fixed),
            Some(LogoConfig {
                on: true,
                mode: LogoMode::MatchEscKey,
                level: 5,
                speed: 0,
                colour: ZoneColour::Fixed(2),
            })
        );

        assert_eq!(parse_logo_config("logo: on, mode 9 level 3 speed 3 colour 0\r\n"), None);
        assert_eq!(parse_logo_config("usage: logo\r\n"), None);
    }

    #[test]
    fn parse_power_deep_sleep_and_slow_handle_firmware_output_and_bounds() {
        let off = "power\r\npower: auto slow=idle deep=0s sleeps=123\r\n";
        assert_eq!(parse_power_deep_sleep(off), Some(DeepSleep::Off));
        assert_eq!(parse_power_slow(off), Some(SlowSleepMode::Idle));

        let min = "power deep 10\r\npower: auto slow=pll deep=10s sleeps=0\r\n";
        assert_eq!(parse_power_deep_sleep(min), Some(DeepSleep::AfterSeconds(10)));
        assert_eq!(parse_power_slow(min), Some(SlowSleepMode::Pll));

        let max = "power: off slow=off deep=3600s sleeps=42\r\n";
        assert_eq!(parse_power_deep_sleep(max), Some(DeepSleep::AfterSeconds(3600)));
        assert_eq!(parse_power_slow(max), Some(SlowSleepMode::Off));

        // Echoed command alone must never match.
        assert_eq!(parse_power_deep_sleep("power deep 300\r\n"), None);

        // Older M3 firmware without deep= token.
        assert_eq!(parse_power_deep_sleep("power: auto slow=idle sleeps=5\r\n"), None);

        // Out-of-range values rejected.
        assert_eq!(parse_power_deep_sleep("power: auto slow=idle deep=5s sleeps=1\r\n"), None);
        assert_eq!(parse_power_deep_sleep("power: auto slow=idle deep=9999s sleeps=1\r\n"), None);
        assert_eq!(parse_power_deep_sleep("power: auto slow=idle deep=70000s sleeps=1\r\n"), None);
    }

    #[test]
    fn parse_lighting_idle_handles_valid_and_disabled() {
        assert_eq!(
            parse_lighting_idle("backlight idle\r\nidle: dim=60s off=120s pct=25%\r\n"),
            Some(LightingIdleConfig { dim_after_secs: 60, off_after_secs: 120, dim_percent: 25 })
        );
        assert_eq!(
            parse_lighting_idle("idle: dim=0s off=0s pct=5%\r\n"),
            Some(LightingIdleConfig { dim_after_secs: 0, off_after_secs: 0, dim_percent: 5 })
        );
        assert_eq!(parse_lighting_idle("idle: dim=3s off=120s pct=25%\r\n"), None);
        assert_eq!(parse_lighting_idle("idle: dim=60s off=120s pct=99%\r\n"), None);
    }

    #[test]
    fn parse_battery_handles_all_states() {
        assert_eq!(
            parse_battery("battery\r\nbattery: 4056 mV, 84%, charging\r\n"),
            Some(BatteryStatus { millivolts: 4056, percent: 84, state: BatteryChargeState::Charging })
        );
        assert_eq!(
            parse_battery("battery: 4200 mV, 100%, full\r\n"),
            Some(BatteryStatus { millivolts: 4200, percent: 100, state: BatteryChargeState::Full })
        );
        assert_eq!(
            parse_battery("battery: 3820 mV, 61%, discharging\r\n"),
            Some(BatteryStatus { millivolts: 3820, percent: 61, state: BatteryChargeState::Discharging })
        );
        assert_eq!(parse_battery("battery: 4000 mV, 150%, full\r\n"), None);
    }

    #[test]
    fn parse_radio_and_ble_status() {
        assert_eq!(parse_radio_status("output: USB; radio: off\r\n"), Some((WirelessOutput::Usb, false, None)));
        assert_eq!(
            parse_radio_status("output: 2.4G; radio: ch 14 ok=120 loss=0\r\n"),
            Some((WirelessOutput::Radio24G, true, Some(14)))
        );
        assert_eq!(parse_radio_status("output: BLE; radio: off\r\n"), Some((WirelessOutput::Ble(1), false, None)));

        assert_eq!(
            parse_ble_status("ble: conn p2 adv=3 conn=1 rx=10 tx=20 disc=0x0/0x0\r\n"),
            Some((BleLinkState::Connected, 3))
        );
        assert_eq!(
            parse_ble_status("ble: off p0 adv=0 conn=0 rx=0 tx=0 disc=0x0/0x0\r\n"),
            Some((BleLinkState::Off, 1))
        );
        assert_eq!(parse_ble_status("ble: adv p1\r\n"), Some((BleLinkState::Advertising, 2)));
        assert_eq!(parse_ble_status("ble: conn p5\r\n"), None);
    }

    #[test]
    fn parse_firmware_info_handles_diag_and_legacy() {
        let modern = "\
info\r\n\
M4 0.58.0 (RMK 0.9 + BLE); stack 15980/24576 free\r\n\
diag: crash,logs\r\n\
feat: radio,display,backlight\r\n\
usb: Configured\r\n\
output: USB; radio: off\r\n";
        let info = parse_firmware_info(modern).expect("valid modern info");
        assert_eq!(info.version, "M4 0.58.0 (RMK 0.9 + BLE)");
        assert_eq!(info.stack_free, Some(15980));
        assert_eq!(info.stack_total, Some(24576));
        assert_eq!(info.diag, Some(DiagFeatures { crash: true, logs: true, console: false }));
        assert_eq!(
            info.features,
            Some(FirmwareFeatures { ble: false, radio: true, display: true, backlight: true, spectrum: false })
        );
        assert_eq!(info.usb_state.as_deref(), Some("Configured"));
        assert_eq!(info.output.as_deref(), Some("USB"));
        assert_eq!(info.radio_summary.as_deref(), Some("off"));

        let none_diag =
            "M4 0.58.0 (RMK 0.9 + BLE); stack 16000/24576 free\r\ndiag: none\r\nfeat: none\r\nusb: Suspended\r\n";
        let info_none = parse_firmware_info(none_diag).expect("valid diag:none info");
        assert_eq!(info_none.diag, Some(DiagFeatures { crash: false, logs: false, console: false }));
        assert_eq!(
            info_none.features,
            Some(FirmwareFeatures { ble: false, radio: false, display: false, backlight: false, spectrum: false })
        );

        let legacy = "M4 0.56.0 (RMK 0.9 + BLE); stack 15276/57916 free\r\nusb: Configured\r\n";
        let info_old = parse_firmware_info(legacy).expect("valid legacy info");
        assert_eq!(info_old.diag, None);
        assert_eq!(info_old.features, None);
        assert_eq!(info_old.usb_state.as_deref(), Some("Configured"));
    }

    #[test]
    fn parse_crash_log_and_keymap_status() {
        let empty = "crash\r\ncrash: start 4 (por) crashes=0 alert=0\r\nlatest: none recorded; wakes: 4/00/00/00\r\n";
        assert_eq!(
            parse_crash_log(empty),
            Some(CrashLogStatus::Available {
                has_crash: false,
                crashes: 0,
                alert: 0,
                raw: "crash: start 4 (por) crashes=0 alert=0\nlatest: none recorded; wakes: 4/00/00/00".into(),
            })
        );

        let recorded = "crash: start 5 crashes=2 alert=1\r\nlatest: panic: sp 0x2000ff00; in run 4 after 12.345 s; wakes: 5/00/00/00\r\n";
        assert!(matches!(
            parse_crash_log(recorded),
            Some(CrashLogStatus::Available { has_crash: true, crashes: 2, alert: 1, .. })
        ));

        assert_eq!(parse_crash_log("crash\r\ncrash: not available\r\n"), Some(CrashLogStatus::Unavailable));

        let km = "keymap\r\nstorage: 0x000ef000..0x000f3000 crc 1234abcd err 0\r\nstart: 0e/1w/5r (4 ms); since: 0e/0w/0r\r\n";
        let parsed = parse_keymap_status(km).expect("valid keymap status");
        assert_eq!(parsed.start, 0x000e_f000);
        assert_eq!(parsed.end, 0x000f_3000);
        assert!(!parsed.unreadable);
        assert_eq!(parsed.crc, 0x1234_abcd);
        assert_eq!(parsed.errors, 0);
    }

    #[test]
    fn parse_and_json_roundtrip_per_key_colors() {
        let mut raw = String::from("backlight custom get\r\n");
        for block in 0u8..6 {
            let base = block * 14;
            let _ = write!(raw, "custom {base}: ");
            for i in 0u8..14 {
                let idx = base + i;
                let _ = write!(raw, "{idx:02x}{:02x}{:02x}", idx.wrapping_mul(2), 0xFF - idx);
            }
            raw.push_str("\r\n\r\n");
        }
        let parsed = parse_per_key_colors(&raw).expect("valid 6-block custom table");
        assert_eq!(parsed.keys[0], [0, 0, 255]);
        assert_eq!(parsed.keys[83], [83, 166, 172]);

        let json = parsed.to_json_string().expect("serialize JSON");
        let back = PerKeyColors::from_json_str(&json).expect("deserialize JSON");
        assert_eq!(back, parsed);
    }

    #[test]
    fn set_deep_sleep_validates_range_before_touching_hardware() {
        for invalid in [0, 9, 3601, u16::MAX] {
            let err = set_deep_sleep(DeepSleep::AfterSeconds(invalid)).unwrap_err();
            assert!(matches!(err, Error::Protocol(_)), "expected Protocol error for {invalid}s, got {err:?}");
        }
    }
}
