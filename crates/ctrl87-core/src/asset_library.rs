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

use std::fs::OpenOptions;
use std::io::{ErrorKind, Write};
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::api::{CancelToken, Progress, Transport};
use crate::asset_partition::{
    AssetPartition, DisplaySlot, KEY_LABELS_LEN, KeyLabelsData, LIGHTING_TABLES_LEN, LightingTablesData, SlotEncoding,
};
use crate::assets::extractor::{ExtractedStockAssets, ExtractorRegistry, SlotOrigin};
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
    pub fn init_custom_only(dir: &Path) -> Result<Self> {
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
    pub fn from_extracted(
        dir: &Path,
        extracted: &ExtractedStockAssets,
        stock_backup_sha256: Option<String>,
    ) -> Result<Self> {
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
    /// into this library, preserving any existing `Custom` slots.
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

        let custom_slots: Vec<SlotEntry> =
            self.manifest.slots.iter().filter(|s| s.origin == SlotOrigin::Custom).cloned().collect();

        let mut slots = Vec::with_capacity(extracted.display_slots.len() + custom_slots.len());
        for item in &extracted.display_slots {
            let rel = format!("{SLOTS_DIR}/{}.bin", item.id);
            let abs = resolve_relative_path(&self.dir, &rel)?;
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
            });
        }
        slots.extend(custom_slots);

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

    /// Loads one **Display Slot**'s binary frames from disk.
    pub fn load_slot(&self, entry: &SlotEntry) -> Result<DisplaySlot> {
        let path = resolve_relative_path(&self.dir, &entry.data_file)?;
        let frame_data = std::fs::read(&path)
            .map_err(|source| Error::Io { context: format!("reading {}", path.display()), source })?;
        Ok(DisplaySlot {
            encoding: entry.encoding,
            flags: entry.flags,
            frame_count: entry.frame_count,
            default_delay_ms: entry.default_delay_ms,
            frame_data,
            frame_order: entry.frame_order.clone(),
            delays_ms: entry.delays_ms.clone(),
        })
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
        for (index, entry) in self.manifest.slots.iter().enumerate() {
            let slot = self.load_slot(entry)?;
            slot.validate(index)?;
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
         You can supply a stock 1.13 firmware file or initialize a custom-only Asset Library."
    );
    (warning, versions)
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
