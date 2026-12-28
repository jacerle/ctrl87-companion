//! Pure UI state, formatting, preview scheduling, and guided-setup state transitions.
//!
//! Kept free of GTK widget dependencies so every edge case can be unit-tested headlessly.

use std::path::{Path, PathBuf};

use ctrl87_core::Error;
use ctrl87_core::asset_library::{
    AssetLibrary, BudgetSummary, LibrarySource, MAX_SPEED_PERCENT, MIN_SPEED_PERCENT, SlotEntry,
};
use ctrl87_core::asset_partition::{DisplaySlot, FLAG_MONO_GRADIENT, MAX_DISPLAY_SLOTS, MAX_SIZE, SlotEncoding};
use ctrl87_core::assets::display::{self, COLS, Frame, ROWS};
use ctrl87_core::assets::extractor::SlotOrigin;
use ctrl87_core::assets::media::{DEFAULT_ANIMATION_DELAY_MS, DownscaleFilter, MediaImportOptions, ScaleMode};
use ctrl87_core::config::{
    BatteryChargeState, BatteryStatus, CrashLogStatus, DEEP_SLEEP_MAX_SECS, DEEP_SLEEP_MIN_SECS, DeepSleep,
    FirmwareInfo, IDLE_DIM_DEFAULT_SECS, IDLE_DIM_PCT_DEFAULT, IDLE_OFF_DEFAULT_SECS, KeyboardConfig, PerKeyColors,
    SlowSleepMode, WirelessOutput, ZoneColour,
};
use ctrl87_core::device::DeviceState;
use ctrl87_core::key_layout::{CTRL87_KEY_COUNT, CTRL87_KEYS};
use serde::{Deserialize, Serialize};

/// Playback speed step size in percentage points (`10%` = `0.1×`).
pub const SPEED_STEP_PERCENT: i32 = 10;

/// Minimum animation timer delay in milliseconds so 0 ms delays never spin the main loop.
pub const MIN_PREVIEW_DELAY_MS: u64 = 16;
/// Default tint colour for monochrome slots without `FLAG_MONO_GRADIENT`.
const MONO_TINT: [u8; 3] = [0x60, 0xE0, 0xFF];

/// Pure UI state machine for the Configuration page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfigViewState {
    /// Keyboard state is unknown or incompatible with live console configuration.
    Unavailable {
        /// Human-readable reason shown in the status row.
        reason: String,
    },
    /// Reading current settings from the keyboard console.
    Loading,
    /// Live settings have been read from the keyboard.
    Ready {
        /// Last confirmed settings reported by the keyboard.
        config: KeyboardConfig,
        /// `true` while a write command is in flight.
        applying: bool,
    },
}

impl ConfigViewState {
    /// Maps a `device::detect()` outcome to the corresponding Configuration page state.
    #[must_use]
    pub fn from_detection(result: &Result<DeviceState, Error>) -> Self {
        match result {
            Ok(DeviceState::Ctrl87 { .. } | DeviceState::Ctrl87Dongle { .. }) => Self::Loading,
            Ok(DeviceState::NotFound) => Self::Unavailable {
                reason: String::from("Connect a keyboard running Ctrl87 firmware to view or change configuration."),
            },
            Ok(DeviceState::Vendor { .. }) => Self::Unavailable {
                reason: String::from(
                    "Live configuration requires Ctrl87 firmware (vendor firmware is currently running).",
                ),
            },
            Ok(DeviceState::InLoader) => Self::Unavailable {
                reason: String::from("Keyboard is in ROM loader mode. Leave loader to view or change configuration."),
            },
            Err(Error::UsbPermission(_)) => Self::Unavailable {
                reason: String::from("USB permission denied. Install the udev rules to access the keyboard."),
            },
            Err(other) => Self::Unavailable { reason: format!("Unable to detect keyboard: {other}") },
        }
    }
}

/// Default subtitle for the "Show Key Labels on Display" switch row.
pub const DISPLAY_LABELS_SUBTITLE: &str = "Show the key you press on the 16 × 12 dot-matrix display (saved to flash; \
     turn off when typing passwords)";
/// Default subtitle for the "Automatic Deep Sleep" switch row.
pub const DEEP_SLEEP_SUBTITLE: &str =
    "Enter deep sleep after being idle on battery (persists across reboots and Bank A flashes)";
/// Subtitle shown on a live configuration row when the connected firmware does not report that setting.
pub const UNSUPPORTED_FIRMWARE_SUBTITLE: &str =
    "Not supported by the installed firmware (update Ctrl87 firmware to enable)";

/// Ordered UI labels for firmware speed (`0..=4` where firmware `4` is slowest and `0` is fastest).
pub const SPEED_LABELS: [&str; 5] = ["Slowest", "Slow", "Normal", "Fast", "Fastest"];

/// Ordered UI labels for the Active Output combo row.
pub const WIRELESS_OUTPUT_LABELS: [&str; 5] = ["USB", "2.4 GHz Dongle", "Bluetooth 1", "Bluetooth 2", "Bluetooth 3"];

/// Maps a firmware speed (`0` = fastest .. `4` = slowest) to a UI combo index (`0` = Slowest .. `4` = Fastest).
#[must_use]
pub const fn firmware_speed_to_ui(fw_speed: u8) -> u32 {
    let clamped = if fw_speed > 4 { 4 } else { fw_speed };
    4u32.saturating_sub(clamped as u32)
}

/// Maps a UI speed combo index (`0` = Slowest .. `4` = Fastest) to a firmware speed (`4`..=`0`).
#[must_use]
pub const fn ui_speed_to_firmware(ui_idx: u32) -> u8 {
    match ui_idx {
        0 => 4,
        1 => 3,
        2 => 2,
        3 => 1,
        _ => 0,
    }
}

/// Maps a [`WirelessOutput`] to its combo row index (`0..=4`).
#[must_use]
pub const fn wireless_output_to_combo(out: WirelessOutput) -> u32 {
    match out {
        WirelessOutput::Usb => 0,
        WirelessOutput::Radio24G => 1,
        WirelessOutput::Ble(1) => 2,
        WirelessOutput::Ble(2) => 3,
        WirelessOutput::Ble(_) => 4,
    }
}

/// Maps a combo row index (`0..=4`) to its [`WirelessOutput`].
#[must_use]
pub const fn combo_to_wireless_output(idx: u32) -> WirelessOutput {
    match idx {
        1 => WirelessOutput::Radio24G,
        2 => WirelessOutput::Ble(1),
        3 => WirelessOutput::Ble(2),
        4 => WirelessOutput::Ble(3),
        _ => WirelessOutput::Usb,
    }
}

/// Formats an unsigned integer with thousands commas (e.g. `15980` → `"15,980"`).
#[must_use]
pub fn format_commas(n: u32) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, ch) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

/// Pure presentation for the Firmware & Diagnostics Info dialog (Issue #9).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FirmwareInfoDisplay {
    /// Firmware version string.
    pub version: String,
    /// Formatted stack headroom (e.g. `"15,980 / 24,576 B"`).
    pub stack_text: String,
    /// USB state string (e.g. `"Configured"`).
    pub usb_state: String,
    /// Optional compiled diagnostic feature flags (`(crash, logs, console)`).
    pub diag_flags: Option<(bool, bool, bool)>,
}

impl FirmwareInfoDisplay {
    /// Builds dialog display strings from a parsed [`FirmwareInfo`].
    #[must_use]
    pub fn from_info(info: &FirmwareInfo) -> Self {
        let stack_text = match (info.stack_free, info.stack_total) {
            (Some(free), Some(total)) => format!("{} / {} B", format_commas(free), format_commas(total)),
            _ => String::from("Not reported"),
        };
        let usb_state = info.usb_state.clone().unwrap_or_else(|| String::from("Not reported"));
        let diag_flags = info.diag.map(|d| (d.crash, d.logs, d.console));
        Self { version: info.version.clone(), stack_text, usb_state, diag_flags }
    }
}

/// Pure presentation for the Battery row (Issue #6).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BatteryDisplay {
    /// Symbolic icon name (`battery-level-*-symbolic` / `battery-full-charged-symbolic`).
    pub icon_name: &'static str,
    /// Row title (e.g. `"Battery — 84%"`).
    pub title: String,
    /// Row subtitle (e.g. `"4056 mV · Charging"`).
    pub subtitle: String,
}

impl BatteryDisplay {
    /// Formats a [`BatteryStatus`] into icon, title, and subtitle.
    #[must_use]
    pub fn from_status(status: Option<BatteryStatus>) -> Self {
        let Some(bat) = status else {
            return Self {
                icon_name: "battery-missing-symbolic",
                title: String::from("Battery"),
                subtitle: String::from("Unavailable"),
            };
        };
        let rounded = (bat.percent / 10) * 10;
        let icon_name = match (bat.state, rounded) {
            (BatteryChargeState::Full, _) => "battery-full-charged-symbolic",
            (BatteryChargeState::Charging, 100) => "battery-level-100-charged-symbolic",
            (BatteryChargeState::Charging, 90) => "battery-level-90-charging-symbolic",
            (BatteryChargeState::Charging, 80) => "battery-level-80-charging-symbolic",
            (BatteryChargeState::Charging, 70) => "battery-level-70-charging-symbolic",
            (BatteryChargeState::Charging, 60) => "battery-level-60-charging-symbolic",
            (BatteryChargeState::Charging, 50) => "battery-level-50-charging-symbolic",
            (BatteryChargeState::Charging, 40) => "battery-level-40-charging-symbolic",
            (BatteryChargeState::Charging, 30) => "battery-level-30-charging-symbolic",
            (BatteryChargeState::Charging, 20) => "battery-level-20-charging-symbolic",
            (BatteryChargeState::Charging, 10) => "battery-level-10-charging-symbolic",
            (BatteryChargeState::Charging, _) => "battery-level-0-charging-symbolic",
            (BatteryChargeState::Discharging, 100) => "battery-level-100-symbolic",
            (BatteryChargeState::Discharging, 90) => "battery-level-90-symbolic",
            (BatteryChargeState::Discharging, 80) => "battery-level-80-symbolic",
            (BatteryChargeState::Discharging, 70) => "battery-level-70-symbolic",
            (BatteryChargeState::Discharging, 60) => "battery-level-60-symbolic",
            (BatteryChargeState::Discharging, 50) => "battery-level-50-symbolic",
            (BatteryChargeState::Discharging, 40) => "battery-level-40-symbolic",
            (BatteryChargeState::Discharging, 30) => "battery-level-30-symbolic",
            (BatteryChargeState::Discharging, 20) => "battery-level-20-symbolic",
            (BatteryChargeState::Discharging, 10) => "battery-level-10-symbolic",
            (BatteryChargeState::Discharging, _) => "battery-level-0-symbolic",
        };
        let state_label = match bat.state {
            BatteryChargeState::Charging => "Charging",
            BatteryChargeState::Full => "Fully Charged",
            BatteryChargeState::Discharging => "On Battery",
        };
        let subtitle = if bat.millivolts > 0 {
            format!("{} mV · {state_label}", bat.millivolts)
        } else {
            String::from(state_label)
        };
        Self { icon_name, title: format!("Battery — {}%", bat.percent), subtitle }
    }
}

/// Remembered last non-zero / last fixed values used when toggling switches back on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConfigRememberedValues {
    /// Last non-zero deep sleep timeout in seconds.
    pub deep_sleep_secs: u16,
    /// Last non-zero lighting idle dim timeout in seconds.
    pub dim_after_secs: u16,
    /// Last non-zero lighting idle shutoff timeout in seconds.
    pub off_after_secs: u16,
    /// Last fixed display preset colour index (`0..=7`).
    pub display_colour: u8,
    /// Last fixed Esc logo preset colour index (`0..=7`).
    pub logo_colour: u8,
}

impl Default for ConfigRememberedValues {
    fn default() -> Self {
        Self {
            deep_sleep_secs: ctrl87_core::config::DEEP_SLEEP_DEFAULT_SECS,
            dim_after_secs: IDLE_DIM_DEFAULT_SECS,
            off_after_secs: IDLE_OFF_DEFAULT_SECS,
            display_colour: 4,
            logo_colour: 4,
        }
    }
}

/// Pure UI presentation for every control on the Configuration page.
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools)]
pub struct ConfigControlsState {
    // --- Battery & Wireless (Issue #6) ---
    /// Battery row presentation.
    pub battery: BatteryDisplay,
    /// Whether the Active Output combo is sensitive.
    pub wireless_output_sensitive: bool,
    /// Selected index for Active Output combo (`0..=4`).
    pub wireless_output_index: u32,
    /// Whether the Battery refresh button is sensitive.
    pub battery_refresh_sensitive: bool,
    /// Whether the 2.4 GHz pairing button is sensitive.
    pub wireless_radio_pairing_sensitive: bool,
    /// Whether the Bluetooth (BT1–BT3) pairing buttons are sensitive.
    pub wireless_ble_pairing_sensitive: bool,

    // --- Display (Issue #2) ---
    /// Whether the Display On/Off switch is sensitive.
    pub display_on_sensitive: bool,
    /// Active state of the Display On/Off switch.
    pub display_on_active: bool,
    /// Subtitle for the Display On/Off switch.
    pub display_on_subtitle: &'static str,
    /// Whether Display dependent controls (slot, brightness, speed, rainbow) are sensitive.
    pub display_details_sensitive: bool,
    /// Active display slot (`0..=slot_count`).
    pub display_slot: u8,
    /// Available Bank B display slot count.
    pub display_slot_count: u8,
    /// Display perceptual brightness level (`0..=10`).
    pub display_level: u8,
    /// Display speed UI index (`0` = Slowest .. `4` = Fastest).
    pub display_speed_ui: u32,
    /// Display rainbow active state.
    pub display_rainbow_active: bool,
    /// Whether Display fixed colour combo is sensitive.
    pub display_colour_sensitive: bool,
    /// Selected fixed display colour (`0..=7`).
    pub display_colour_index: u32,
    /// Whether the "Show Key Labels on Display" switch is sensitive.
    pub display_labels_sensitive: bool,
    /// Active state of the "Show Key Labels on Display" switch.
    pub display_labels_active: bool,
    /// Subtitle shown on the "Show Key Labels on Display" switch row.
    pub display_labels_subtitle: &'static str,

    // --- Esc Logo LEDs (Issue #3) ---
    /// Whether the Esc Logo switch is sensitive.
    pub logo_on_sensitive: bool,
    /// Active state of the Esc Logo switch.
    pub logo_on_active: bool,
    /// Subtitle for the Esc Logo switch.
    pub logo_on_subtitle: &'static str,
    /// Whether Logo effect mode & brightness are sensitive.
    pub logo_mode_sensitive: bool,
    /// Selected Logo effect mode index (`0..=5`).
    pub logo_mode_index: u32,
    /// Logo perceptual brightness level (`0..=10`).
    pub logo_level: u8,
    /// Whether Logo speed is sensitive.
    pub logo_speed_sensitive: bool,
    /// Logo speed UI index (`0` = Slowest .. `4` = Fastest).
    pub logo_speed_ui: u32,
    /// Whether Logo rainbow switch is sensitive.
    pub logo_rainbow_sensitive: bool,
    /// Logo rainbow active state.
    pub logo_rainbow_active: bool,
    /// Whether Logo fixed colour combo is sensitive.
    pub logo_colour_sensitive: bool,
    /// Selected fixed logo colour (`0..=7`).
    pub logo_colour_index: u32,

    // --- Backlight (Issue #5) ---
    /// Whether the Key Backlight On/Off switch is sensitive.
    pub backlight_on_sensitive: bool,
    /// Active state of the Key Backlight On/Off switch.
    pub backlight_on_active: bool,
    /// Subtitle for the Key Backlight On/Off switch.
    pub backlight_on_subtitle: &'static str,
    /// Whether the Key Backlight brightness slider is sensitive.
    pub backlight_level_sensitive: bool,
    /// Key Backlight perceptual brightness level (`0..=10`).
    pub backlight_level: u8,
    /// Whether the "Per-Key Static Colours" entry row is sensitive.
    pub per_key_sensitive: bool,

    // --- Power & Sleep (Issue #4) ---
    /// Whether the "Automatic Deep Sleep" switch is sensitive.
    pub deep_sleep_switch_sensitive: bool,
    /// Active state of the "Automatic Deep Sleep" switch.
    pub deep_sleep_switch_active: bool,
    /// Subtitle shown on the "Automatic Deep Sleep" switch row.
    pub deep_sleep_subtitle: &'static str,
    /// Whether the "Idle Timeout (seconds)" spin row is sensitive.
    pub deep_sleep_timeout_sensitive: bool,
    /// Value shown in the "Idle Timeout (seconds)" spin row.
    pub deep_sleep_timeout_secs: u16,
    /// Whether lighting idle dim/off switches are sensitive.
    pub lighting_idle_sensitive: bool,
    /// Subtitle for lighting idle dim switch.
    pub lighting_dim_subtitle: &'static str,
    /// Dim lighting when idle switch active.
    pub lighting_dim_active: bool,
    /// Whether Dim After & Dimmed Brightness spins are sensitive.
    pub lighting_dim_params_sensitive: bool,
    /// Dim After seconds (`10..=3600`).
    pub lighting_dim_secs: u16,
    /// Dimmed brightness percent (`5..=90`).
    pub lighting_dim_percent: u8,
    /// Turn off lighting when idle switch active.
    pub lighting_off_active: bool,
    /// Whether Turn Off After spin is sensitive.
    pub lighting_off_param_sensitive: bool,
    /// Turn Off After seconds (`10..=3600`).
    pub lighting_off_secs: u16,
    /// Whether Idle Clock Scaling combo is sensitive.
    pub slow_sleep_sensitive: bool,
    /// Selected Idle Clock Scaling combo index (`0..=2`).
    pub slow_sleep_index: u32,

    // --- Maintenance & Diagnostics (Issue #7) ---
    /// Crash log row icon name.
    pub crash_icon: &'static str,
    /// Optional CSS class for crash log icon (`Some("warning")` when crash recorded).
    pub crash_css_class: Option<&'static str>,
    /// Crash log row subtitle.
    pub crash_subtitle: String,
    /// Whether Crash Log "View…" button is sensitive.
    pub crash_view_sensitive: bool,
    /// Whether Keymap Reset "Reset…" button is sensitive.
    pub keymap_reset_sensitive: bool,
}

const DISPLAY_ON_SUBTITLE: &str = "Turn the 16 × 12 dot-matrix display on or off";
const LOGO_ON_SUBTITLE: &str = "Control the five LEDs beside the Esc key";
const BACKLIGHT_ON_SUBTITLE: &str = "Turn per-key RGB backlighting on or off";
const LIGHTING_DIM_SUBTITLE: &str = "Fade backlight and display after inactivity";
/// Subtitle shown when a feature was compiled out of the running firmware build.
pub const DISABLED_IN_BUILD_SUBTITLE: &str = "Disabled in this firmware build";

/// Formats a `0..=10` perceptual brightness step for the slider readout label.
#[must_use]
pub fn format_brightness_level(level: u8) -> String {
    if level == 0 { String::from("Off") } else { level.to_string() }
}

impl ConfigControlsState {
    /// Derives all widget sensitivity and value states from [`ConfigViewState`], remembered values, and `global_busy`.
    #[must_use]
    #[allow(clippy::too_many_lines)]
    pub fn from_state(state: &ConfigViewState, remembered: ConfigRememberedValues, global_busy: bool) -> Self {
        let clamped_deep = remembered.deep_sleep_secs.clamp(DEEP_SLEEP_MIN_SECS, DEEP_SLEEP_MAX_SECS);
        let clamped_dim = remembered.dim_after_secs.clamp(DEEP_SLEEP_MIN_SECS, DEEP_SLEEP_MAX_SECS);
        let clamped_off = remembered.off_after_secs.clamp(DEEP_SLEEP_MIN_SECS, DEEP_SLEEP_MAX_SECS);
        let mut base = Self {
            battery: BatteryDisplay::from_status(None),
            wireless_output_sensitive: false,
            wireless_output_index: 0,
            battery_refresh_sensitive: false,
            wireless_radio_pairing_sensitive: false,
            wireless_ble_pairing_sensitive: false,
            display_on_sensitive: false,
            display_on_active: false,
            display_on_subtitle: DISPLAY_ON_SUBTITLE,
            display_details_sensitive: false,
            display_slot: 0,
            display_slot_count: 0,
            display_level: 8,
            display_speed_ui: 2,
            display_rainbow_active: true,
            display_colour_sensitive: false,
            display_colour_index: u32::from(remembered.display_colour.min(7)),
            display_labels_sensitive: false,
            display_labels_active: false,
            display_labels_subtitle: DISPLAY_LABELS_SUBTITLE,
            logo_on_sensitive: false,
            logo_on_active: false,
            logo_on_subtitle: LOGO_ON_SUBTITLE,
            logo_mode_sensitive: false,
            logo_mode_index: 1,
            logo_level: 7,
            logo_speed_sensitive: false,
            logo_speed_ui: 2,
            logo_rainbow_sensitive: false,
            logo_rainbow_active: true,
            logo_colour_sensitive: false,
            logo_colour_index: u32::from(remembered.logo_colour.min(7)),
            backlight_on_sensitive: false,
            backlight_on_active: false,
            backlight_on_subtitle: BACKLIGHT_ON_SUBTITLE,
            backlight_level_sensitive: false,
            backlight_level: 7,
            per_key_sensitive: false,
            deep_sleep_switch_sensitive: false,
            deep_sleep_switch_active: false,
            deep_sleep_subtitle: DEEP_SLEEP_SUBTITLE,
            deep_sleep_timeout_sensitive: false,
            deep_sleep_timeout_secs: clamped_deep,
            lighting_idle_sensitive: false,
            lighting_dim_subtitle: LIGHTING_DIM_SUBTITLE,
            lighting_dim_active: false,
            lighting_dim_params_sensitive: false,
            lighting_dim_secs: clamped_dim,
            lighting_dim_percent: IDLE_DIM_PCT_DEFAULT,
            lighting_off_active: false,
            lighting_off_param_sensitive: false,
            lighting_off_secs: clamped_off,
            slow_sleep_sensitive: false,
            slow_sleep_index: 2,
            crash_icon: "dialog-information-symbolic",
            crash_css_class: None,
            crash_subtitle: String::from("Unavailable"),
            crash_view_sensitive: false,
            keymap_reset_sensitive: false,
        };

        match state {
            ConfigViewState::Unavailable { .. } | ConfigViewState::Loading => base,
            ConfigViewState::Ready { config, applying } => {
                let editable = !*applying && !global_busy;

                // Battery & Wireless
                let feat = config.features;
                base.battery = BatteryDisplay::from_status(config.battery);
                base.battery_refresh_sensitive = editable;
                if let Some(wl) = config.wireless {
                    base.wireless_output_sensitive = editable && (feat.radio || feat.ble);
                    base.wireless_output_index = wireless_output_to_combo(wl.output);
                    base.wireless_radio_pairing_sensitive = editable && feat.radio;
                    base.wireless_ble_pairing_sensitive = editable && feat.ble;
                }

                // Display
                if feat.display {
                    if let Some(d) = config.display {
                        base.display_on_sensitive = editable;
                        base.display_on_active = d.on;
                        base.display_details_sensitive = editable && d.on;
                        base.display_slot = d.slot;
                        base.display_slot_count = d.slot_count;
                        base.display_level = d.level;
                        base.display_speed_ui = firmware_speed_to_ui(d.speed);
                        match d.colour {
                            ZoneColour::Rainbow => {
                                base.display_rainbow_active = true;
                                base.display_colour_sensitive = false;
                            }
                            ZoneColour::Fixed(idx) => {
                                base.display_rainbow_active = false;
                                base.display_colour_sensitive = editable && d.on;
                                base.display_colour_index = u32::from(idx.min(7));
                            }
                        }
                    } else {
                        base.display_on_subtitle = UNSUPPORTED_FIRMWARE_SUBTITLE;
                    }
                    base.display_labels_sensitive = editable && config.display_key_labels.is_some();
                    base.display_labels_active = config.display_key_labels.unwrap_or(false);
                    base.display_labels_subtitle = if config.display_key_labels.is_some() {
                        DISPLAY_LABELS_SUBTITLE
                    } else {
                        UNSUPPORTED_FIRMWARE_SUBTITLE
                    };
                } else {
                    base.display_on_subtitle = DISABLED_IN_BUILD_SUBTITLE;
                    base.display_labels_subtitle = DISABLED_IN_BUILD_SUBTITLE;
                }

                // Esc Logo LEDs
                if !feat.backlight {
                    base.logo_on_subtitle = DISABLED_IN_BUILD_SUBTITLE;
                } else if let Some(l) = config.logo {
                    base.logo_on_sensitive = editable;
                    base.logo_on_active = l.on;
                    base.logo_mode_sensitive = editable && l.on;
                    base.logo_mode_index = u32::from(l.mode.as_u8());
                    base.logo_level = l.level;
                    base.logo_speed_sensitive = editable && l.on && l.mode.uses_speed();
                    base.logo_speed_ui = firmware_speed_to_ui(l.speed);
                    let uses_colour = l.mode.uses_colour();
                    base.logo_rainbow_sensitive = editable && l.on && uses_colour;
                    match l.colour {
                        ZoneColour::Rainbow => {
                            base.logo_rainbow_active = true;
                            base.logo_colour_sensitive = false;
                        }
                        ZoneColour::Fixed(idx) => {
                            base.logo_rainbow_active = false;
                            base.logo_colour_sensitive = editable && l.on && uses_colour;
                            base.logo_colour_index = u32::from(idx.min(7));
                        }
                    }
                } else {
                    base.logo_on_subtitle = UNSUPPORTED_FIRMWARE_SUBTITLE;
                }

                // Key Backlight
                if !feat.backlight {
                    base.backlight_on_subtitle = DISABLED_IN_BUILD_SUBTITLE;
                } else if let Some(bl) = config.backlight {
                    base.backlight_on_sensitive = editable;
                    base.backlight_on_active = bl.on;
                    base.backlight_level_sensitive = editable && bl.on;
                    base.backlight_level = bl.level;
                } else {
                    base.backlight_on_subtitle = UNSUPPORTED_FIRMWARE_SUBTITLE;
                }

                // Per-Key Backlight editor
                base.per_key_sensitive = editable && feat.backlight;

                // Power & Sleep
                let deep_sleep_active = matches!(config.deep_sleep, Some(DeepSleep::AfterSeconds(_)));
                base.deep_sleep_switch_sensitive = editable && config.deep_sleep.is_some();
                base.deep_sleep_switch_active = deep_sleep_active;
                base.deep_sleep_subtitle =
                    if config.deep_sleep.is_some() { DEEP_SLEEP_SUBTITLE } else { UNSUPPORTED_FIRMWARE_SUBTITLE };
                base.deep_sleep_timeout_sensitive = editable && deep_sleep_active;
                base.deep_sleep_timeout_secs = match config.deep_sleep {
                    Some(DeepSleep::AfterSeconds(secs)) => secs.clamp(DEEP_SLEEP_MIN_SECS, DEEP_SLEEP_MAX_SECS),
                    _ => clamped_deep,
                };

                if !feat.backlight {
                    base.lighting_dim_subtitle = DISABLED_IN_BUILD_SUBTITLE;
                } else if let Some(idle) = config.lighting_idle {
                    base.lighting_idle_sensitive = editable;
                    let dim_on = idle.dim_after_secs > 0;
                    let off_on = idle.off_after_secs > 0;
                    base.lighting_dim_active = dim_on;
                    base.lighting_dim_params_sensitive = editable && dim_on;
                    base.lighting_dim_secs = if dim_on {
                        idle.dim_after_secs.clamp(DEEP_SLEEP_MIN_SECS, DEEP_SLEEP_MAX_SECS)
                    } else {
                        clamped_dim
                    };
                    base.lighting_dim_percent = idle.dim_percent;
                    base.lighting_off_active = off_on;
                    base.lighting_off_param_sensitive = editable && off_on;
                    base.lighting_off_secs = if off_on {
                        idle.off_after_secs.clamp(DEEP_SLEEP_MIN_SECS, DEEP_SLEEP_MAX_SECS)
                    } else {
                        clamped_off
                    };
                } else {
                    base.lighting_dim_subtitle = UNSUPPORTED_FIRMWARE_SUBTITLE;
                }

                if let Some(slow) = config.slow_sleep {
                    base.slow_sleep_sensitive = editable;
                    base.slow_sleep_index = match slow {
                        SlowSleepMode::Off => 0,
                        SlowSleepMode::Pll => 1,
                        SlowSleepMode::Idle => 2,
                    };
                }

                // Maintenance & Diagnostics
                match &config.crash_log {
                    Some(CrashLogStatus::Available { has_crash: true, crashes, .. }) => {
                        base.crash_icon = "dialog-warning-symbolic";
                        base.crash_css_class = Some("warning");
                        base.crash_subtitle = format!("Crash record stored on keyboard ({crashes} recorded)");
                        base.crash_view_sensitive = editable;
                    }
                    Some(CrashLogStatus::Available { has_crash: false, .. }) => {
                        base.crash_icon = "dialog-information-symbolic";
                        base.crash_css_class = None;
                        base.crash_subtitle = String::from("No crash recorded");
                        base.crash_view_sensitive = editable;
                    }
                    Some(CrashLogStatus::Unavailable) => {
                        base.crash_icon = "dialog-information-symbolic";
                        base.crash_css_class = None;
                        base.crash_subtitle = String::from("Stripped in this firmware build (diag-crash disabled)");
                        base.crash_view_sensitive = false;
                    }
                    None => {
                        base.crash_subtitle = String::from("Not reported by this firmware");
                        base.crash_view_sensitive = false;
                    }
                }
                base.keymap_reset_sensitive = editable;

                base
            }
        }
    }
}

/// Direction for keyboard navigation inside the Per-Key Static RGB Editor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NavDir {
    Left,
    Right,
    Up,
    Down,
}

/// Quick palette swatches offered in the Per-Key Static RGB Editor.
pub const PER_KEY_SWATCHES: [(&str, [u8; 3]); 10] = [
    ("Off", [0x00, 0x00, 0x00]),
    ("White", [0xFF, 0xFF, 0xFF]),
    ("Red", [0xFF, 0x20, 0x20]),
    ("Orange", [0xFF, 0x80, 0x00]),
    ("Yellow", [0xFF, 0xE0, 0x00]),
    ("Green", [0x00, 0xE0, 0x40]),
    ("Cyan", [0x00, 0xD8, 0xFF]),
    ("Blue", [0x20, 0x60, 0xFF]),
    ("Purple", [0x90, 0x30, 0xFF]),
    ("Pink", [0xFF, 0x40, 0xB0]),
];

/// Pure headless state for the Per-Key Static RGB Editor (Issue #5).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PerKeyEditorState {
    /// Colours originally loaded from the keyboard (or last saved).
    pub saved: PerKeyColors,
    /// Current working buffer of 84 key colours.
    pub current: PerKeyColors,
    /// Active paint colour.
    pub active_color: [u8; 3],
    /// Currently focused key index (`0..84`) for keyboard navigation.
    pub focused_key: usize,
    /// Whether live preview is enabled.
    pub live_preview: bool,
}

impl PerKeyEditorState {
    /// Creates an editor initialized with the keyboard's stored per-key colours.
    #[must_use]
    pub fn new(initial: PerKeyColors) -> Self {
        Self {
            saved: initial.clone(),
            current: initial,
            active_color: [0x00, 0xD8, 0xFF],
            focused_key: 0,
            live_preview: true,
        }
    }

    /// Returns `true` when any key differs from `saved`.
    #[must_use]
    pub fn is_dirty(&self) -> bool {
        self.current != self.saved
    }

    /// Marks the current buffer as saved.
    pub fn mark_saved(&mut self) {
        self.saved = self.current.clone();
    }

    /// Paints key `idx` with `active_color`; returns `true` if its colour actually changed.
    pub fn paint(&mut self, idx: usize) -> bool {
        if idx >= CTRL87_KEY_COUNT || self.current.keys[idx] == self.active_color {
            return false;
        }
        self.current.keys[idx] = self.active_color;
        true
    }

    /// Picks key `idx`'s colour as the new `active_color`.
    pub fn eyedrop(&mut self, idx: usize) -> Option<[u8; 3]> {
        let c = *self.current.keys.get(idx)?;
        self.active_color = c;
        Some(c)
    }

    /// Fills all 84 keys with `active_color`.
    pub fn fill_all(&mut self) {
        self.current.keys.fill(self.active_color);
    }

    /// Clears all 84 keys to `#000000` (Off).
    pub fn clear_all(&mut self) {
        self.current.keys.fill([0, 0, 0]);
    }

    /// Hit-tests keyboard coordinates in key units (`x ∈ [0, 18.5]`, `y ∈ [0, 6.25]`) and returns key index `0..84`.
    #[must_use]
    pub fn hit_test(u_x: f32, u_y: f32) -> Option<usize> {
        for key in &CTRL87_KEYS {
            if u_x >= key.x && u_x <= key.x + key.w && u_y >= key.y && u_y <= key.y + 1.0 {
                return Some(usize::from(key.index));
            }
        }
        None
    }

    /// Moves keyboard focus to the nearest key in `dir`.
    pub fn navigate(&mut self, dir: NavDir) -> usize {
        let cur = CTRL87_KEYS[self.focused_key];
        let cx = cur.x + cur.w * 0.5;
        let cy = cur.y + 0.5;

        let mut best: Option<(usize, f32)> = None;
        for key in &CTRL87_KEYS {
            let idx = usize::from(key.index);
            if idx == self.focused_key {
                continue;
            }
            let kx = key.x + key.w * 0.5;
            let ky = key.y + 0.5;
            let dx = kx - cx;
            let dy = ky - cy;
            let matches = match dir {
                NavDir::Left => key.row == cur.row && dx < -0.1,
                NavDir::Right => key.row == cur.row && dx > 0.1,
                NavDir::Up => dy < -0.5,
                NavDir::Down => dy > 0.5,
            };
            if !matches {
                continue;
            }
            let score = match dir {
                NavDir::Left | NavDir::Right => dx.abs(),
                NavDir::Up | NavDir::Down => dy.abs() * 2.0 + dx.abs(),
            };
            if best.is_none_or(|(_, s)| score < s) {
                best = Some((idx, score));
            }
        }
        if let Some((next, _)) = best {
            self.focused_key = next;
        }
        self.focused_key
    }

    /// Returns `true` if a keycap legend over `rgb` should be drawn dark (high luminance fill).
    #[must_use]
    pub fn legend_should_be_dark(rgb: [u8; 3]) -> bool {
        let lum = 0.299 * f32::from(rgb[0]) + 0.587 * f32::from(rgb[1]) + 0.114 * f32::from(rgb[2]);
        lum > 145.0
    }
}

/// Action triggered by the global status banner's button.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BannerAction {
    /// No button shown.
    None,
    /// Re-run USB device detection.
    Retry,
    /// Exit the NationalChip ROM loader (`a700:0002`).
    LeaveLoader,
    /// Copy the udev rules install command to the clipboard.
    CopyUdevCommand,
}

/// Pure presentation for the window-wide `adw::Banner` shown beneath the header bar.
///
/// Hidden whenever the keyboard is connected and running Ctrl87 firmware.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusBannerDisplay {
    /// Whether the banner is visible.
    pub revealed: bool,
    /// Banner message text.
    pub title: String,
    /// Optional button label (`""` hides the button).
    pub button_label: &'static str,
    /// Action performed when the banner button is clicked.
    pub action: BannerAction,
}

impl StatusBannerDisplay {
    /// Hidden banner state (used during initial detection and while Ctrl87 firmware is connected).
    #[must_use]
    pub const fn hidden() -> Self {
        Self { revealed: false, title: String::new(), button_label: "", action: BannerAction::None }
    }

    /// USB permission banner instructing the user to install the udev rules.
    #[must_use]
    pub fn usb_permission() -> Self {
        Self {
            revealed: true,
            title: String::from("USB permission denied — install the udev rules to access the CTRL87 without sudo."),
            button_label: "Copy Install Command",
            action: BannerAction::CopyUdevCommand,
        }
    }

    /// Maps a `device::detect()` outcome to the global banner state.
    #[must_use]
    pub fn from_detection(result: &Result<DeviceState, Error>) -> Self {
        match result {
            Ok(DeviceState::Ctrl87 { .. }) => Self::hidden(),
            Ok(DeviceState::Ctrl87Dongle { .. }) => Self {
                revealed: true,
                title: String::from(
                    "Connected via 2.4 GHz dongle — live configuration enabled (connect via USB to flash)",
                ),
                button_label: "",
                action: BannerAction::None,
            },
            Ok(DeviceState::NotFound) => Self {
                revealed: true,
                title: String::from("No CTRL87 keyboard detected — connect via USB"),
                button_label: "Retry",
                action: BannerAction::Retry,
            },
            Ok(DeviceState::InLoader) => Self {
                revealed: true,
                title: String::from("Keyboard is in ROM loader mode"),
                button_label: "Leave Loader",
                action: BannerAction::LeaveLoader,
            },
            Ok(DeviceState::Vendor { version }) => Self {
                revealed: true,
                title: format!(
                    "Vendor firmware {version} detected — flash Ctrl87 firmware to enable live configuration"
                ),
                button_label: "",
                action: BannerAction::None,
            },
            Err(Error::UsbPermission(_)) => Self::usb_permission(),
            Err(other) => Self {
                revealed: true,
                title: format!("Unable to detect keyboard: {other}"),
                button_label: "Retry",
                action: BannerAction::Retry,
            },
        }
    }
}

/// UI-ready presentation of an **Asset Library**'s Bank B budget.
#[derive(Debug, Clone, PartialEq)]
pub struct BudgetDisplay {
    /// Total packed bytes for enabled slots and metadata sections.
    pub used_bytes: usize,
    /// Maximum allowed Bank B **Asset Partition** size (`479,232` B = 468 KiB).
    pub max_bytes: usize,
    /// Progress bar fraction clamped to `0.0..=1.0`.
    pub fraction: f64,
    /// `true` when within the 468 KiB and 255-slot limits.
    pub can_flash: bool,
    /// Primary label text, e.g. `"35.5 / 468 KiB (36,314 / 479,232 B)"`.
    pub headline: String,
    /// Actionable guidance shown when `can_flash` is `false`.
    pub warning: Option<String>,
}

impl BudgetDisplay {
    /// Computes display strings, progress fraction, and over-budget gating from a [`BudgetSummary`].
    #[must_use]
    pub fn from_summary(summary: &BudgetSummary) -> Self {
        #[allow(clippy::cast_precision_loss)]
        let used_kib = summary.total_bytes as f64 / 1024.0;
        #[allow(clippy::cast_precision_loss)]
        let max_kib = summary.max_bytes as f64 / 1024.0;
        #[allow(clippy::cast_precision_loss)]
        let fraction = if summary.max_bytes == 0 {
            1.0
        } else {
            (summary.total_bytes as f64 / summary.max_bytes as f64).clamp(0.0, 1.0)
        };

        let headline = format!(
            "{used_kib:.1} / {max_kib:.0} KiB ({} / {} B)",
            format_bytes_commas(summary.total_bytes),
            format_bytes_commas(summary.max_bytes),
        );

        let warning = if summary.fits {
            None
        } else if summary.total_bytes > summary.max_bytes {
            let over_bytes = summary.total_bytes - summary.max_bytes;
            #[allow(clippy::cast_precision_loss)]
            let over_kib = over_bytes as f64 / 1024.0;

            let mut enabled: Vec<_> = summary.slots.iter().filter(|s| s.enabled).collect();
            enabled.sort_by_key(|b| std::cmp::Reverse(b.packed_bytes));
            let suggestion = if let Some(biggest) = enabled.first() {
                #[allow(clippy::cast_precision_loss)]
                let big_kib = biggest.packed_bytes as f64 / 1024.0;
                format!(
                    " Disable, remove, or reduce frames on \"{}\" ({big_kib:.1} KiB), or switch RGB888 slots to RGB565.",
                    biggest.name
                )
            } else {
                String::from(" Disable or remove one or more Display Slots before flashing.")
            };

            Some(format!("Over budget by {over_kib:.1} KiB ({} B).{suggestion}", format_bytes_commas(over_bytes)))
        } else {
            Some(format!(
                "Too many enabled Display Slots ({} / {MAX_DISPLAY_SLOTS} maximum). Disable or remove {} slot(s) before flashing.",
                summary.enabled_slot_count,
                summary.enabled_slot_count.saturating_sub(MAX_DISPLAY_SLOTS),
            ))
        };

        Self {
            used_bytes: summary.total_bytes,
            max_bytes: summary.max_bytes,
            fraction,
            can_flash: summary.fits,
            headline,
            warning,
        }
    }
}

/// Formats a non-negative integer with ASCII comma thousands separators (e.g. `479232` -> `"479,232"`).
#[must_use]
pub fn format_bytes_commas(n: usize) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (idx, ch) in s.chars().enumerate() {
        if idx > 0 && (s.len() - idx).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

/// Formats a concise subtitle for a **Display Slot** row showing origin, encoding, frame count, and byte cost.
#[must_use]
pub fn format_slot_subtitle(entry: &SlotEntry) -> String {
    let origin = match entry.origin {
        SlotOrigin::Stock => "Stock",
        SlotOrigin::LegacyCustom => "Legacy",
        SlotOrigin::Custom => "Custom",
    };
    let enc = match entry.encoding {
        SlotEncoding::Mono => "Mono",
        SlotEncoding::Rgb565 => "RGB565",
        SlotEncoding::Rgb888 => "RGB888",
    };
    let frames = if entry.frame_count == 1 { String::from("1 frame") } else { format!("{} frames", entry.frame_count) };
    let bytes = entry.packed_bytes();
    #[allow(clippy::cast_precision_loss)]
    let kib = bytes as f64 / 1024.0;
    format!("{origin} • {enc} • {frames} • {kib:.1} KiB ({} B)", format_bytes_commas(bytes))
}

/// Formats a short human-readable summary of an opened **Asset Library**'s provenance and contents.
#[must_use]
pub fn format_library_summary(lib: &AssetLibrary) -> String {
    let manifest = lib.manifest();
    let provenance = match &manifest.source {
        LibrarySource::CustomOnly => String::from("Custom-only library"),
        LibrarySource::StockExtracted { firmware_version, from_flash_dump, .. } => {
            if *from_flash_dump {
                format!("Extracted from Stock Backup (fw {firmware_version})")
            } else {
                format!("Extracted from stock fw {firmware_version} file")
            }
        }
    };
    let enabled = manifest.slots.iter().filter(|s| s.enabled).count();
    let total = manifest.slots.len();
    let mut extras = Vec::new();
    if manifest.lighting_tables.is_some() {
        extras.push("Lighting Tables");
    }
    if manifest.key_labels.is_some() {
        extras.push("Key Labels");
    }
    if extras.is_empty() {
        format!("{provenance} • {enabled}/{total} Display Slots enabled")
    } else {
        format!("{provenance} • {} • {enabled}/{total} Display Slots enabled", extras.join(", "))
    }
}

/// Decoded playback sequence for live `16 × 12` animation preview.
#[derive(Debug, Clone)]
pub struct PreviewAnimation {
    /// Decoded `16 × 12` RGB frames in playback step order.
    frames: Vec<Frame>,
    /// Delay in milliseconds for each playback step (same length as `frames`).
    delays_ms: Vec<u16>,
    /// Current playback step index (`0..frames.len()`).
    step: usize,
}

impl PreviewAnimation {
    /// Decodes a [`DisplaySlot`] into an ordered sequence of `16 × 12` [`Frame`]s and per-step delays.
    #[must_use]
    pub fn from_slot(slot: &DisplaySlot) -> Self {
        let frame_bytes = slot.encoding.frame_bytes();
        let frame_count = usize::from(slot.frame_count);
        let step_count = slot.step_count();

        let mut frames = Vec::with_capacity(step_count);
        let mut delays_ms = Vec::with_capacity(step_count);

        for step_idx in 0..step_count {
            let raw_idx = if slot.frame_order.is_empty() { step_idx } else { usize::from(slot.frame_order[step_idx]) };
            if raw_idx >= frame_count {
                continue;
            }
            let start = raw_idx * frame_bytes;
            let end = start + frame_bytes;
            if end > slot.frame_data.len() {
                continue;
            }
            let raw = &slot.frame_data[start..end];
            let frame = decode_slot_frame(slot.encoding, slot.flags, raw, step_idx);
            let delay = slot.delays_ms.get(step_idx).copied().unwrap_or(slot.default_delay_ms);
            frames.push(frame);
            delays_ms.push(delay);
        }

        Self { frames, delays_ms, step: 0 }
    }

    /// Number of playback steps.
    #[cfg(test)]
    #[must_use]
    pub fn len(&self) -> usize {
        self.frames.len()
    }

    /// `true` if this preview has multiple frames to animate.
    #[must_use]
    pub fn is_animated(&self) -> bool {
        self.frames.len() > 1
    }

    /// Current `16 × 12` RGB frame, if any.
    #[must_use]
    pub fn current_frame(&self) -> Option<&Frame> {
        self.frames.get(self.step)
    }

    /// Delay in milliseconds before advancing from the current frame.
    ///
    /// Returns `0` for static (0 or 1 frame) slots, and at least [`MIN_PREVIEW_DELAY_MS`] for multi-frame animations.
    #[must_use]
    pub fn current_delay_ms(&self) -> u64 {
        if !self.is_animated() {
            return 0;
        }
        let default_ms = u64::from(DEFAULT_ANIMATION_DELAY_MS);
        let raw = u64::from(self.delays_ms.get(self.step).copied().unwrap_or(DEFAULT_ANIMATION_DELAY_MS));
        if raw == 0 { default_ms } else { raw.max(MIN_PREVIEW_DELAY_MS) }
    }

    /// Advances to the next playback step (wrapping at the end) and returns the new step index.
    pub fn advance(&mut self) -> usize {
        if self.frames.is_empty() {
            return 0;
        }
        self.step = (self.step + 1) % self.frames.len();
        self.step
    }

    /// Human-readable caption for the preview area (e.g. `"Step 3 / 13 • 120 ms"` or `"Static • 16 × 12"`).
    #[must_use]
    pub fn caption(&self) -> String {
        if self.frames.is_empty() {
            String::from("No preview")
        } else if self.frames.len() == 1 {
            String::from("Static • 16 × 12")
        } else {
            format!("Step {} / {} • {} ms", self.step + 1, self.frames.len(), self.current_delay_ms())
        }
    }
}

fn decode_slot_frame(encoding: SlotEncoding, flags: u8, raw: &[u8], step_idx: usize) -> Frame {
    match encoding {
        SlotEncoding::Mono => {
            if flags & FLAG_MONO_GRADIENT != 0 {
                decode_mono_gradient(raw, step_idx)
            } else {
                display::decode_mono(raw, MONO_TINT)
            }
        }
        SlotEncoding::Rgb565 => display::decode_rgb565(raw),
        SlotEncoding::Rgb888 => display::decode_rgb888(raw),
    }
}

/// Decodes a monochrome frame with a scrolling rainbow row gradient matching the keyboard's `FLAG_MONO_GRADIENT` style.
fn decode_mono_gradient(raw: &[u8], step_idx: usize) -> Frame {
    let mut pixels = [[[0u8; 3]; COLS]; ROWS];
    for (r, row_px) in pixels.iter_mut().enumerate() {
        let bits = u16::from_le_bytes([raw[r * 2], raw[r * 2 + 1]]);
        let hue = u16::try_from((step_idx * 18 + r * 14) % 360).unwrap_or(0);
        let colour = hsv_to_rgb(hue);
        for (c, px) in row_px.iter_mut().enumerate() {
            if bits & (1 << c) != 0 {
                *px = colour;
            }
        }
    }
    Frame { pixels }
}

/// Simple full-saturation, full-value HSV-to-RGB helper for `FLAG_MONO_GRADIENT` preview tinting.
fn hsv_to_rgb(hue_deg: u16) -> [u8; 3] {
    let h = hue_deg % 360;
    let sector = h / 60;
    let frac = u8::try_from((h % 60) * 255 / 60).unwrap_or(0);
    match sector {
        0 => [255, frac, 0],
        1 => [255 - frac, 255, 0],
        2 => [0, 255, frac],
        3 => [0, 255 - frac, 255],
        4 => [frac, 0, 255],
        _ => [255, 0, 255 - frac],
    }
}

/// Maps [`ScaleMode`] to its ComboRow index (`0 = Fit`, `1 = CenterCrop`).
#[must_use]
pub const fn scale_mode_to_index(mode: ScaleMode) -> u32 {
    match mode {
        ScaleMode::Fit => 0,
        ScaleMode::CenterCrop => 1,
    }
}

/// Maps a ComboRow index back to [`ScaleMode`].
#[must_use]
pub const fn index_to_scale_mode(idx: u32) -> ScaleMode {
    match idx {
        1 => ScaleMode::CenterCrop,
        _ => ScaleMode::Fit,
    }
}

/// Maps [`DownscaleFilter`] to its ComboRow index (`0 = Smooth`, `1 = Nearest`).
#[must_use]
pub const fn filter_to_index(filter: DownscaleFilter) -> u32 {
    match filter {
        DownscaleFilter::Smooth => 0,
        DownscaleFilter::Nearest => 1,
    }
}

/// Maps a ComboRow index back to [`DownscaleFilter`].
#[must_use]
pub const fn index_to_filter(idx: u32) -> DownscaleFilter {
    match idx {
        1 => DownscaleFilter::Nearest,
        _ => DownscaleFilter::Smooth,
    }
}

/// Maps [`SlotEncoding`] to its custom-import ComboRow index (`0 = Rgb565`, `1 = Rgb888`).
#[must_use]
pub const fn encoding_to_index(encoding: SlotEncoding) -> u32 {
    match encoding {
        SlotEncoding::Rgb888 => 1,
        SlotEncoding::Rgb565 | SlotEncoding::Mono => 0,
    }
}

/// Maps a custom-import ComboRow index back to [`SlotEncoding`].
#[must_use]
pub const fn index_to_encoding(idx: u32) -> SlotEncoding {
    match idx {
        1 => SlotEncoding::Rgb888,
        _ => SlotEncoding::Rgb565,
    }
}

/// Converts `max_frames: Option<u16>` to a SpinRow value (`0` means no reduction).
#[must_use]
pub fn max_frames_to_spin(max_frames: Option<u16>) -> f64 {
    f64::from(max_frames.unwrap_or(0))
}

/// Converts a SpinRow value back to `Option<u16>` (`<= 0` means `None`).
#[must_use]
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
pub fn spin_to_max_frames(value: f64) -> Option<u16> {
    let rounded = value.round();
    if rounded < 1.0 { None } else { Some((rounded.min(f64::from(u16::MAX))) as u16) }
}

/// Builds a [`MediaImportOptions`] from the custom-slot editor controls.
#[must_use]
pub fn import_options_from_controls(
    scale_idx: u32,
    filter_idx: u32,
    encoding_idx: u32,
    max_frames_spin: f64,
    reactive_speed: bool,
) -> MediaImportOptions {
    MediaImportOptions {
        scale_mode: index_to_scale_mode(scale_idx),
        filter: index_to_filter(filter_idx),
        encoding: index_to_encoding(encoding_idx),
        max_frames: spin_to_max_frames(max_frames_spin),
        reactive_speed,
    }
}

/// Persisted UI preferences for the GTK frontend (last opened **Asset Library** and separate file-picker folders).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[allow(clippy::struct_field_names)]
pub struct AppState {
    /// Last opened, created, or extracted **Asset Library** directory.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub library_dir: Option<PathBuf>,
    /// Last directory used when importing custom media (`PNG`/`GIF`/`APNG`/`JPEG`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media_dir: Option<PathBuf>,
    /// Last directory used when choosing a wallpaper image for accent colour matching.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wallpaper_dir: Option<PathBuf>,
}

impl AppState {
    /// Loads persisted UI state from `path`, falling back to [`Self::default`] if missing or invalid.
    #[must_use]
    pub fn load(path: &Path) -> Self {
        let Ok(raw) = std::fs::read_to_string(path) else {
            return Self::default();
        };
        serde_json::from_str(&raw).unwrap_or_default()
    }

    /// Writes UI state to `path`, creating parent directories as needed.
    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)?;
        }
        let mut json = serde_json::to_string_pretty(self).map_err(std::io::Error::other)?;
        json.push('\n');
        std::fs::write(path, json)
    }

    /// Records the most recently opened/created **Asset Library** directory.
    pub fn set_library_dir(&mut self, dir: &Path) {
        self.library_dir = Some(dir.to_path_buf());
    }

    /// Records the parent directory of a chosen custom media file, ignoring virtual single-file Flatpak portal dirs.
    pub fn record_media_file(&mut self, file_path: &Path) {
        if let Some(parent) = usable_parent_dir(file_path) {
            self.media_dir = Some(parent);
        }
    }

    /// Records the parent directory of a chosen wallpaper file, ignoring virtual single-file Flatpak portal dirs.
    pub fn record_wallpaper_file(&mut self, file_path: &Path) {
        if let Some(parent) = usable_parent_dir(file_path) {
            self.wallpaper_dir = Some(parent);
        }
    }

    /// Initial folder for the **Asset Library** folder picker, if the remembered folder exists.
    #[must_use]
    pub fn library_initial_folder(&self) -> Option<PathBuf> {
        usable_existing_dir(self.library_dir.as_deref())
    }

    /// Initial folder for the **Add Media** file picker, if the remembered folder exists.
    #[must_use]
    pub fn media_initial_folder(&self) -> Option<PathBuf> {
        usable_existing_dir(self.media_dir.as_deref())
    }

    /// Initial folder for the **Choose Wallpaper** file picker:
    /// prefers the last-used wallpaper folder, then system wallpaper directories (e.g. `/usr/share/backgrounds`,
    /// `/usr/share/wallpapers`), then `Pictures/Wallpapers`, then user backgrounds (`~/.local/share/backgrounds`),
    /// then `Pictures`.
    #[must_use]
    pub fn wallpaper_initial_folder(
        &self,
        system_dirs: &[&Path],
        pictures_dir: Option<&Path>,
        user_backgrounds_dir: Option<&Path>,
    ) -> Option<PathBuf> {
        if let Some(saved) = usable_existing_dir(self.wallpaper_dir.as_deref()) {
            return Some(saved);
        }
        for &sys_dir in system_dirs {
            if sys_dir.is_dir() {
                return Some(sys_dir.to_path_buf());
            }
        }
        if let Some(pics) = pictures_dir {
            let wallpapers = pics.join("Wallpapers");
            if wallpapers.is_dir() {
                return Some(wallpapers);
            }
        }
        if let Some(user_bg) = user_backgrounds_dir
            && user_bg.is_dir()
        {
            return Some(user_bg.to_path_buf());
        }
        pictures_dir.filter(|p| p.is_dir()).map(Path::to_path_buf)
    }
}

/// Returns `dir` if it exists on disk and is not a virtual single-file Flatpak document-portal directory.
fn usable_existing_dir(dir: Option<&Path>) -> Option<PathBuf> {
    dir.filter(|d| d.is_dir() && !is_flatpak_doc_portal_dir(d)).map(Path::to_path_buf)
}

/// Returns `file_path`'s parent directory if it is non-empty and not a virtual Flatpak document-portal directory.
fn usable_parent_dir(file_path: &Path) -> Option<PathBuf> {
    let parent = file_path.parent()?;
    if parent.as_os_str().is_empty() || is_flatpak_doc_portal_dir(parent) {
        return None;
    }
    Some(parent.to_path_buf())
}

/// Returns `true` if `dir` is a Flatpak XDG document-portal mount (`/run/user/<uid>/doc` or `/run/user/<uid>/doc/<id>`).
fn is_flatpak_doc_portal_dir(dir: &Path) -> bool {
    let parts: Vec<&str> = dir.components().filter_map(|c| c.as_os_str().to_str()).collect();
    // Matches ["/", "run", "user", "<uid>", "doc"] or ["/", "run", "user", "<uid>", "doc", "<hash>"]
    parts.len() >= 5
        && parts.len() <= 6
        && parts[0] == "/"
        && parts[1] == "run"
        && parts[2] == "user"
        && parts[4] == "doc"
}

/// Adjusts `current_percent` by `delta_steps` increments of [`SPEED_STEP_PERCENT`] (`0.1×`),
/// clamped to `MIN_SPEED_PERCENT..=MAX_SPEED_PERCENT`.
#[must_use]
pub fn step_speed_percent(current_percent: u16, delta_steps: i32) -> u16 {
    let next = i32::from(current_percent) + delta_steps * SPEED_STEP_PERCENT;
    let clamped = next.clamp(i32::from(MIN_SPEED_PERCENT), i32::from(MAX_SPEED_PERCENT));
    u16::try_from(clamped).expect("clamped to MIN_SPEED_PERCENT..=MAX_SPEED_PERCENT")
}

/// Formats a playback speed percentage for the UI (e.g. `120` → `"Base speed × 1.2"`).
#[must_use]
pub fn format_speed_label(speed_percent: u16) -> String {
    let whole = speed_percent / 100;
    let tenths = (speed_percent % 100) / 10;
    format!("Base speed × {whole}.{tenths}")
}

/// Formats the pre-write confirmation summary shown to the user before erasing and programming flash.
#[must_use]
pub fn format_plan(
    backup: Option<(&Path, &str)>,
    boot_area_differs: bool,
    asset_pack_bytes: Option<usize>,
    vendor_overwrites_assets_warning: bool,
) -> String {
    let mut parts: Vec<String> = Vec::new();
    if let Some((backup_path, backup_sha)) = backup {
        let short_sha = if backup_sha.len() >= 12 { &backup_sha[..12] } else { backup_sha };
        parts.push(format!("Backup saved: {} (SHA-256 {short_sha}…)", backup_path.display()));
    }

    if let Some(pack_len) = asset_pack_bytes {
        #[allow(clippy::cast_precision_loss)]
        let used_kib = pack_len as f64 / 1024.0;
        #[allow(clippy::cast_precision_loss)]
        let max_kib = MAX_SIZE as f64 / 1024.0;
        parts.push(format!(
            "Asset Partition: {used_kib:.1} / {max_kib:.0} KiB ({} / {} B)",
            format_bytes_commas(pack_len),
            format_bytes_commas(MAX_SIZE),
        ));
    }

    if vendor_overwrites_assets_warning {
        parts.push(String::from("Warning: installing vendor firmware overwrites the Asset Partition."));
    }

    if boot_area_differs {
        parts.push(String::from("Note: the backup's boot area differs and will not be written."));
    }

    parts.push(String::from(
        "Before writing: ensure the USB cable is seated firmly directly in the computer, the battery is charged, \
         and do not touch the keyboard until it restarts.",
    ));
    parts.join("\n\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use ctrl87_core::asset_library::SlotBudget;

    fn sample_budget(total_bytes: usize, enabled_slot_count: usize, slots: Vec<SlotBudget>) -> BudgetSummary {
        BudgetSummary {
            header_bytes: 64,
            lighting_tables_bytes: 1756,
            key_labels_bytes: 2304,
            slot_table_header_bytes: if enabled_slot_count > 0 { 4 } else { 0 },
            slots,
            enabled_slot_count,
            total_bytes,
            max_bytes: MAX_SIZE,
            fits: total_bytes <= MAX_SIZE && enabled_slot_count <= MAX_DISPLAY_SLOTS,
        }
    }

    #[test]
    fn budget_display_formats_under_budget_and_enables_flash() {
        let summary = sample_budget(36_314, 3, vec![]);
        let display = BudgetDisplay::from_summary(&summary);
        assert!(display.can_flash);
        assert!(display.warning.is_none());
        assert!(display.headline.contains("35.5 / 468 KiB"), "headline: {}", display.headline);
        assert!(display.headline.contains("36,314 / 479,232 B"), "headline: {}", display.headline);
        assert!(display.fraction > 0.07 && display.fraction < 0.08);
    }

    #[test]
    fn budget_display_exact_468_kib_limit_still_fits() {
        let summary = sample_budget(MAX_SIZE, 1, vec![]);
        let display = BudgetDisplay::from_summary(&summary);
        assert!(display.can_flash);
        assert!(display.warning.is_none());
        assert!((display.fraction - 1.0).abs() < f64::EPSILON);
    }

    #[test]
    fn budget_display_over_budget_disables_flash_and_names_largest_slot() {
        let slots = vec![
            SlotBudget {
                id: "small".into(),
                name: "Small Icon".into(),
                enabled: true,
                encoding: SlotEncoding::Rgb565,
                frame_count: 1,
                packed_bytes: 408,
            },
            SlotBudget {
                id: "huge".into(),
                name: "Huge GIF".into(),
                enabled: true,
                encoding: SlotEncoding::Rgb888,
                frame_count: 900,
                packed_bytes: 518_424,
            },
            SlotBudget {
                id: "disabled-giant".into(),
                name: "Disabled Giant".into(),
                enabled: false,
                encoding: SlotEncoding::Rgb888,
                frame_count: 1000,
                packed_bytes: 576_024,
            },
        ];
        let summary = sample_budget(MAX_SIZE + 4096, 2, slots);
        let display = BudgetDisplay::from_summary(&summary);
        assert!(!display.can_flash);
        assert!((display.fraction - 1.0).abs() < f64::EPSILON);
        let warn = display.warning.expect("over-budget warning");
        assert!(warn.contains("4.0 KiB"), "warning: {warn}");
        assert!(warn.contains("4,096 B"), "warning: {warn}");
        assert!(warn.contains("Huge GIF"), "warning should name largest enabled slot: {warn}");
        assert!(!warn.contains("Disabled Giant"), "warning should ignore disabled slots: {warn}");
    }

    #[test]
    fn budget_display_too_many_slots_disables_flash() {
        let summary = sample_budget(10_000, MAX_DISPLAY_SLOTS + 2, vec![]);
        let display = BudgetDisplay::from_summary(&summary);
        assert!(!display.can_flash);
        let warn = display.warning.expect("slot-count warning");
        assert!(warn.contains("257 / 255"), "warning: {warn}");
    }

    #[test]
    fn preview_animation_decodes_rgb565_rgb888_and_mono_with_frame_order_and_delays() {
        // Mono slot with 2 unique frames, 3-step frame_order [0, 1, 0], per-step delays [50, 120, 80]
        let mut mono_data = vec![0u8; 48];
        mono_data[0] = 0x01; // frame 0: (row 0, col 0) lit
        mono_data[24] = 0x02; // frame 1: (row 0, col 1) lit
        let mono_slot = DisplaySlot {
            encoding: SlotEncoding::Mono,
            flags: 0,
            frame_count: 2,
            default_delay_ms: 100,
            frame_data: mono_data,
            frame_order: vec![0, 1, 0],
            delays_ms: vec![50, 120, 80],
        };
        let mut anim = PreviewAnimation::from_slot(&mono_slot);
        assert_eq!(anim.len(), 3);
        assert!(anim.is_animated());
        assert_eq!(anim.current_delay_ms(), 50);
        assert_eq!(anim.current_frame().unwrap().pixels[0][0], MONO_TINT);
        assert_eq!(anim.current_frame().unwrap().pixels[0][1], [0, 0, 0]);

        assert_eq!(anim.advance(), 1);
        assert_eq!(anim.current_delay_ms(), 120);
        assert_eq!(anim.current_frame().unwrap().pixels[0][0], [0, 0, 0]);
        assert_eq!(anim.current_frame().unwrap().pixels[0][1], MONO_TINT);

        assert_eq!(anim.advance(), 2);
        assert_eq!(anim.current_delay_ms(), 80);
        assert_eq!(anim.advance(), 0); // wraps cleanly

        // RGB888 static slot: pixel (0, 0) = [0x12, 0x34, 0x56]
        let mut rgb888_data = vec![0u8; 576];
        rgb888_data[0] = 0x12;
        rgb888_data[1] = 0x34;
        rgb888_data[2] = 0x56;
        let rgb888_slot = DisplaySlot {
            encoding: SlotEncoding::Rgb888,
            flags: 0,
            frame_count: 1,
            default_delay_ms: 0,
            frame_data: rgb888_data,
            frame_order: vec![],
            delays_ms: vec![],
        };
        let static_anim = PreviewAnimation::from_slot(&rgb888_slot);
        assert!(!static_anim.is_animated());
        assert_eq!(static_anim.current_delay_ms(), 0);
        assert_eq!(static_anim.current_frame().unwrap().pixels[0][0], [0x12, 0x34, 0x56]);

        // RGB565 slot: pure red (0xF800 LE -> [0x00, 0xF8])
        let mut rgb565_data = vec![0u8; 384];
        rgb565_data[0] = 0x00;
        rgb565_data[1] = 0xF8;
        let rgb565_slot = DisplaySlot {
            encoding: SlotEncoding::Rgb565,
            flags: 0,
            frame_count: 1,
            default_delay_ms: 0,
            frame_data: rgb565_data,
            frame_order: vec![],
            delays_ms: vec![],
        };
        let rgb565_anim = PreviewAnimation::from_slot(&rgb565_slot);
        assert_eq!(rgb565_anim.current_frame().unwrap().pixels[0][0], [0xF8, 0x00, 0x00]);
    }

    #[test]
    fn preview_animation_clamps_tiny_or_zero_delays_for_multi_frame_slots() {
        let slot = DisplaySlot {
            encoding: SlotEncoding::Mono,
            flags: FLAG_MONO_GRADIENT,
            frame_count: 2,
            default_delay_ms: 0,
            frame_data: vec![0xFF; 48],
            frame_order: vec![],
            delays_ms: vec![5, 0],
        };
        let mut anim = PreviewAnimation::from_slot(&slot);
        assert_eq!(anim.current_delay_ms(), MIN_PREVIEW_DELAY_MS);
        anim.advance();
        assert_eq!(anim.current_delay_ms(), u64::from(DEFAULT_ANIMATION_DELAY_MS));
    }

    #[test]
    fn format_plan_is_concise_and_keeps_actionable_warnings() {
        let summary = format_plan(Some((Path::new("/tmp/bak.bin"), "0123456789abcdef")), false, Some(36_314), true);
        assert!(summary.contains("Backup saved: /tmp/bak.bin"), "summary:\n{summary}");
        assert!(summary.contains("35.5 / 468 KiB"), "summary:\n{summary}");
        assert!(summary.contains("Asset Partition"), "summary:\n{summary}");
        assert!(summary.contains("overwrites the Asset Partition"), "summary:\n{summary}");
        assert!(!summary.contains("bank A"), "summary:\n{summary}");
        assert!(!summary.contains("run(s)"), "summary:\n{summary}");

        let no_bak = format_plan(None, false, None, false);
        assert!(!no_bak.contains("Backup: skipped"), "summary:\n{no_bak}");
        assert!(no_bak.starts_with("Before writing:"), "summary:\n{no_bak}");
    }

    #[test]
    fn import_options_round_trip_control_indices() {
        let opts = import_options_from_controls(1, 1, 1, 24.0, true);
        assert_eq!(opts.scale_mode, ScaleMode::CenterCrop);
        assert_eq!(opts.filter, DownscaleFilter::Nearest);
        assert_eq!(opts.encoding, SlotEncoding::Rgb888);
        assert_eq!(opts.max_frames, Some(24));
        assert!(opts.reactive_speed);

        assert_eq!(scale_mode_to_index(opts.scale_mode), 1);
        assert_eq!(filter_to_index(opts.filter), 1);
        assert_eq!(encoding_to_index(opts.encoding), 1);
        assert!((max_frames_to_spin(opts.max_frames) - 24.0).abs() < f64::EPSILON);
        assert_eq!(spin_to_max_frames(0.0), None);
    }

    #[test]
    fn app_state_round_trips_separate_folders_and_handles_missing_or_corrupt_files() {
        let dir = std::env::temp_dir().join(format!("ctrl87-appstate-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let state_path = dir.join("state.json");

        // Missing file returns default empty state.
        let empty = AppState::load(&state_path);
        assert_eq!(empty, AppState::default());

        // Corrupt JSON also falls back cleanly to default.
        std::fs::create_dir_all(&dir).expect("mkdir");
        std::fs::write(&state_path, "{not valid json").expect("write corrupt");
        assert_eq!(AppState::load(&state_path), AppState::default());

        // Recording library, media, and wallpaper folders keeps them strictly independent.
        let lib_dir = dir.join("my-library");
        let media_dir = dir.join("gifs");
        let wall_dir = dir.join("wallpapers");
        std::fs::create_dir_all(&lib_dir).expect("mkdir lib");
        std::fs::create_dir_all(&media_dir).expect("mkdir media");
        std::fs::create_dir_all(&wall_dir).expect("mkdir wall");

        let mut st = AppState::default();
        st.set_library_dir(&lib_dir);
        st.record_media_file(&media_dir.join("rain.gif"));
        st.record_wallpaper_file(&wall_dir.join("bg.png"));
        st.save(&state_path).expect("save state");

        let reloaded = AppState::load(&state_path);
        assert_eq!(reloaded.library_dir.as_deref(), Some(lib_dir.as_path()));
        assert_eq!(reloaded.media_dir.as_deref(), Some(media_dir.as_path()));
        assert_eq!(reloaded.wallpaper_dir.as_deref(), Some(wall_dir.as_path()));

        // Flatpak single-file doc-portal parent (/run/user/1000/doc/abc12345) must not overwrite a real folder.
        let mut portal_st = reloaded.clone();
        portal_st.record_wallpaper_file(Path::new("/run/user/1000/doc/deadbeef/shot.png"));
        assert_eq!(portal_st.wallpaper_dir.as_deref(), Some(wall_dir.as_path()));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn wallpaper_initial_folder_prefers_saved_then_system_then_user_wallpapers_then_pictures() {
        let dir = std::env::temp_dir().join(format!("ctrl87-walldir-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let sys_bg = dir.join("sys-backgrounds");
        let pics = dir.join("Pictures");
        let pics_walls = pics.join("Wallpapers");
        let user_bg = dir.join("user-backgrounds");
        let saved = dir.join("CustomWalls");
        std::fs::create_dir_all(&pics).expect("mkdir pics");

        let st = AppState::default();
        // Only Pictures exists -> falls back to Pictures.
        assert_eq!(st.wallpaper_initial_folder(&[sys_bg.as_path()], Some(&pics), Some(&user_bg)), Some(pics.clone()));

        // User backgrounds (~/.local/share/backgrounds) beats plain Pictures.
        std::fs::create_dir_all(&user_bg).expect("mkdir user_bg");
        assert_eq!(
            st.wallpaper_initial_folder(&[sys_bg.as_path()], Some(&pics), Some(&user_bg)),
            Some(user_bg.clone())
        );

        // Pictures/Wallpapers beats user backgrounds.
        std::fs::create_dir_all(&pics_walls).expect("mkdir pics_walls");
        assert_eq!(
            st.wallpaper_initial_folder(&[sys_bg.as_path()], Some(&pics), Some(&user_bg)),
            Some(pics_walls.clone())
        );

        // System wallpaper dir (/usr/share/backgrounds) beats user fallback dirs.
        std::fs::create_dir_all(&sys_bg).expect("mkdir sys_bg");
        assert_eq!(st.wallpaper_initial_folder(&[sys_bg.as_path()], Some(&pics), Some(&user_bg)), Some(sys_bg.clone()));

        // Once a custom wallpaper dir is saved and exists -> prefers saved dir over everything.
        std::fs::create_dir_all(&saved).expect("mkdir saved");
        let st_saved = AppState { wallpaper_dir: Some(saved.clone()), ..AppState::default() };
        assert_eq!(st_saved.wallpaper_initial_folder(&[sys_bg.as_path()], Some(&pics), Some(&user_bg)), Some(saved));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn speed_stepping_and_formatting_respect_bounds_and_decimals() {
        assert_eq!(step_speed_percent(100, 1), 110);
        assert_eq!(step_speed_percent(100, -1), 90);
        assert_eq!(step_speed_percent(400, 1), 400);
        assert_eq!(step_speed_percent(20, -1), 20);
        assert_eq!(format_speed_label(100), "Base speed × 1.0");
        assert_eq!(format_speed_label(120), "Base speed × 1.2");
        assert_eq!(format_speed_label(50), "Base speed × 0.5");
    }

    #[test]
    fn status_banner_display_maps_all_detection_states() {
        let hidden = StatusBannerDisplay::hidden();
        assert!(!hidden.revealed);
        assert_eq!(hidden.action, BannerAction::None);

        let ctrl87 = StatusBannerDisplay::from_detection(&Ok(DeviceState::Ctrl87 { version: Some("M4 0.14".into()) }));
        assert!(!ctrl87.revealed);

        let not_found = StatusBannerDisplay::from_detection(&Ok(DeviceState::NotFound));
        assert!(not_found.revealed);
        assert_eq!(not_found.action, BannerAction::Retry);
        assert!(not_found.title.contains("No CTRL87"));

        let vendor = StatusBannerDisplay::from_detection(&Ok(DeviceState::Vendor { version: "1.13".into() }));
        assert!(vendor.revealed);
        assert_eq!(vendor.action, BannerAction::None);
        assert!(vendor.title.contains("1.13"));

        let loader = StatusBannerDisplay::from_detection(&Ok(DeviceState::InLoader));
        assert!(loader.revealed);
        assert_eq!(loader.action, BannerAction::LeaveLoader);

        let perm = StatusBannerDisplay::from_detection(&Err(Error::UsbPermission("a700:0002".into())));
        assert!(perm.revealed);
        assert_eq!(perm.action, BannerAction::CopyUdevCommand);

        let other_err = StatusBannerDisplay::from_detection(&Err(Error::SeveralDevices));
        assert!(other_err.revealed);
        assert_eq!(other_err.action, BannerAction::Retry);
    }

    #[test]
    fn config_view_state_from_detection_covers_all_device_states() {
        assert_eq!(
            ConfigViewState::from_detection(&Ok(DeviceState::Ctrl87 { version: Some("M4 0.56".into()) })),
            ConfigViewState::Loading
        );

        for (res, expected_substr) in [
            (Ok(DeviceState::NotFound), "Connect a keyboard"),
            (Ok(DeviceState::Vendor { version: "1.13".into() }), "vendor firmware"),
            (Ok(DeviceState::InLoader), "ROM loader"),
            (Err(Error::UsbPermission("1209:0001".into())), "udev rules"),
            (Err(Error::SeveralDevices), "Unable to detect keyboard"),
        ] {
            match ConfigViewState::from_detection(&res) {
                ConfigViewState::Unavailable { reason } => {
                    assert!(reason.contains(expected_substr), "expected {expected_substr:?} in {reason:?}");
                }
                other => panic!("expected Unavailable, got {other:?}"),
            }
        }
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn config_controls_grey_out_when_unavailable_loading_applying_or_busy() {
        let rem = ConfigRememberedValues::default();
        let ready_both = ConfigViewState::Ready {
            config: KeyboardConfig {
                display_key_labels: Some(true),
                deep_sleep: Some(DeepSleep::AfterSeconds(300)),
                ..KeyboardConfig::default()
            },
            applying: false,
        };

        // Unavailable: all editable controls greyed out.
        let unavail = ConfigControlsState::from_state(
            &ConfigViewState::Unavailable { reason: "disconnected".into() },
            rem,
            false,
        );
        assert!(!unavail.display_labels_sensitive);
        assert!(!unavail.deep_sleep_switch_sensitive);
        assert!(!unavail.deep_sleep_timeout_sensitive);
        assert!(!unavail.per_key_sensitive);
        assert!(!unavail.keymap_reset_sensitive);

        // Loading: everything greyed out.
        let loading = ConfigControlsState::from_state(&ConfigViewState::Loading, rem, false);
        assert!(!loading.display_labels_sensitive);
        assert!(!loading.deep_sleep_switch_sensitive);
        assert!(!loading.deep_sleep_timeout_sensitive);

        // Applying: everything greyed out.
        let applying = ConfigControlsState::from_state(
            &ConfigViewState::Ready {
                config: KeyboardConfig {
                    display_key_labels: Some(true),
                    deep_sleep: Some(DeepSleep::AfterSeconds(300)),
                    ..KeyboardConfig::default()
                },
                applying: true,
            },
            rem,
            false,
        );
        assert!(!applying.display_labels_sensitive);
        assert!(!applying.deep_sleep_switch_sensitive);
        assert!(!applying.deep_sleep_timeout_sensitive);

        // Global busy while Ready: everything greyed out.
        let busy = ConfigControlsState::from_state(&ready_both, rem, true);
        assert!(!busy.display_labels_sensitive);
        assert!(!busy.deep_sleep_switch_sensitive);
        assert!(!busy.deep_sleep_timeout_sensitive);

        // Ready with both settings known and deep sleep enabled.
        let live = ConfigControlsState::from_state(&ready_both, rem, false);
        assert!(live.display_labels_sensitive);
        assert!(live.display_labels_active);
        assert!(live.deep_sleep_switch_sensitive);
        assert!(live.deep_sleep_switch_active);
        assert!(live.deep_sleep_timeout_sensitive);
        assert_eq!(live.deep_sleep_timeout_secs, 300);

        // Ready with deep sleep Off: switch enabled & off, timeout spin disabled, preserves remembered secs.
        let rem_420 = ConfigRememberedValues { deep_sleep_secs: 420, ..rem };
        let sleep_off = ConfigControlsState::from_state(
            &ConfigViewState::Ready {
                config: KeyboardConfig {
                    display_key_labels: Some(false),
                    deep_sleep: Some(DeepSleep::Off),
                    ..KeyboardConfig::default()
                },
                applying: false,
            },
            rem_420,
            false,
        );
        assert!(sleep_off.display_labels_sensitive);
        assert!(!sleep_off.display_labels_active);
        assert!(sleep_off.deep_sleep_switch_sensitive);
        assert!(!sleep_off.deep_sleep_switch_active);
        assert!(!sleep_off.deep_sleep_timeout_sensitive);
        assert_eq!(sleep_off.deep_sleep_timeout_secs, 420);

        // Ready with missing options: only known option is enabled and unsupported option explains why.
        let partial = ConfigControlsState::from_state(
            &ConfigViewState::Ready {
                config: KeyboardConfig { display_key_labels: Some(true), ..KeyboardConfig::default() },
                applying: false,
            },
            rem,
            false,
        );
        assert!(partial.display_labels_sensitive);
        assert_eq!(partial.display_labels_subtitle, DISPLAY_LABELS_SUBTITLE);
        assert!(!partial.deep_sleep_switch_sensitive);
        assert_eq!(partial.deep_sleep_subtitle, UNSUPPORTED_FIRMWARE_SUBTITLE);
        assert!(!partial.deep_sleep_timeout_sensitive);

        let missing_display = ConfigControlsState::from_state(
            &ConfigViewState::Ready {
                config: KeyboardConfig { deep_sleep: Some(DeepSleep::Off), ..KeyboardConfig::default() },
                applying: false,
            },
            rem,
            false,
        );
        assert!(!missing_display.display_labels_sensitive);
        assert_eq!(missing_display.display_labels_subtitle, UNSUPPORTED_FIRMWARE_SUBTITLE);
        assert!(missing_display.deep_sleep_switch_sensitive);
        assert_eq!(missing_display.deep_sleep_subtitle, DEEP_SLEEP_SUBTITLE);
    }

    #[test]
    fn logo_mode_sensitivity_hides_inapplicable_controls() {
        use ctrl87_core::config::LogoMode;
        let rem = ConfigRememberedValues::default();
        let make = |mode, colour| {
            ConfigControlsState::from_state(
                &ConfigViewState::Ready {
                    config: KeyboardConfig {
                        logo: Some(ctrl87_core::config::LogoConfig { on: true, mode, level: 3, speed: 2, colour }),
                        ..KeyboardConfig::default()
                    },
                    applying: false,
                },
                rem,
                false,
            )
        };
        let static_fixed = make(LogoMode::Static, ZoneColour::Fixed(2));
        assert!(!static_fixed.logo_speed_sensitive);
        assert!(static_fixed.logo_rainbow_sensitive);
        assert!(static_fixed.logo_colour_sensitive);

        let wave_rainbow = make(LogoMode::Wave, ZoneColour::Rainbow);
        assert!(wave_rainbow.logo_speed_sensitive);
        assert!(wave_rainbow.logo_rainbow_sensitive);
        assert!(!wave_rainbow.logo_colour_sensitive);

        let match_esc = make(LogoMode::MatchEscKey, ZoneColour::Fixed(0));
        assert!(!match_esc.logo_speed_sensitive);
        assert!(!match_esc.logo_rainbow_sensitive);
        assert!(!match_esc.logo_colour_sensitive);
    }

    #[test]
    fn speed_and_wireless_combo_mappings_round_trip() {
        for fw in 0..=4 {
            assert_eq!(ui_speed_to_firmware(firmware_speed_to_ui(fw)), fw);
        }
        assert_eq!(firmware_speed_to_ui(4), 0); // Slowest
        assert_eq!(firmware_speed_to_ui(0), 4); // Fastest

        for out in [
            WirelessOutput::Usb,
            WirelessOutput::Radio24G,
            WirelessOutput::Ble(1),
            WirelessOutput::Ble(2),
            WirelessOutput::Ble(3),
        ] {
            assert_eq!(combo_to_wireless_output(wireless_output_to_combo(out)), out);
        }
    }

    #[test]
    fn battery_and_firmware_info_formatting() {
        let bat = BatteryDisplay::from_status(Some(BatteryStatus {
            millivolts: 4056,
            percent: 84,
            state: BatteryChargeState::Charging,
        }));
        assert_eq!(bat.icon_name, "battery-level-80-charging-symbolic");
        assert_eq!(bat.title, "Battery — 84%");
        assert_eq!(bat.subtitle, "4056 mV · Charging");

        let info = FirmwareInfo {
            version: "M4 0.58.0 (RMK 0.9 + BLE)".into(),
            stack_free: Some(15980),
            stack_total: Some(24576),
            diag: Some(ctrl87_core::config::DiagFeatures { crash: true, logs: true, console: false }),
            features: Some(ctrl87_core::config::FirmwareFeatures::ALL),
            usb_state: Some("Configured".into()),
            output: Some("USB".into()),
            radio_summary: Some("off".into()),
        };
        let disp = FirmwareInfoDisplay::from_info(&info);
        assert_eq!(disp.stack_text, "15,980 / 24,576 B");
        assert_eq!(disp.diag_flags, Some((true, true, false)));
    }

    #[test]
    fn per_key_editor_paint_eyedrop_hit_test_and_navigation() {
        let mut ed = PerKeyEditorState::new(PerKeyColors::default());
        assert!(!ed.is_dirty());
        ed.active_color = [0xFF, 0x80, 0x00];
        assert!(ed.paint(0));
        assert!(ed.is_dirty());
        assert_eq!(ed.current.keys[0], [0xFF, 0x80, 0x00]);
        assert!(!ed.paint(0)); // idempotent

        ed.active_color = [0x00, 0x00, 0xFF];
        assert_eq!(ed.eyedrop(0), Some([0xFF, 0x80, 0x00]));
        assert_eq!(ed.active_color, [0xFF, 0x80, 0x00]);

        // Hit-test Esc (0, 0) and Spacebar (6.0, 5.5)
        assert_eq!(PerKeyEditorState::hit_test(0.5, 0.5), Some(0));
        assert_eq!(PerKeyEditorState::hit_test(6.0, 5.5), Some(76));
        assert_eq!(PerKeyEditorState::hit_test(16.5, 2.75), None); // display window gap

        // Navigate from Esc (0) right -> F1 (1), down -> ` (16)
        assert_eq!(ed.navigate(NavDir::Right), 1);
        assert_eq!(ed.navigate(NavDir::Left), 0);
        assert_eq!(ed.navigate(NavDir::Down), 16);

        assert!(PerKeyEditorState::legend_should_be_dark([0xFF, 0xFF, 0xFF]));
        assert!(!PerKeyEditorState::legend_should_be_dark([0x00, 0x00, 0x00]));
    }
}
