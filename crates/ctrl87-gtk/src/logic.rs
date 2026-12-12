//! Pure UI state, formatting, preview scheduling, and guided-setup state transitions.
//!
//! Kept free of GTK widget dependencies so every edge case can be unit-tested headlessly.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use ctrl87_core::asset_library::{
    AssetLibrary, BackupAndExtractReport, BudgetSummary, ExtractionStatus, LibrarySource, SlotEntry, StockBackupInfo,
};
use ctrl87_core::asset_partition::{DisplaySlot, FLAG_MONO_GRADIENT, MAX_DISPLAY_SLOTS, MAX_SIZE, SlotEncoding};
use ctrl87_core::assets::display::{self, COLS, Frame, ROWS};
use ctrl87_core::assets::extractor::{ExtractorRegistry, SlotOrigin};
use ctrl87_core::assets::media::{DEFAULT_ANIMATION_DELAY_MS, DownscaleFilter, MediaImportOptions, ScaleMode};
use ctrl87_core::flashmap;
use ctrl87_core::write::WritePlan;

/// Minimum animation timer delay in milliseconds so 0 ms delays never spin the main loop.
pub const MIN_PREVIEW_DELAY_MS: u64 = 16;
/// Default tint colour for monochrome slots without `FLAG_MONO_GRADIENT`.
const MONO_TINT: [u8; 3] = [0x60, 0xE0, 0xFF];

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
}
