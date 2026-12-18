//! Pure UI state, formatting, preview scheduling, and guided-setup state transitions.
//!
//! Kept free of GTK widget dependencies so every edge case can be unit-tested headlessly.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use ctrl87_core::Error;
use ctrl87_core::asset_library::{
    AssetLibrary, BackupAndExtractReport, BudgetSummary, ExtractionStatus, LibrarySource, MAX_SPEED_PERCENT,
    MIN_SPEED_PERCENT, SlotEntry, StockBackupInfo,
};
use ctrl87_core::asset_partition::{DisplaySlot, FLAG_MONO_GRADIENT, MAX_DISPLAY_SLOTS, MAX_SIZE, SlotEncoding};
use ctrl87_core::assets::display::{self, COLS, Frame, ROWS};
use ctrl87_core::assets::extractor::{ExtractorRegistry, SlotOrigin};
use ctrl87_core::assets::media::{DEFAULT_ANIMATION_DELAY_MS, DownscaleFilter, MediaImportOptions, ScaleMode};
use ctrl87_core::config::{DEEP_SLEEP_MAX_SECS, DEEP_SLEEP_MIN_SECS, DeepSleep, KeyboardConfig};
use ctrl87_core::device::DeviceState;
use ctrl87_core::flashmap;
use ctrl87_core::write::WritePlan;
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
            Ok(DeviceState::Ctrl87 { .. }) => Self::Loading,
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
pub const DEEP_SLEEP_SUBTITLE: &str = "Enter deep sleep after being idle on battery (RAM-only on current firmware; \
     resets to off after reboot)";
/// Subtitle shown on a live configuration row when the connected firmware does not report that setting.
pub const UNSUPPORTED_FIRMWARE_SUBTITLE: &str =
    "Not supported by the installed firmware (update Ctrl87 firmware to enable)";

/// Pure UI presentation for every control on the Configuration page.
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools)]
pub struct ConfigControlsState {
    /// Subtitle shown on the status row.
    pub status_subtitle: String,
    /// Symbolic icon name for the status row prefix.
    pub status_icon: &'static str,
    /// Optional libadwaita semantic CSS class (`"success"` or `"warning"`) for the status row icon.
    pub status_css_class: Option<&'static str>,
    /// Whether the Refresh button is sensitive.
    pub refresh_sensitive: bool,
    /// Whether the "Show Key Labels on Display" switch is sensitive.
    pub display_labels_sensitive: bool,
    /// Active state of the "Show Key Labels on Display" switch.
    pub display_labels_active: bool,
    /// Subtitle shown on the "Show Key Labels on Display" switch row.
    pub display_labels_subtitle: &'static str,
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
}

impl ConfigControlsState {
    /// Derives all widget sensitivity and value states from [`ConfigViewState`], `last_deep_sleep_secs`, and
    /// `global_busy`.
    #[must_use]
    pub fn from_state(state: &ConfigViewState, last_deep_sleep_secs: u16, global_busy: bool) -> Self {
        let clamped_last = last_deep_sleep_secs.clamp(DEEP_SLEEP_MIN_SECS, DEEP_SLEEP_MAX_SECS);
        match state {
            ConfigViewState::Unavailable { reason } => Self {
                status_subtitle: reason.clone(),
                status_icon: "dialog-warning-symbolic",
                status_css_class: Some("warning"),
                refresh_sensitive: !global_busy,
                display_labels_sensitive: false,
                display_labels_active: false,
                display_labels_subtitle: DISPLAY_LABELS_SUBTITLE,
                deep_sleep_switch_sensitive: false,
                deep_sleep_switch_active: false,
                deep_sleep_subtitle: DEEP_SLEEP_SUBTITLE,
                deep_sleep_timeout_sensitive: false,
                deep_sleep_timeout_secs: clamped_last,
            },
            ConfigViewState::Loading => Self {
                status_subtitle: String::from("Reading settings from keyboard…"),
                status_icon: "input-keyboard-symbolic",
                status_css_class: None,
                refresh_sensitive: false,
                display_labels_sensitive: false,
                display_labels_active: false,
                display_labels_subtitle: DISPLAY_LABELS_SUBTITLE,
                deep_sleep_switch_sensitive: false,
                deep_sleep_switch_active: false,
                deep_sleep_subtitle: DEEP_SLEEP_SUBTITLE,
                deep_sleep_timeout_sensitive: false,
                deep_sleep_timeout_secs: clamped_last,
            },
            ConfigViewState::Ready { config, applying } => {
                let editable = !*applying && !global_busy;
                let any_known = config.display_key_labels.is_some() || config.deep_sleep.is_some();
                let (status_subtitle, status_icon, status_css_class) = if *applying {
                    (String::from("Applying setting to keyboard…"), "input-keyboard-symbolic", None)
                } else if any_known {
                    (String::from("Connected — live settings loaded"), "object-select-symbolic", Some("success"))
                } else {
                    (
                        String::from("Connected — firmware did not report configurable settings"),
                        "dialog-warning-symbolic",
                        Some("warning"),
                    )
                };
                let deep_sleep_active = matches!(config.deep_sleep, Some(DeepSleep::AfterSeconds(_)));
                let deep_sleep_timeout_secs = match config.deep_sleep {
                    Some(DeepSleep::AfterSeconds(secs)) => secs.clamp(DEEP_SLEEP_MIN_SECS, DEEP_SLEEP_MAX_SECS),
                    _ => clamped_last,
                };
                let display_labels_subtitle = if config.display_key_labels.is_some() {
                    DISPLAY_LABELS_SUBTITLE
                } else {
                    UNSUPPORTED_FIRMWARE_SUBTITLE
                };
                let deep_sleep_subtitle =
                    if config.deep_sleep.is_some() { DEEP_SLEEP_SUBTITLE } else { UNSUPPORTED_FIRMWARE_SUBTITLE };
                Self {
                    status_subtitle,
                    status_icon,
                    status_css_class,
                    refresh_sensitive: editable,
                    display_labels_sensitive: editable && config.display_key_labels.is_some(),
                    display_labels_active: config.display_key_labels.unwrap_or(false),
                    display_labels_subtitle,
                    deep_sleep_switch_sensitive: editable && config.deep_sleep.is_some(),
                    deep_sleep_switch_active: deep_sleep_active,
                    deep_sleep_subtitle,
                    deep_sleep_timeout_sensitive: editable && deep_sleep_active,
                    deep_sleep_timeout_secs,
                }
            }
        }
    }
}

/// Visual tone for the keyboard connection status row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceStatusTone {
    /// Device detection is in progress.
    Checking,
    /// Keyboard is connected in normal firmware mode.
    Connected,
    /// Keyboard is connected in ROM loader mode (`a700:0002`).
    InLoader,
    /// No keyboard found or USB/detection error.
    Disconnected,
}

/// UI-ready presentation for the Keyboard tab's connection status row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceStatusDisplay {
    /// Subtitle text shown under "Connected Device".
    pub subtitle: String,
    /// Symbolic icon name for the row prefix.
    pub icon_name: &'static str,
    /// Visual tone controlling icon/row CSS classes.
    pub tone: DeviceStatusTone,
    /// Whether the contextual "Leave Loader" recovery button should be visible.
    pub show_leave_loader: bool,
}

impl DeviceStatusDisplay {
    /// Neutral "checking" state shown while detection is running.
    #[must_use]
    pub fn checking() -> Self {
        Self {
            subtitle: String::from("Checking…"),
            icon_name: "input-keyboard-symbolic",
            tone: DeviceStatusTone::Checking,
            show_leave_loader: false,
        }
    }

    /// Maps a `device::detect()` outcome to icon, subtitle, tone, and conditional recovery controls.
    #[must_use]
    pub fn from_detection(result: &Result<DeviceState, Error>) -> Self {
        match result {
            Ok(DeviceState::NotFound) => Self {
                subtitle: String::from("No CTRL87 keyboard connected"),
                icon_name: "dialog-warning-symbolic",
                tone: DeviceStatusTone::Disconnected,
                show_leave_loader: false,
            },
            Ok(dev @ (DeviceState::Vendor { .. } | DeviceState::Ctrl87 { .. })) => Self {
                subtitle: dev.to_string(),
                icon_name: "object-select-symbolic",
                tone: DeviceStatusTone::Connected,
                show_leave_loader: false,
            },
            Ok(DeviceState::InLoader) => Self {
                subtitle: String::from("In ROM loader mode (a700:0002)"),
                icon_name: "dialog-warning-symbolic",
                tone: DeviceStatusTone::InLoader,
                show_leave_loader: true,
            },
            Err(e) => Self {
                subtitle: format!("Error: {e}"),
                icon_name: "dialog-error-symbolic",
                tone: DeviceStatusTone::Disconnected,
                show_leave_loader: false,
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

/// State machine for the Guided First-Time Setup wizard.
#[derive(Debug, Clone)]
pub enum SetupState {
    /// Step 1: Choose **Stock Backup** path and **Asset Library** folder, then dump and extract.
    BackupAndExtract,
    /// Step 2 (only on unsupported stock firmware): Show non-blocking warning and offer a supported stock firmware file
    /// or custom-only fallback.
    UnsupportedStockFirmware {
        /// Saved untouched **Stock Backup** metadata.
        backup: StockBackupInfo,
        /// Target **Asset Library** directory.
        library_dir: PathBuf,
        /// Human-readable warning from the extractor registry.
        warning: String,
        /// Supported stock firmware versions (e.g. `["1.13"]`).
        supported_versions: Vec<String>,
    },
    /// Step 3: **Stock Backup** and **Asset Library** are ready; select RMK firmware and flash Bank A + Bank B.
    ReadyToFlash {
        /// Saved untouched **Stock Backup** metadata.
        backup: StockBackupInfo,
        /// Populated **Asset Library** directory.
        library_dir: PathBuf,
        /// Human-readable library summary.
        library_summary: String,
        /// Exact Bank B budget summary for the library.
        budget: BudgetSummary,
    },
    /// Step 4: Guided setup finished cleanly.
    Complete {
        /// Saved untouched **Stock Backup** metadata.
        backup: StockBackupInfo,
        /// Populated **Asset Library** directory.
        library_dir: PathBuf,
        /// Summary of the completed flash write.
        flash_summary: String,
    },
}

impl SetupState {
    /// Transitions from Step 1 after `backup_and_extract_from_device` completes.
    #[must_use]
    pub fn from_backup_report(report: BackupAndExtractReport, library_dir: PathBuf) -> Self {
        match (report.extraction, report.library) {
            (ExtractionStatus::Extracted { .. }, Some(lib)) => Self::ReadyToFlash {
                backup: report.backup,
                library_dir,
                library_summary: format_library_summary(&lib),
                budget: lib.budget(),
            },
            (ExtractionStatus::UnsupportedFirmware { warning, supported_versions }, _) => {
                Self::UnsupportedStockFirmware { backup: report.backup, library_dir, warning, supported_versions }
            }
            (ExtractionStatus::Extracted { .. }, None) => Self::UnsupportedStockFirmware {
                backup: report.backup,
                library_dir,
                warning: String::from("Automatic extraction did not produce an Asset Library."),
                supported_versions: ExtractorRegistry::builtin()
                    .supported_versions()
                    .into_iter()
                    .map(str::to_owned)
                    .collect(),
            },
        }
    }

    /// Transitions from [`SetupState::UnsupportedStockFirmware`] once an **Asset Library** has been populated (either
    /// from a user-supplied stock firmware file or initialized as custom-only).
    #[must_use]
    pub fn with_library(self, lib: &AssetLibrary) -> Self {
        match self {
            Self::UnsupportedStockFirmware { backup, library_dir, .. }
            | Self::ReadyToFlash { backup, library_dir, .. } => Self::ReadyToFlash {
                backup,
                library_dir,
                library_summary: format_library_summary(lib),
                budget: lib.budget(),
            },
            other => other,
        }
    }

    /// Transitions from [`SetupState::ReadyToFlash`] to [`SetupState::Complete`] after combined flashing succeeds.
    #[must_use]
    pub fn with_flash_complete(self, flash_summary: String) -> Self {
        match self {
            Self::ReadyToFlash { backup, library_dir, .. } => Self::Complete { backup, library_dir, flash_summary },
            other => other,
        }
    }

    /// Whether combined Bank A + Bank B flashing is permitted given whether a firmware source has been selected.
    #[must_use]
    pub const fn can_flash_combined(&self, has_firmware_selected: bool) -> bool {
        match self {
            Self::ReadyToFlash { budget, .. } => has_firmware_selected && budget.fits,
            Self::BackupAndExtract | Self::UnsupportedStockFirmware { .. } | Self::Complete { .. } => false,
        }
    }

    /// Stack page name matching the current wizard step.
    #[must_use]
    pub const fn page_name(&self) -> &'static str {
        match self {
            Self::BackupAndExtract => "step-backup",
            Self::UnsupportedStockFirmware { .. } => "step-unsupported",
            Self::ReadyToFlash { .. } => "step-flash",
            Self::Complete { .. } => "step-done",
        }
    }
}

/// Computes a fresh timestamped pre-write backup path in the same directory as `stock_backup`, guaranteed never to
/// overwrite `stock_backup` or any existing file.
#[must_use]
pub fn pre_write_backup_path(stock_backup: &Path) -> PathBuf {
    let dir = stock_backup.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or_else(|| Path::new("."));
    let ts = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let mut candidate = dir.join(format!("ctrl87-prewrite-backup-{ts}.bin"));
    let mut suffix = 2u32;
    while candidate.exists() || candidate == stock_backup {
        candidate = dir.join(format!("ctrl87-prewrite-backup-{ts}-{suffix}.bin"));
        suffix += 1;
    }
    candidate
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

/// Returns `true` when running inside a Flatpak sandbox (`/.flatpak-info` is present).
///
/// Inside Flatpak without `--filesystem=home`, `$HOME` is an ephemeral tmpfs, so file/folder paths must be chosen
/// through the XDG portal instead of defaulting to `$HOME`.
#[must_use]
pub fn is_flatpak() -> bool {
    Path::new("/.flatpak-info").exists()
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
    plan: &WritePlan,
    boot_area_differs: bool,
    asset_pack_bytes: Option<usize>,
    vendor_overwrites_assets_warning: bool,
) -> String {
    let mut s = String::new();
    match backup {
        Some((backup_path, backup_sha)) => {
            let short_sha = if backup_sha.len() >= 12 { &backup_sha[..12] } else { backup_sha };
            let _ = writeln!(s, "Backup saved: {} (SHA-256 {short_sha}…)", backup_path.display());
        }
        None => {
            let _ = writeln!(s, "Backup: skipped (flash read for bootloader check and sector diffing)");
        }
    }

    if let Some(pack_len) = asset_pack_bytes {
        #[allow(clippy::cast_precision_loss)]
        let used_kib = pack_len as f64 / 1024.0;
        #[allow(clippy::cast_precision_loss)]
        let max_kib = MAX_SIZE as f64 / 1024.0;
        let _ = writeln!(
            s,
            "Asset Partition: {used_kib:.1} / {max_kib:.0} KiB ({} / {} B)",
            format_bytes_commas(pack_len),
            format_bytes_commas(MAX_SIZE),
        );
    }

    if vendor_overwrites_assets_warning {
        let _ = writeln!(
            s,
            "\nWarning: installing vendor firmware in Bank B overwrites any Bank B Asset Partition (0x78000–0xED000)."
        );
    }

    let _ = writeln!(s, "\nWill erase and program {:#x} bytes ({} run(s)):", plan.bytes(), plan.runs.len());
    for run in &plan.runs {
        let _ = writeln!(s, "  {:#08x}..{:#08x}  {}", run.start, run.end, flashmap::region_name(run.start));
    }
    if let Some(bank) = plan.boot.boots {
        let _ = writeln!(s, "\nAfterwards the keyboard will boot bank {bank:?}.");
    }
    if boot_area_differs {
        let _ = writeln!(s, "Note: the backup's boot area (0x0–0x2000) differs and will not be written.");
    }
    let _ = write!(
        s,
        "\nBefore writing: ensure the USB cable is seated firmly directly in the computer, the battery is charged, \
         and do not touch the keyboard until it restarts."
    );
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use ctrl87_core::asset_library::SlotBudget;
    use ctrl87_core::flashmap::{Bank, BootReport};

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
    fn setup_state_handles_non_113_warning_and_custom_only_fallback() {
        let backup =
            StockBackupInfo { path: PathBuf::from("/tmp/stock.bin"), size: 1024 * 1024, sha256: "a".repeat(64) };
        let report = BackupAndExtractReport {
            backup: backup.clone(),
            extraction: ExtractionStatus::UnsupportedFirmware {
                warning: "Unknown stock fw 1.15".into(),
                supported_versions: vec!["1.13".into()],
            },
            library: None,
        };

        let state = SetupState::from_backup_report(report, PathBuf::from("/tmp/lib"));
        assert_eq!(state.page_name(), "step-unsupported");
        assert!(!state.can_flash_combined(true));

        let temp_dir = std::env::temp_dir().join(format!("ctrl87-gtk-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&temp_dir);
        let lib = AssetLibrary::init_custom_only(&temp_dir).expect("init custom-only");

        let ready = state.with_library(&lib);
        assert_eq!(ready.page_name(), "step-flash");
        assert!(!ready.can_flash_combined(false));
        assert!(ready.can_flash_combined(true));

        let done = ready.with_flash_complete("Written and verified".into());
        assert_eq!(done.page_name(), "step-done");
        assert!(!done.can_flash_combined(true));

        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn setup_state_blocks_combined_flash_when_over_budget() {
        let state = SetupState::ReadyToFlash {
            backup: StockBackupInfo {
                path: PathBuf::from("/tmp/stock.bin"),
                size: 1024 * 1024,
                sha256: "b".repeat(64),
            },
            library_dir: PathBuf::from("/tmp/lib"),
            library_summary: "Custom".into(),
            budget: sample_budget(MAX_SIZE + 1, 1, vec![]),
        };
        assert!(!state.can_flash_combined(true));
    }

    #[test]
    fn format_plan_includes_budget_and_vendor_warning() {
        let plan = WritePlan {
            after: Vec::new(),
            runs: std::iter::once(0x78000..0x81000).collect(),
            boot: BootReport { banks: None, boots: Some(Bank::A) },
        };
        let summary =
            format_plan(Some((Path::new("/tmp/bak.bin"), "0123456789abcdef")), &plan, false, Some(36_314), true);
        assert!(summary.contains("35.5 / 468 KiB"), "summary:\n{summary}");
        assert!(summary.contains("Asset Partition"), "summary:\n{summary}");
        assert!(summary.contains("overwrites any Bank B Asset Partition"), "summary:\n{summary}");
        assert!(summary.contains("boot bank A"), "summary:\n{summary}");

        let no_bak = format_plan(None, &plan, false, None, false);
        assert!(no_bak.contains("Backup: skipped"), "summary:\n{no_bak}");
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
    fn pre_write_backup_path_stays_in_same_dir_and_never_collides_with_stock_backup() {
        let dir = std::env::temp_dir().join(format!("ctrl87-prewrite-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let stock = dir.join("ctrl87-stock-backup-123.bin");
        std::fs::write(&stock, b"stock").expect("write stock");

        let first = pre_write_backup_path(&stock);
        assert_eq!(first.parent(), Some(dir.as_path()));
        assert_ne!(first, stock);
        assert!(!first.exists());

        // If `first` already exists, a subsequent call chooses a non-colliding path.
        std::fs::write(&first, b"existing").expect("write first");
        let second = pre_write_backup_path(&stock);
        assert_eq!(second.parent(), Some(dir.as_path()));
        assert_ne!(second, stock);
        assert_ne!(second, first);
        assert!(!second.exists());

        let _ = std::fs::remove_dir_all(&dir);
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
    fn device_status_display_maps_all_detection_states() {
        let checking = DeviceStatusDisplay::checking();
        assert_eq!(checking.tone, DeviceStatusTone::Checking);
        assert!(!checking.show_leave_loader);

        let not_found = DeviceStatusDisplay::from_detection(&Ok(DeviceState::NotFound));
        assert_eq!(not_found.tone, DeviceStatusTone::Disconnected);
        assert!(!not_found.show_leave_loader);
        assert!(not_found.subtitle.contains("No CTRL87"));

        let vendor = DeviceStatusDisplay::from_detection(&Ok(DeviceState::Vendor { version: "1.13".into() }));
        assert_eq!(vendor.tone, DeviceStatusTone::Connected);
        assert!(!vendor.show_leave_loader);
        assert!(vendor.subtitle.contains("1.13"));

        let ctrl87 = DeviceStatusDisplay::from_detection(&Ok(DeviceState::Ctrl87 { version: Some("M4 0.14".into()) }));
        assert_eq!(ctrl87.tone, DeviceStatusTone::Connected);
        assert_eq!(ctrl87.icon_name, "object-select-symbolic");
        assert!(!ctrl87.show_leave_loader);
        assert!(ctrl87.subtitle.contains("M4 0.14"));

        let loader = DeviceStatusDisplay::from_detection(&Ok(DeviceState::InLoader));
        assert_eq!(loader.tone, DeviceStatusTone::InLoader);
        assert!(loader.show_leave_loader);

        let err = DeviceStatusDisplay::from_detection(&Err(Error::UsbPermission("a700:0002".into())));
        assert_eq!(err.tone, DeviceStatusTone::Disconnected);
        assert!(!err.show_leave_loader);
        assert!(err.subtitle.starts_with("Error:"));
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
    fn config_controls_grey_out_when_unavailable_loading_applying_or_busy() {
        let ready_both = ConfigViewState::Ready {
            config: KeyboardConfig { display_key_labels: Some(true), deep_sleep: Some(DeepSleep::AfterSeconds(300)) },
            applying: false,
        };

        // Unavailable: all editable controls greyed out, refresh enabled unless global_busy.
        let unavail = ConfigControlsState::from_state(
            &ConfigViewState::Unavailable { reason: "disconnected".into() },
            600,
            false,
        );
        assert!(!unavail.display_labels_sensitive);
        assert!(!unavail.deep_sleep_switch_sensitive);
        assert!(!unavail.deep_sleep_timeout_sensitive);
        assert!(unavail.refresh_sensitive);

        let unavail_busy =
            ConfigControlsState::from_state(&ConfigViewState::Unavailable { reason: "disconnected".into() }, 600, true);
        assert!(!unavail_busy.refresh_sensitive);

        // Loading: everything greyed out including refresh.
        let loading = ConfigControlsState::from_state(&ConfigViewState::Loading, 600, false);
        assert!(!loading.refresh_sensitive);
        assert!(!loading.display_labels_sensitive);
        assert!(!loading.deep_sleep_switch_sensitive);
        assert!(!loading.deep_sleep_timeout_sensitive);

        // Applying: everything greyed out.
        let applying = ConfigControlsState::from_state(
            &ConfigViewState::Ready {
                config: KeyboardConfig {
                    display_key_labels: Some(true),
                    deep_sleep: Some(DeepSleep::AfterSeconds(300)),
                },
                applying: true,
            },
            600,
            false,
        );
        assert!(!applying.refresh_sensitive);
        assert!(!applying.display_labels_sensitive);
        assert!(!applying.deep_sleep_switch_sensitive);
        assert!(!applying.deep_sleep_timeout_sensitive);

        // Global busy while Ready: everything greyed out.
        let busy = ConfigControlsState::from_state(&ready_both, 600, true);
        assert!(!busy.refresh_sensitive);
        assert!(!busy.display_labels_sensitive);
        assert!(!busy.deep_sleep_switch_sensitive);
        assert!(!busy.deep_sleep_timeout_sensitive);

        // Ready with both settings known and deep sleep enabled.
        let live = ConfigControlsState::from_state(&ready_both, 600, false);
        assert!(live.refresh_sensitive);
        assert!(live.display_labels_sensitive);
        assert!(live.display_labels_active);
        assert!(live.deep_sleep_switch_sensitive);
        assert!(live.deep_sleep_switch_active);
        assert!(live.deep_sleep_timeout_sensitive);
        assert_eq!(live.deep_sleep_timeout_secs, 300);

        // Ready with deep sleep Off: switch enabled & off, timeout spin disabled, preserves last_deep_sleep_secs.
        let sleep_off = ConfigControlsState::from_state(
            &ConfigViewState::Ready {
                config: KeyboardConfig { display_key_labels: Some(false), deep_sleep: Some(DeepSleep::Off) },
                applying: false,
            },
            420,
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
                config: KeyboardConfig { display_key_labels: Some(true), deep_sleep: None },
                applying: false,
            },
            600,
            false,
        );
        assert_eq!(partial.status_icon, "object-select-symbolic");
        assert_eq!(partial.status_css_class, Some("success"));
        assert!(partial.display_labels_sensitive);
        assert_eq!(partial.display_labels_subtitle, DISPLAY_LABELS_SUBTITLE);
        assert!(!partial.deep_sleep_switch_sensitive);
        assert_eq!(partial.deep_sleep_subtitle, UNSUPPORTED_FIRMWARE_SUBTITLE);
        assert!(!partial.deep_sleep_timeout_sensitive);

        let missing_display = ConfigControlsState::from_state(
            &ConfigViewState::Ready {
                config: KeyboardConfig { display_key_labels: None, deep_sleep: Some(DeepSleep::Off) },
                applying: false,
            },
            600,
            false,
        );
        assert!(!missing_display.display_labels_sensitive);
        assert_eq!(missing_display.display_labels_subtitle, UNSUPPORTED_FIRMWARE_SUBTITLE);
        assert!(missing_display.deep_sleep_switch_sensitive);
        assert_eq!(missing_display.deep_sleep_subtitle, DEEP_SLEEP_SUBTITLE);
    }
}
