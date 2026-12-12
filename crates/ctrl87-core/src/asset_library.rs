//! Portable local **Asset Library** directory, manifest, and **Stock Backup** workflow.
//!
//! An **Asset Library** is a self-contained directory on the user's computer:
//!
//! ```text
//! <library_dir>/
//!   manifest.json
//!   lighting_tables.bin          (optional, 1,756 B)
//!   key_labels.bin               (optional, 2,304 B)
//!   slots/
//!     stock-eyes.bin
//!     stock-dino.bin
//!     stock-rain.bin
//!     legacy-custom-picture.bin  (optional, from 0xFC000)
//!     legacy-custom-gif.bin      (optional, from 0xFD000)
//! ```
//!
//! All paths recorded in `manifest.json` are relative to `<library_dir>/`, so the directory can be moved or archived
//! freely. The **Stock Backup** (1 MiB flash dump) is stored separately and never modified.

use std::collections::{HashMap, HashSet};
use std::fs::OpenOptions;
use std::io::{ErrorKind, Write};
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::api::{CancelToken, Progress, Transport};
use crate::asset_partition::{
    AssetPartition, DisplaySlot, FLAG_REACTIVE_SPEED, HEADER_LEN, KEY_LABELS_LEN, KeyLabelsData, LIGHTING_TABLES_LEN,
    LightingTablesData, MAX_DISPLAY_SLOTS, MAX_SIZE, SLOT_TABLE_HEADER_LEN, SlotEncoding, slot_packed_bytes,
};
use crate::assets::extractor::{ExtractedStockAssets, ExtractorRegistry, SlotOrigin};
use crate::assets::media::{MediaImportOptions, import_media};
use crate::assets::recolor::{ColorOverride, dominant_color_of_slot_data, recolor_slot_frame_data};
use crate::assets::write_file;
use crate::flashmap::FLASH_SIZE;
use crate::ops;
use crate::stage::sha256_hex;
use crate::{Error, Result};

/// Current `manifest.json` schema version.
pub const LIBRARY_FORMAT_VERSION: u32 = 1;
/// Manifest filename inside an **Asset Library** directory.
pub const MANIFEST_FILE: &str = "manifest.json";
/// Relative path for extracted **Lighting Tables** inside the library directory.
pub const LIGHTING_TABLES_FILE: &str = "lighting_tables.bin";
/// Relative path for extracted **Key Labels** inside the library directory.
pub const KEY_LABELS_FILE: &str = "key_labels.bin";
/// Subdirectory holding raw **Display Slot** frame binaries.
pub const SLOTS_DIR: &str = "slots";
/// Subdirectory holding preserved original custom media files so import options can be adjusted later.
pub const MEDIA_DIR: &str = "media";
/// Minimum supported animation playback speed override percentage (`20%` = `0.2×`).
pub const MIN_SPEED_PERCENT: u16 = 20;
/// Maximum supported animation playback speed override percentage (`400%` = `4.0×`).
pub const MAX_SPEED_PERCENT: u16 = 400;
/// Default animation playback speed percentage (`100%` = `1.0×`).
pub const DEFAULT_SPEED_PERCENT: u16 = 100;
/// Minimum per-frame delay in milliseconds produced by playback speed scaling.
pub const MIN_SCALED_DELAY_MS: u16 = 16;

/// Metadata for a saved, untouched 1 MiB **Stock Backup**.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StockBackupInfo {
    /// Path where the **Stock Backup** was written.
    pub path: PathBuf,
    /// Exact size in bytes (always `FLASH_SIZE`, 1 MiB).
    pub size: usize,
    /// Lowercase hex SHA-256 digest of the saved backup.
    pub sha256: String,
}

/// Provenance of an **Asset Library**.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum LibrarySource {
    /// Library initialized without stock vendor assets (custom **Display Slots** only).
    CustomOnly,
    /// Library populated from a supported stock vendor firmware image or **Stock Backup**.
    StockExtracted {
        /// Extractor profile identifier (e.g. `"fw-1.13"`).
        profile_id: String,
        /// Stock firmware version (e.g. `"1.13"`).
        firmware_version: String,
        /// `true` if extracted from a full 1 MiB **Stock Backup**, `false` if from a standalone update file.
        from_flash_dump: bool,
        /// SHA-256 digest of the **Stock Backup** (if extracted from one).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        stock_backup_sha256: Option<String>,
    },
}

/// Preserved source media and import settings for a `Custom` **Display Slot**.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CustomImportMetadata {
    /// Relative path to the preserved original media file inside the library (e.g. `"media/custom-wave.png"`).
    pub source_file: String,
    /// Import options used to produce the encoded slot frames.
    #[serde(flatten)]
    pub options: MediaImportOptions,
}

/// One **Display Slot** entry in `manifest.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SlotEntry {
    /// Unique slug identifier within this library (e.g. `"stock-eyes"`).
    pub id: String,
    /// Human-readable display name.
    pub name: String,
    /// Origin of this slot (`stock`, `legacy_custom`, or `custom`).
    pub origin: SlotOrigin,
    /// Whether this slot is included when packing an **Asset Partition**.
    pub enabled: bool,
    /// Pixel encoding (`Mono`, `Rgb565`, or `Rgb888`).
    pub encoding: SlotEncoding,
    /// Behaviour flags bitmask (`FLAG_MONO_GRADIENT`, `FLAG_REACTIVE_SPEED`).
    #[serde(default)]
    pub flags: u8,
    /// Number of unique stored frames (`>= 1`).
    pub frame_count: u16,
    /// Uniform delay in ms when `delays_ms` is empty (`0` for static pictures).
    #[serde(default)]
    pub default_delay_ms: u16,
    /// Optional playback frame-index sequence (empty = sequential `0..frame_count`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub frame_order: Vec<u16>,
    /// Optional per-step delays in ms (empty = uniform `default_delay_ms`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub delays_ms: Vec<u16>,
    /// Relative path to the raw pixel frames binary inside the library directory (e.g. `"slots/stock-eyes.bin"`).
    pub data_file: String,
    /// Preserved source media and import settings for `Custom` slots (absent for stock/legacy slots).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub import: Option<CustomImportMetadata>,
    /// Optional non-destructive colour theme override (`Rgb565` and `Rgb888` slots only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color_override: Option<ColorOverride>,
    /// Optional non-destructive playback speed override as a percentage of base speed (`100` = `1.0×`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speed_percent: Option<u16>,
}
impl SlotEntry {
    /// Exact packed byte cost of this slot when enabled (24 B descriptor + pixel frames + optional order/delay tables).
    #[must_use]
    pub fn packed_bytes(&self) -> usize {
        slot_packed_bytes(
            usize::from(self.frame_count) * self.encoding.frame_bytes(),
            self.frame_order.len(),
            self.delays_ms.len(),
        )
    }

    /// Returns `true` if this slot has more than one playback frame (i.e. is an animation).
    #[must_use]
    pub fn is_animated(&self) -> bool {
        self.frame_count > 1 || self.frame_order.len() > 1
    }

    /// Returns `true` if `FLAG_REACTIVE_SPEED` is enabled on this slot.
    #[must_use]
    pub const fn is_reactive_speed(&self) -> bool {
        self.flags & FLAG_REACTIVE_SPEED != 0
    }

    /// Effective playback speed percentage (`100` = `1.0×` when unset).
    #[must_use]
    pub const fn effective_speed_percent(&self) -> u16 {
        match self.speed_percent {
            Some(p) => p,
            None => DEFAULT_SPEED_PERCENT,
        }
    }
}

/// Per-slot frame count and byte cost within an **Asset Library**.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlotBudget {
    /// Slot identifier.
    pub id: String,
    /// Human-readable display name.
    pub name: String,
    /// Whether this slot is currently enabled for packing.
    pub enabled: bool,
    /// Pixel encoding (`Mono`, `Rgb565`, or `Rgb888`).
    pub encoding: SlotEncoding,
    /// Number of unique stored frames.
    pub frame_count: u16,
    /// Exact packed byte cost of this slot when enabled (descriptor + pixel frames + order/delay tables).
    pub packed_bytes: usize,
}

/// Exact Bank B **Asset Partition** budget summary for an **Asset Library**.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BudgetSummary {
    /// Fixed partition header size in bytes (64 B).
    pub header_bytes: usize,
    /// **Lighting Tables** section size in bytes (1,756 B if present, else 0).
    pub lighting_tables_bytes: usize,
    /// **Key Labels** section size in bytes (2,304 B if present, else 0).
    pub key_labels_bytes: usize,
    /// **Display Slots** table header size in bytes (4 B if any slot is enabled, else 0).
    pub slot_table_header_bytes: usize,
    /// Per-slot breakdown in manifest order (both enabled and disabled slots).
    pub slots: Vec<SlotBudget>,
    /// Number of enabled **Display Slots**.
    pub enabled_slot_count: usize,
    /// Total packed **Asset Partition** size in bytes (including header, optional sections, and enabled slots).
    pub total_bytes: usize,
    /// Maximum allowed **Asset Partition** size in bytes (`479,232` B = 468 KiB).
    pub max_bytes: usize,
    /// `true` if `total_bytes <= max_bytes` and `enabled_slot_count <= MAX_DISPLAY_SLOTS`.
    pub fits: bool,
}

/// Versioned `manifest.json` describing a local **Asset Library**.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LibraryManifest {
    /// Manifest format version (must be [`LIBRARY_FORMAT_VERSION`]).
    pub format_version: u32,
    /// Provenance of the library's stock assets (or custom-only).
    pub source: LibrarySource,
    /// Relative path to the 1,756-byte **Lighting Tables** binary, if present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lighting_tables: Option<String>,
    /// Relative path to the 2,304-byte **Key Labels** binary, if present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key_labels: Option<String>,
    /// Ordered list of **Display Slots** in the library.
    #[serde(default)]
    pub slots: Vec<SlotEntry>,
}

/// Outcome of attempting automatic stock asset extraction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExtractionStatus {
    /// A registered profile matched and populated the **Asset Library**.
    Extracted {
        /// Profile identifier that performed extraction (e.g. `"fw-1.13"`).
        profile_id: String,
        /// Stock firmware version (e.g. `"1.13"`).
        firmware_version: String,
        /// `true` if extracted from a full 1 MiB **Stock Backup**.
        from_flash_dump: bool,
        /// Total number of extracted **Display Slots**.
        slot_count: usize,
        /// `true` if a legacy custom picture was imported from `0xFC000`.
        has_legacy_custom_picture: bool,
        /// `true` if a legacy custom GIF was imported from `0xFD000`.
        has_legacy_custom_gif: bool,
    },
    /// No registered profile matched this stock dump or firmware file.
    UnsupportedFirmware {
        /// Clear user-facing warning explaining supported versions and next options.
        warning: String,
        /// List of currently supported stock firmware versions (e.g. `["1.13"]`).
        supported_versions: Vec<String>,
    },
}

/// Result of extracting stock assets into a new **Asset Library** directory.
#[derive(Debug, Clone)]
pub enum ExtractResult {
    /// Extraction succeeded and the **Asset Library** was written to disk.
    Extracted {
        /// The newly populated **Asset Library**.
        library: AssetLibrary,
        /// Summary of extracted assets.
        status: ExtractionStatus,
    },
    /// No registered profile matched; nothing was written to the library directory.
    Unsupported {
        /// Clear user-facing warning explaining supported versions and next options.
        warning: String,
        /// List of currently supported stock firmware versions.
        supported_versions: Vec<String>,
    },
}

/// Combined result of backing up a keyboard over [`Transport`] and attempting automatic stock asset extraction.
#[derive(Debug, Clone)]
pub struct BackupAndExtractReport {
    /// Metadata for the saved, untouched **Stock Backup**.
    pub backup: StockBackupInfo,
    /// Whether stock assets were automatically extracted or require user choice (1.13 file vs. custom-only).
    pub extraction: ExtractionStatus,
    /// Populated **Asset Library** when automatic extraction succeeded, or `None` for unsupported stock versions.
    pub library: Option<AssetLibrary>,
}

/// A portable local **Asset Library** backed by a directory and `manifest.json`.
#[derive(Debug, Clone)]
pub struct AssetLibrary {
    dir: PathBuf,
    manifest: LibraryManifest,
}

impl AssetLibrary {
    /// Initializes an empty custom-only **Asset Library** at `dir` (no stock **Lighting Tables**, **Key Labels**, or
    /// stock **Display Slots**).
    ///
    /// Refuses to overwrite an existing `manifest.json` so existing libraries and custom slots are never clobbered.
    pub fn init_custom_only(dir: &Path) -> Result<Self> {
        ensure_no_existing_library(dir)?;
        let slots_dir = dir.join(SLOTS_DIR);
        std::fs::create_dir_all(&slots_dir)
            .map_err(|source| Error::Io { context: format!("creating {}", slots_dir.display()), source })?;

        let manifest = LibraryManifest {
            format_version: LIBRARY_FORMAT_VERSION,
            source: LibrarySource::CustomOnly,
            lighting_tables: None,
            key_labels: None,
            slots: Vec::new(),
        };
        let lib = Self { dir: dir.to_path_buf(), manifest };
        lib.save_manifest()?;
        Ok(lib)
    }

    /// Creates and writes an **Asset Library** at `dir` from already-extracted stock assets.
    ///
    /// Refuses to overwrite an existing `manifest.json`; use [`Self::populate_from_stock_bytes`] on an opened library
    /// to refresh stock assets while preserving custom slots, slot order, and enabled state.
    pub fn from_extracted(
        dir: &Path,
        extracted: &ExtractedStockAssets,
        stock_backup_sha256: Option<String>,
    ) -> Result<Self> {
        ensure_no_existing_library(dir)?;
        let slots_dir = dir.join(SLOTS_DIR);
        std::fs::create_dir_all(&slots_dir)
            .map_err(|source| Error::Io { context: format!("creating {}", slots_dir.display()), source })?;

        write_file(&dir.join(LIGHTING_TABLES_FILE), &extracted.lighting_tables.to_bytes())?;
        write_file(&dir.join(KEY_LABELS_FILE), &extracted.key_labels.to_bytes())?;

        let mut slots = Vec::with_capacity(extracted.display_slots.len());
        for item in &extracted.display_slots {
            let rel = format!("{SLOTS_DIR}/{}.bin", item.id);
            let abs = resolve_relative_path(dir, &rel)?;
            write_file(&abs, &item.slot.frame_data)?;
            slots.push(SlotEntry {
                id: item.id.clone(),
                name: item.name.clone(),
                origin: item.origin,
                enabled: true,
                encoding: item.slot.encoding,
                flags: item.slot.flags,
                frame_count: item.slot.frame_count,
                default_delay_ms: item.slot.default_delay_ms,
                frame_order: item.slot.frame_order.clone(),
                delays_ms: item.slot.delays_ms.clone(),
                data_file: rel,
                import: None,
                color_override: None,
                speed_percent: None,
            });
        }

        let manifest = LibraryManifest {
            format_version: LIBRARY_FORMAT_VERSION,
            source: LibrarySource::StockExtracted {
                profile_id: extracted.profile_id.clone(),
                firmware_version: extracted.firmware_version.clone(),
                from_flash_dump: extracted.from_flash_dump,
                stock_backup_sha256,
            },
            lighting_tables: Some(LIGHTING_TABLES_FILE.into()),
            key_labels: Some(KEY_LABELS_FILE.into()),
            slots,
        };
        let lib = Self { dir: dir.to_path_buf(), manifest };
        lib.save_manifest()?;
        Ok(lib)
    }

    /// Dispatches stock extraction through `registry` and populates an **Asset Library** at `dir` if supported.
    ///
    /// If no profile recognizes `data`, returns [`ExtractResult::Unsupported`] with a clear warning without writing to
    /// `dir`.
    pub fn extract_from_bytes(
        dir: &Path,
        data: &[u8],
        registry: &ExtractorRegistry,
        stock_backup_sha256: Option<String>,
    ) -> Result<ExtractResult> {
        let Some(extracted) = registry.extract(data)? else {
            let (warning, supported_versions) = unsupported_warning(registry);
            return Ok(ExtractResult::Unsupported { warning, supported_versions });
        };

        let status = extracted_status(&extracted);
        let library = Self::from_extracted(dir, &extracted, stock_backup_sha256)?;
        Ok(ExtractResult::Extracted { library, status })
    }

    /// Reads a **Stock Backup** or standalone vendor firmware file at `source_path` (without modifying it) and extracts
    /// into an **Asset Library** at `dir` via `registry`.
    pub fn extract_from_file(dir: &Path, source_path: &Path, registry: &ExtractorRegistry) -> Result<ExtractResult> {
        let data = std::fs::read(source_path)
            .map_err(|source| Error::Io { context: format!("reading {}", source_path.display()), source })?;
        let backup_sha = if data.len() == FLASH_SIZE as usize { Some(sha256_hex(&data)) } else { None };
        Self::extract_from_bytes(dir, &data, registry, backup_sha)
    }

    /// Opens and validates an existing **Asset Library** from `dir`.
    pub fn open(dir: &Path) -> Result<Self> {
        let manifest_path = dir.join(MANIFEST_FILE);
        let raw = std::fs::read_to_string(&manifest_path)
            .map_err(|source| Error::Io { context: format!("reading {}", manifest_path.display()), source })?;
        let manifest: LibraryManifest = serde_json::from_str(&raw)
            .map_err(|e| Error::Asset(format!("parsing {}: {e}", manifest_path.display())))?;

        if manifest.format_version != LIBRARY_FORMAT_VERSION {
            return Err(Error::Asset(format!(
                "unsupported asset library format version {} (expected {LIBRARY_FORMAT_VERSION})",
                manifest.format_version
            )));
        }

        let lib = Self { dir: dir.to_path_buf(), manifest };
        lib.validate()?;
        Ok(lib)
    }

    /// Path to the **Asset Library** root directory.
    #[must_use]
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Parsed `manifest.json`.
    #[must_use]
    pub const fn manifest(&self) -> &LibraryManifest {
        &self.manifest
    }

    /// Mutable reference to the in-memory manifest (call [`Self::save_manifest`] to persist edits).
    pub const fn manifest_mut(&mut self) -> &mut LibraryManifest {
        &mut self.manifest
    }

    /// Persists `manifest.json` to disk.
    pub fn save_manifest(&self) -> Result<()> {
        let mut json = serde_json::to_string_pretty(&self.manifest)
            .map_err(|e| Error::Asset(format!("serializing manifest: {e}")))?;
        json.push('\n');
        write_file(&self.dir.join(MANIFEST_FILE), json.as_bytes())
    }

    /// Populates (or refreshes) stock **Lighting Tables**, **Key Labels**, and stock **Display Slots** from `data`
    /// into this library, preserving any existing `Custom` slots as well as the user's slot order and `enabled` state
    /// for already-present stock/legacy slot IDs.
    pub fn populate_from_stock_bytes(
        &mut self,
        data: &[u8],
        registry: &ExtractorRegistry,
        stock_backup_sha256: Option<String>,
    ) -> Result<ExtractionStatus> {
        let Some(extracted) = registry.extract(data)? else {
            let (warning, supported_versions) = unsupported_warning(registry);
            return Ok(ExtractionStatus::UnsupportedFirmware { warning, supported_versions });
        };

        let slots_dir = self.dir.join(SLOTS_DIR);
        std::fs::create_dir_all(&slots_dir)
            .map_err(|source| Error::Io { context: format!("creating {}", slots_dir.display()), source })?;

        write_file(&self.dir.join(LIGHTING_TABLES_FILE), &extracted.lighting_tables.to_bytes())?;
        write_file(&self.dir.join(KEY_LABELS_FILE), &extracted.key_labels.to_bytes())?;

        let mut extracted_order = Vec::with_capacity(extracted.display_slots.len());
        let mut extracted_by_id = HashMap::with_capacity(extracted.display_slots.len());
        for item in &extracted.display_slots {
            let rel = format!("{SLOTS_DIR}/{}.bin", item.id);
            let abs = resolve_relative_path(&self.dir, &rel)?;
            write_file(&abs, &item.slot.frame_data)?;
            extracted_order.push(item.id.clone());
            extracted_by_id.insert(
                item.id.clone(),
                SlotEntry {
                    id: item.id.clone(),
                    name: item.name.clone(),
                    origin: item.origin,
                    enabled: true,
                    encoding: item.slot.encoding,
                    flags: item.slot.flags,
                    frame_count: item.slot.frame_count,
                    default_delay_ms: item.slot.default_delay_ms,
                    frame_order: item.slot.frame_order.clone(),
                    delays_ms: item.slot.delays_ms.clone(),
                    data_file: rel,
                    import: None,
                    color_override: None,
                    speed_percent: None,
                },
            );
        }

        let mut slots = Vec::with_capacity(self.manifest.slots.len() + extracted_by_id.len());
        for existing in &self.manifest.slots {
            if existing.origin == SlotOrigin::Custom {
                slots.push(existing.clone());
            } else if let Some(mut refreshed) = extracted_by_id.remove(&existing.id) {
                refreshed.enabled = existing.enabled;
                refreshed.color_override = existing.color_override;
                refreshed.speed_percent = existing.speed_percent;
                slots.push(refreshed);
            }
        }
        for id in extracted_order {
            if let Some(new_slot) = extracted_by_id.remove(&id) {
                slots.push(new_slot);
            }
        }
        self.manifest.source = LibrarySource::StockExtracted {
            profile_id: extracted.profile_id.clone(),
            firmware_version: extracted.firmware_version.clone(),
            from_flash_dump: extracted.from_flash_dump,
            stock_backup_sha256,
        };
        self.manifest.lighting_tables = Some(LIGHTING_TABLES_FILE.into());
        self.manifest.key_labels = Some(KEY_LABELS_FILE.into());
        self.manifest.slots = slots;
        self.save_manifest()?;

        Ok(extracted_status(&extracted))
    }

    /// Reads a stock firmware file or **Stock Backup** at `source_path` (without modifying it) and populates this
    /// library's stock assets via `registry`.
    pub fn populate_from_stock_file(
        &mut self,
        source_path: &Path,
        registry: &ExtractorRegistry,
    ) -> Result<ExtractionStatus> {
        let data = std::fs::read(source_path)
            .map_err(|source| Error::Io { context: format!("reading {}", source_path.display()), source })?;
        let backup_sha = if data.len() == FLASH_SIZE as usize { Some(sha256_hex(&data)) } else { None };
        self.populate_from_stock_bytes(&data, registry, backup_sha)
    }

    /// Loads **Lighting Tables** from the library, if present.
    pub fn load_lighting_tables(&self) -> Result<Option<LightingTablesData>> {
        let Some(rel) = &self.manifest.lighting_tables else {
            return Ok(None);
        };
        let path = resolve_relative_path(&self.dir, rel)?;
        let bytes = std::fs::read(&path)
            .map_err(|source| Error::Io { context: format!("reading {}", path.display()), source })?;
        Ok(Some(LightingTablesData::from_bytes(&bytes)?))
    }

    /// Loads **Key Labels** from the library, if present.
    pub fn load_key_labels(&self) -> Result<Option<KeyLabelsData>> {
        let Some(rel) = &self.manifest.key_labels else {
            return Ok(None);
        };
        let path = resolve_relative_path(&self.dir, rel)?;
        let bytes = std::fs::read(&path)
            .map_err(|source| Error::Io { context: format!("reading {}", path.display()), source })?;
        Ok(Some(KeyLabelsData::from_bytes(&bytes)?))
    }

    /// Loads one **Display Slot**'s binary frames from disk, applying any configured [`ColorOverride`]
    /// and playback speed override non-destructively.
    pub fn load_slot(&self, entry: &SlotEntry) -> Result<DisplaySlot> {
        let path = resolve_relative_path(&self.dir, &entry.data_file)?;
        let raw = std::fs::read(&path)
            .map_err(|source| Error::Io { context: format!("reading {}", path.display()), source })?;
        let frame_data = match entry.color_override {
            Some(cfg) => recolor_slot_frame_data(entry.encoding, &raw, cfg),
            None => raw,
        };
        let (default_delay_ms, delays_ms) = match entry.speed_percent {
            Some(pct) if pct != DEFAULT_SPEED_PERCENT && entry.is_animated() => (
                scale_delay_ms(entry.default_delay_ms, pct),
                entry.delays_ms.iter().map(|&d| scale_delay_ms(d, pct)).collect(),
            ),
            _ => (entry.default_delay_ms, entry.delays_ms.clone()),
        };
        Ok(DisplaySlot {
            encoding: entry.encoding,
            flags: entry.flags,
            frame_count: entry.frame_count,
            default_delay_ms,
            frame_data,
            frame_order: entry.frame_order.clone(),
            delays_ms,
        })
    }

    /// Estimates the untouched default base colour `[R, G, B]` of a **Display Slot** from its original stored frames.
    #[must_use]
    pub fn slot_default_color(&self, entry: &SlotEntry) -> Option<[u8; 3]> {
        let path = resolve_relative_path(&self.dir, &entry.data_file).ok()?;
        let raw = std::fs::read(&path).ok()?;
        dominant_color_of_slot_data(entry.encoding, &raw)
    }

    /// Builds an in-memory [`AssetPartition`] containing this library's **Lighting Tables**, **Key Labels**, and all
    /// enabled **Display Slots** in manifest order.
    pub fn to_asset_partition(&self) -> Result<AssetPartition> {
        let lighting_tables = self.load_lighting_tables()?;
        let key_labels = self.load_key_labels()?;
        let mut display_slots = Vec::new();
        for entry in &self.manifest.slots {
            if !entry.enabled {
                continue;
            }
            let slot = self.load_slot(entry)?;
            slot.validate(display_slots.len())?;
            display_slots.push(slot);
        }
        Ok(AssetPartition { lighting_tables, key_labels, display_slots })
    }

    /// Packs this library's **Lighting Tables**, **Key Labels**, and enabled **Display Slots** into the binary
    /// Bank B **Asset Partition** (failing with [`crate::asset_partition::AssetPartitionError::TooLarge`] if it exceeds 468 KiB).
    pub fn pack_asset_partition(&self) -> Result<Vec<u8>> {
        let partition = self.to_asset_partition()?;
        Ok(partition.pack()?)
    }

    /// Computes the exact Bank B **Asset Partition** byte budget from the manifest without reading slot binaries.
    #[must_use]
    pub fn budget(&self) -> BudgetSummary {
        let header_bytes = HEADER_LEN;
        let lighting_tables_bytes = if self.manifest.lighting_tables.is_some() { LIGHTING_TABLES_LEN } else { 0 };
        let key_labels_bytes = if self.manifest.key_labels.is_some() { KEY_LABELS_LEN } else { 0 };

        let mut slots = Vec::with_capacity(self.manifest.slots.len());
        let mut enabled_slot_count = 0usize;
        let mut enabled_slots_bytes = 0usize;

        for entry in &self.manifest.slots {
            let packed_bytes = entry.packed_bytes();
            if entry.enabled {
                enabled_slot_count += 1;
                enabled_slots_bytes += packed_bytes;
            }
            slots.push(SlotBudget {
                id: entry.id.clone(),
                name: entry.name.clone(),
                enabled: entry.enabled,
                encoding: entry.encoding,
                frame_count: entry.frame_count,
                packed_bytes,
            });
        }

        let slot_table_header_bytes = if enabled_slot_count > 0 { SLOT_TABLE_HEADER_LEN } else { 0 };
        let total_bytes =
            header_bytes + lighting_tables_bytes + key_labels_bytes + slot_table_header_bytes + enabled_slots_bytes;
        let max_bytes = MAX_SIZE;
        let fits = total_bytes <= max_bytes && enabled_slot_count <= MAX_DISPLAY_SLOTS;

        BudgetSummary {
            header_bytes,
            lighting_tables_bytes,
            key_labels_bytes,
            slot_table_header_bytes,
            slots,
            enabled_slot_count,
            total_bytes,
            max_bytes,
            fits,
        }
    }

    /// Imports a custom media file (`PNG`, `GIF`, `APNG`, `JPEG`) at `path` into a new `Custom` **Display Slot**,
    /// preserving the original media file inside the library so import options can be tweaked later.
    pub fn import_media_file(
        &mut self,
        path: &Path,
        name: Option<&str>,
        options: MediaImportOptions,
    ) -> Result<SlotEntry> {
        let bytes = std::fs::read(path)
            .map_err(|source| Error::Io { context: format!("reading {}", path.display()), source })?;
        let derived_name =
            path.file_stem().and_then(|s| s.to_str()).filter(|s| !s.trim().is_empty()).unwrap_or("Custom Media");
        let display_name = name.filter(|s| !s.trim().is_empty()).unwrap_or(derived_name);
        self.import_media_bytes(&bytes, display_name, options)
    }

    /// Imports custom media bytes (`PNG`, `GIF`, `APNG`, `JPEG`) into a new `Custom` **Display Slot**,
    /// preserving the original bytes inside `media/` and writing encoded frames to `slots/`.
    pub fn import_media_bytes(&mut self, bytes: &[u8], name: &str, options: MediaImportOptions) -> Result<SlotEntry> {
        let imported = import_media(bytes, options)?;
        let id = self.generate_unique_slot_id(name);
        let clean_name = if name.trim().is_empty() { id.clone() } else { name.trim().to_owned() };

        let data_rel = format!("{SLOTS_DIR}/{id}.bin");
        let data_abs = resolve_relative_path(&self.dir, &data_rel)?;
        write_file(&data_abs, &imported.slot.frame_data)?;

        let source_rel = format!("{MEDIA_DIR}/{id}.{}", imported.format.extension());
        let source_abs = resolve_relative_path(&self.dir, &source_rel)?;
        write_file(&source_abs, bytes)?;

        let entry = SlotEntry {
            id,
            name: clean_name,
            origin: SlotOrigin::Custom,
            enabled: true,
            encoding: imported.slot.encoding,
            flags: imported.slot.flags,
            frame_count: imported.slot.frame_count,
            default_delay_ms: imported.slot.default_delay_ms,
            frame_order: imported.slot.frame_order,
            delays_ms: imported.slot.delays_ms,
            data_file: data_rel,
            import: Some(CustomImportMetadata { source_file: source_rel, options }),
            color_override: None,
            speed_percent: None,
        };

        self.manifest.slots.push(entry.clone());
        self.save_manifest()?;
        Ok(entry)
    }

    /// Re-encodes an existing `Custom` **Display Slot** from its preserved source media using updated `options`.
    pub fn update_slot_import_options(&mut self, id: &str, options: MediaImportOptions) -> Result<SlotEntry> {
        let idx = self.find_slot_index(id)?;
        let source_rel = self.manifest.slots[idx]
            .import
            .as_ref()
            .map(|m| m.source_file.clone())
            .ok_or_else(|| Error::Asset(format!("slot '{id}' has no preserved custom source media")))?;

        let source_abs = resolve_relative_path(&self.dir, &source_rel)?;
        let source_bytes = std::fs::read(&source_abs)
            .map_err(|source| Error::Io { context: format!("reading {}", source_abs.display()), source })?;
        let imported = import_media(&source_bytes, options)?;

        let data_abs = resolve_relative_path(&self.dir, &self.manifest.slots[idx].data_file)?;
        write_file(&data_abs, &imported.slot.frame_data)?;

        let entry = &mut self.manifest.slots[idx];
        entry.encoding = imported.slot.encoding;
        entry.flags = imported.slot.flags;
        entry.frame_count = imported.slot.frame_count;
        entry.default_delay_ms = imported.slot.default_delay_ms;
        entry.frame_order = imported.slot.frame_order;
        entry.delays_ms = imported.slot.delays_ms;
        if !entry.is_animated() {
            entry.speed_percent = None;
        }
        entry.import = Some(CustomImportMetadata { source_file: source_rel, options });
        let updated = entry.clone();

        self.save_manifest()?;
        Ok(updated)
    }

    /// Enables or disables a **Display Slot** by `id` and persists `manifest.json`.
    pub fn set_slot_enabled(&mut self, id: &str, enabled: bool) -> Result<()> {
        let idx = self.find_slot_index(id)?;
        self.manifest.slots[idx].enabled = enabled;
        self.save_manifest()
    }

    /// Enables or disables typing-reactive speed (`FLAG_REACTIVE_SPEED`) on an animated **Display Slot**
    /// and persists `manifest.json`.
    pub fn set_slot_reactive_speed(&mut self, id: &str, reactive_speed: bool) -> Result<SlotEntry> {
        let idx = self.find_slot_index(id)?;
        let entry = &mut self.manifest.slots[idx];
        if reactive_speed && !entry.is_animated() {
            return Err(Error::Asset(format!(
                "slot '{id}' is a static image; typing-reactive speed is only supported on animations"
            )));
        }
        if reactive_speed {
            entry.flags |= FLAG_REACTIVE_SPEED;
        } else {
            entry.flags &= !FLAG_REACTIVE_SPEED;
        }
        if let Some(meta) = &mut entry.import {
            meta.options.reactive_speed = reactive_speed;
        }
        let updated = entry.clone();
        self.save_manifest()?;
        Ok(updated)
    }

    /// Sets or clears the non-destructive playback speed override (`speed_percent`, where `100` = `1.0×`) on an
    /// animated **Display Slot** and persists `manifest.json`.
    pub fn set_slot_speed_percent(&mut self, id: &str, speed_percent: Option<u16>) -> Result<SlotEntry> {
        let idx = self.find_slot_index(id)?;
        let normalized = match speed_percent {
            None | Some(DEFAULT_SPEED_PERCENT) => None,
            Some(pct) => {
                if !(MIN_SPEED_PERCENT..=MAX_SPEED_PERCENT).contains(&pct) {
                    return Err(Error::Asset(format!(
                        "speed_percent {pct} out of supported range ({MIN_SPEED_PERCENT}..={MAX_SPEED_PERCENT})"
                    )));
                }
                if !self.manifest.slots[idx].is_animated() {
                    return Err(Error::Asset(format!(
                        "slot '{id}' is a static image; playback speed is only supported on animations"
                    )));
                }
                Some(pct)
            }
        };
        let entry = &mut self.manifest.slots[idx];
        entry.speed_percent = normalized;
        let updated = entry.clone();
        self.save_manifest()?;
        Ok(updated)
    }

    /// Sets or clears the non-destructive [`ColorOverride`] on a **Display Slot** and persists `manifest.json`.
    pub fn set_slot_color_override(&mut self, id: &str, color_override: Option<ColorOverride>) -> Result<SlotEntry> {
        let idx = self.find_slot_index(id)?;
        let entry = &mut self.manifest.slots[idx];
        if color_override.is_some() && entry.encoding == SlotEncoding::Mono {
            return Err(Error::Asset(format!(
                "slot '{id}' is monochrome (tinted live by keyboard display settings); colour override requires RGB565 or RGB888"
            )));
        }
        entry.color_override = color_override;
        let updated = entry.clone();
        self.save_manifest()?;
        Ok(updated)
    }

    /// Removes a **Display Slot** by `id`, deletes its binary frames (and preserved source media if custom),
    /// and persists `manifest.json`.
    pub fn remove_slot(&mut self, id: &str) -> Result<SlotEntry> {
        let idx = self.find_slot_index(id)?;
        let removed = self.manifest.slots.remove(idx);

        let data_abs = resolve_relative_path(&self.dir, &removed.data_file)?;
        remove_file_if_exists(&data_abs)?;
        if let Some(meta) = &removed.import {
            let source_abs = resolve_relative_path(&self.dir, &meta.source_file)?;
            remove_file_if_exists(&source_abs)?;
        }

        self.save_manifest()?;
        Ok(removed)
    }

    /// Moves a **Display Slot** with `id` to `to_index` in the manifest order and persists `manifest.json`.
    pub fn move_slot(&mut self, id: &str, to_index: usize) -> Result<()> {
        let from_index = self.find_slot_index(id)?;
        if to_index >= self.manifest.slots.len() {
            return Err(Error::Asset(format!(
                "target slot index {to_index} out of bounds (have {} slots)",
                self.manifest.slots.len()
            )));
        }
        let slot = self.manifest.slots.remove(from_index);
        self.manifest.slots.insert(to_index, slot);
        self.save_manifest()
    }

    /// Reorders all **Display Slots** to match `ordered_ids` (which must be an exact permutation of existing slot IDs)
    /// and persists `manifest.json`.
    pub fn reorder_slots<S: AsRef<str>>(&mut self, ordered_ids: &[S]) -> Result<()> {
        if ordered_ids.len() != self.manifest.slots.len() {
            return Err(Error::Asset(format!(
                "reorder_slots received {} IDs, expected {}",
                ordered_ids.len(),
                self.manifest.slots.len()
            )));
        }
        let mut by_id: HashMap<String, SlotEntry> =
            self.manifest.slots.iter().cloned().map(|s| (s.id.clone(), s)).collect();
        let mut reordered = Vec::with_capacity(ordered_ids.len());
        for id in ordered_ids {
            let id_str = id.as_ref();
            let Some(slot) = by_id.remove(id_str) else {
                return Err(Error::Asset(format!("unknown or duplicate slot id in reorder_slots: '{id_str}'")));
            };
            reordered.push(slot);
        }
        self.manifest.slots = reordered;
        self.save_manifest()
    }

    fn find_slot_index(&self, id: &str) -> Result<usize> {
        self.manifest
            .slots
            .iter()
            .position(|s| s.id == id)
            .ok_or_else(|| Error::Asset(format!("display slot '{id}' not found")))
    }

    fn generate_unique_slot_id(&self, name: &str) -> String {
        let mut slug = String::new();
        let mut prev_dash = false;
        for ch in name.chars() {
            if ch.is_ascii_alphanumeric() {
                slug.push(ch.to_ascii_lowercase());
                prev_dash = false;
            } else if !prev_dash && !slug.is_empty() {
                slug.push('-');
                prev_dash = true;
            }
        }
        let trimmed = slug.trim_end_matches('-');
        let base = if trimmed.is_empty() {
            "custom-media".to_owned()
        } else if trimmed.starts_with("custom-") {
            trimmed.to_owned()
        } else {
            format!("custom-{trimmed}")
        };

        if !self.manifest.slots.iter().any(|s| s.id == base) {
            return base;
        }
        for suffix in 2u32.. {
            let candidate = format!("{base}-{suffix}");
            if !self.manifest.slots.iter().any(|s| s.id == candidate) {
                return candidate;
            }
        }
        unreachable!("u32 suffix space cannot be exhausted by in-memory slots")
    }

    /// Validates all paths, file sizes, and slot descriptors referenced by the manifest.
    fn validate(&self) -> Result<()> {
        if let Some(rel) = &self.manifest.lighting_tables {
            let path = resolve_relative_path(&self.dir, rel)?;
            let meta = std::fs::metadata(&path)
                .map_err(|source| Error::Io { context: format!("stat {}", path.display()), source })?;
            if meta.len() != LIGHTING_TABLES_LEN as u64 {
                return Err(Error::Asset(format!("{rel} has length {}, expected {LIGHTING_TABLES_LEN}", meta.len())));
            }
        }
        if let Some(rel) = &self.manifest.key_labels {
            let path = resolve_relative_path(&self.dir, rel)?;
            let meta = std::fs::metadata(&path)
                .map_err(|source| Error::Io { context: format!("stat {}", path.display()), source })?;
            if meta.len() != KEY_LABELS_LEN as u64 {
                return Err(Error::Asset(format!("{rel} has length {}, expected {KEY_LABELS_LEN}", meta.len())));
            }
        }
        let mut seen_ids = HashSet::with_capacity(self.manifest.slots.len());
        for (index, entry) in self.manifest.slots.iter().enumerate() {
            if !seen_ids.insert(entry.id.as_str()) {
                return Err(Error::Asset(format!("duplicate display slot id '{}'", entry.id)));
            }
            if let Some(pct) = entry.speed_percent
                && !(MIN_SPEED_PERCENT..=MAX_SPEED_PERCENT).contains(&pct)
            {
                return Err(Error::Asset(format!(
                    "slot '{}' has invalid speed_percent {pct} (expected {MIN_SPEED_PERCENT}..={MAX_SPEED_PERCENT})",
                    entry.id
                )));
            }
            let slot = self.load_slot(entry)?;
            slot.validate(index)?;
            if let Some(meta) = &entry.import {
                let source_path = resolve_relative_path(&self.dir, &meta.source_file)?;
                std::fs::metadata(&source_path)
                    .map_err(|source| Error::Io { context: format!("stat {}", source_path.display()), source })?;
            }
        }
        Ok(())
    }
}

/// Saves an untouched 1 MiB **Stock Backup** to `path` and returns its size and SHA-256 digest.
///
/// Refuses to overwrite an existing file so an untouched factory **Stock Backup** cannot be
/// clobbered by a later dump.
pub fn save_stock_backup(path: &Path, flash_data: &[u8]) -> Result<StockBackupInfo> {
    if flash_data.len() != FLASH_SIZE as usize {
        return Err(Error::FlashSize { len: flash_data.len(), expected: FLASH_SIZE });
    }
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)
            .map_err(|source| Error::Io { context: format!("creating {}", parent.display()), source })?;
    }
    let mut file = match OpenOptions::new().write(true).create_new(true).open(path) {
        Ok(file) => file,
        Err(source) if source.kind() == ErrorKind::AlreadyExists => {
            return Err(Error::Io {
                context: format!("stock backup already exists at {} (refusing to overwrite)", path.display()),
                source,
            });
        }
        Err(source) => {
            return Err(Error::Io { context: format!("creating {}", path.display()), source });
        }
    };
    file.write_all(flash_data)
        .map_err(|source| Error::Io { context: format!("writing {}", path.display()), source })?;
    Ok(StockBackupInfo { path: path.to_path_buf(), size: flash_data.len(), sha256: sha256_hex(flash_data) })
}

/// Reads the keyboard's full 1 MiB flash twice (verifying both reads agree) and saves the untouched **Stock Backup**
/// to `backup_path`.
pub fn backup_from_device<T: Transport + ?Sized>(
    transport: &mut T,
    backup_path: &Path,
    progress: &mut dyn Progress,
    cancel: &CancelToken,
) -> Result<(Vec<u8>, StockBackupInfo)> {
    let flash = ops::full_dump(transport, progress, cancel)?;
    let info = save_stock_backup(backup_path, &flash)?;
    Ok((flash, info))
}

/// End-to-end backup and stock extraction:
///
/// 1. Reads the keyboard's full 1 MiB flash twice via [`ops::full_dump`].
/// 2. Saves the untouched **Stock Backup** to `backup_path`.
/// 3. Dispatches automatic extraction through `registry` into `library_dir`.
///
/// If the keyboard runs a non-1.13 stock firmware version, the **Stock Backup** still succeeds cleanly and
/// `report.extraction` is [`ExtractionStatus::UnsupportedFirmware`] so the caller can let the user supply a 1.13
/// firmware file or initialize a custom-only **Asset Library** via [`AssetLibrary::init_custom_only`].
pub fn backup_and_extract_from_device<T: Transport + ?Sized>(
    transport: &mut T,
    backup_path: &Path,
    library_dir: &Path,
    registry: &ExtractorRegistry,
    progress: &mut dyn Progress,
    cancel: &CancelToken,
) -> Result<BackupAndExtractReport> {
    let (flash, backup) = backup_from_device(transport, backup_path, progress, cancel)?;
    match AssetLibrary::extract_from_bytes(library_dir, &flash, registry, Some(backup.sha256.clone()))? {
        ExtractResult::Extracted { library, status } => {
            Ok(BackupAndExtractReport { backup, extraction: status, library: Some(library) })
        }
        ExtractResult::Unsupported { warning, supported_versions } => Ok(BackupAndExtractReport {
            backup,
            extraction: ExtractionStatus::UnsupportedFirmware { warning, supported_versions },
            library: None,
        }),
    }
}

fn extracted_status(extracted: &ExtractedStockAssets) -> ExtractionStatus {
    let has_legacy_custom_picture = extracted.display_slots.iter().any(|s| s.id == "legacy-custom-picture");
    let has_legacy_custom_gif = extracted.display_slots.iter().any(|s| s.id == "legacy-custom-gif");
    ExtractionStatus::Extracted {
        profile_id: extracted.profile_id.clone(),
        firmware_version: extracted.firmware_version.clone(),
        from_flash_dump: extracted.from_flash_dump,
        slot_count: extracted.display_slots.len(),
        has_legacy_custom_picture,
        has_legacy_custom_gif,
    }
}

fn unsupported_warning(registry: &ExtractorRegistry) -> (String, Vec<String>) {
    let versions: Vec<String> = registry.supported_versions().into_iter().map(str::to_owned).collect();
    let list = if versions.is_empty() { "none".to_owned() } else { versions.join(", ") };
    let warning = format!(
        "Automatic asset extraction currently supports stock firmware {list}; your Stock Backup was saved untouched. \
         You can supply a supported stock firmware file ({list}) or initialize a custom-only Asset Library."
    );
    (warning, versions)
}

fn ensure_no_existing_library(dir: &Path) -> Result<()> {
    let manifest_path = dir.join(MANIFEST_FILE);
    if manifest_path.exists() {
        return Err(Error::Asset(format!(
            "an Asset Library already exists at {} (refusing to overwrite {})",
            dir.display(),
            manifest_path.display()
        )));
    }
    Ok(())
}

fn resolve_relative_path(base: &Path, rel: &str) -> Result<PathBuf> {
    if rel.is_empty() {
        return Err(Error::Asset("manifest contains an empty relative path".into()));
    }
    let rel_path = Path::new(rel);
    let mut clean = PathBuf::new();
    for comp in rel_path.components() {
        match comp {
            Component::Normal(part) => clean.push(part),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(Error::Asset(format!("manifest path escapes library directory: {rel}")));
            }
        }
    }
    if clean.as_os_str().is_empty() {
        return Err(Error::Asset(format!("manifest path is invalid: {rel}")));
    }
    Ok(base.join(clean))
}

fn scale_delay_ms(delay_ms: u16, speed_percent: u16) -> u16 {
    if delay_ms == 0 || speed_percent == 0 {
        return delay_ms;
    }
    let scaled = (u64::from(delay_ms) * 100 + u64::from(speed_percent) / 2) / u64::from(speed_percent);
    let clamped = scaled.clamp(u64::from(MIN_SCALED_DELAY_MS), u64::from(u16::MAX));
    u16::try_from(clamped).expect("clamped to u16::MAX")
}

fn remove_file_if_exists(path: &Path) -> Result<()> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(()),
        Err(source) => Err(Error::Io { context: format!("removing {}", path.display()), source }),
    }
}
