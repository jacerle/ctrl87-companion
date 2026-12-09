//! Versioned stock firmware extractor-profile registry.
//!
//! Each supported vendor firmware version implements [`StockExtractorProfile`] and is registered in
//! [`ExtractorRegistry`]. Community contributors can add support for additional stock firmware versions by
//! implementing [`StockExtractorProfile`] and registering it in [`ExtractorRegistry::builtin`] without modifying
//! extraction callers or the **Asset Library** format.

use serde::{Deserialize, Serialize};

use crate::asset_partition::{
    DisplaySlot, FLAG_MONO_GRADIENT, FLAG_REACTIVE_SPEED, KEY_LABELS_LEN, KeyLabelsData, LIGHTING_TABLES_LEN,
    LightingTablesData, SlotEncoding,
};
use crate::assets::display::{
    BGR_LEN, CUSTOM_SECTOR, DINO_FRAMES, DINO_PTRS, EYES, EYES_SEQ, EYES_SEQ_LEN, GIF_FRAMES, KEY_LABELS, MONO_LEN,
    RAIN_FRAMES, RAIN_PTRS, RGB565_LEN, WHEEL, gif_frame_count,
};
use crate::assets::lighting::{
    BREATH, GRID, RANDOM_ORDER, RINGS, SERPENTINE, SERPENTINE_REV, SPOKES, TWO_FOUNTAINS,
};
use crate::assets::{FW113_HEADER, Fw113Source, last_record};
use crate::flashmap::{BANK_A_IMAGE, BANK_B, FLASH_SIZE};
use crate::{Error, Result};

/// Metadata returned when a [`StockExtractorProfile`] recognizes a firmware image or flash dump.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DetectedFirmware {
    /// Stable profile identifier (e.g. `"fw-1.13"`).
    pub profile_id: &'static str,
    /// Human-readable stock firmware version (e.g. `"1.13"`).
    pub firmware_version: &'static str,
    /// Byte offset of the firmware `ABIN` image inside the source buffer (`0` for an update file).
    pub base_offset: usize,
    /// `true` if the source buffer is a full 1 MiB flash dump (allowing legacy `0xFC000`/`0xFD000` import).
    pub is_flash_dump: bool,
}

/// Origin of a **Display Slot** in an **Asset Library**.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SlotOrigin {
    /// Built-in animation or picture extracted from stock vendor firmware.
    Stock,
    /// User picture or GIF imported from the vendor settings area (`0xFC000` / `0xFD000`) of a **Stock Backup**.
    LegacyCustom,
    /// Custom picture or animation imported by the user into the **Asset Library**.
    Custom,
}

/// One **Display Slot** extracted from stock firmware or legacy flash settings, ready for the **Asset Library**.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtractedDisplaySlot {
    /// Stable slug identifier (e.g. `"stock-eyes"`, `"legacy-custom-picture"`).
    pub id: String,
    /// Human-readable display name (e.g. `"Blinking Eyes"`).
    pub name: String,
    /// Whether this slot came from stock firmware or legacy vendor flash settings.
    pub origin: SlotOrigin,
    /// Binary **Display Slot** payload ready for the **Asset Partition**.
    pub slot: DisplaySlot,
}

/// Complete set of runtime assets extracted from a supported stock firmware source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtractedStockAssets {
    /// Profile identifier that performed the extraction (e.g. `"fw-1.13"`).
    pub profile_id: String,
    /// Stock firmware version string (e.g. `"1.13"`).
    pub firmware_version: String,
    /// `true` if extracted from a full 1 MiB **Stock Backup** rather than a standalone update file.
    pub from_flash_dump: bool,
    /// Fixed 1,756-byte **Lighting Tables** section.
    pub lighting_tables: LightingTablesData,
    /// Fixed 2,304-byte **Key Labels** section (96 monochrome 16 × 12 glyphs).
    pub key_labels: KeyLabelsData,
    /// Extracted stock **Display Slots** plus any legacy custom picture/GIF from `0xFC000`/`0xFD000`.
    pub display_slots: Vec<ExtractedDisplaySlot>,
}

/// Versioned extractor profile for one stock vendor firmware release.
///
/// Contributors adding support for another stock firmware version implement this trait with that version's header
/// fingerprint and table offsets, then register it in [`ExtractorRegistry::builtin`].
pub trait StockExtractorProfile: Send + Sync {
    /// Stable profile identifier (e.g. `"fw-1.13"`).
    fn id(&self) -> &'static str;

    /// Stock firmware version label (e.g. `"1.13"`).
    fn version(&self) -> &'static str;

    /// Short human-readable description of this stock firmware profile.
    fn description(&self) -> &'static str;

    /// Inspects `data` (either a 1 MiB flash dump or a standalone vendor update file) and returns detection metadata
    /// if this profile recognizes the firmware image header.
    fn detect(&self, data: &[u8]) -> Option<DetectedFirmware>;

    /// Extracts **Lighting Tables**, **Key Labels**, stock **Display Slots**, and (when `detected.is_flash_dump`)
    /// any legacy custom picture/GIF from `0xFC000`/`0xFD000`.
    fn extract(&self, data: &[u8], detected: &DetectedFirmware) -> Result<ExtractedStockAssets>;
}

/// Registry of versioned [`StockExtractorProfile`] implementations.
pub struct ExtractorRegistry {
    profiles: Vec<Box<dyn StockExtractorProfile>>,
}

impl Default for ExtractorRegistry {
    fn default() -> Self {
        Self::builtin()
    }
}

impl ExtractorRegistry {
    /// Creates a registry populated with all built-in stock firmware profiles (currently fw 1.13).
    #[must_use]
    pub fn builtin() -> Self {
        let mut reg = Self::empty();
        reg.register(Box::new(Fw113Profile));
        reg
    }

    /// Creates an empty registry (primarily useful for testing custom profiles).
    #[must_use]
    pub fn empty() -> Self {
        Self { profiles: Vec::new() }
    }

    /// Appends a profile to the registry.
    pub fn register(&mut self, profile: Box<dyn StockExtractorProfile>) {
        self.profiles.push(profile);
    }

    /// Registered profiles, in detection order.
    #[must_use]
    pub fn profiles(&self) -> &[Box<dyn StockExtractorProfile>] {
        &self.profiles
    }

    /// Version strings of all registered profiles (e.g. `["1.13"]`).
    #[must_use]
    pub fn supported_versions(&self) -> Vec<&'static str> {
        self.profiles.iter().map(|p| p.version()).collect()
    }

    /// Finds the first registered profile that recognizes `data`.
    #[must_use]
    pub fn detect(&self, data: &[u8]) -> Option<(&dyn StockExtractorProfile, DetectedFirmware)> {
        for profile in &self.profiles {
            if let Some(detected) = profile.detect(data) {
                return Some((profile.as_ref(), detected));
            }
        }
        None
    }

    /// Dispatches extraction through the matching profile.
    ///
    /// Returns:
    /// - `Ok(Some(assets))` when a registered profile matched and extracted cleanly.
    /// - `Ok(None)` when no registered profile recognized `data` (unsupported stock firmware version).
    /// - `Err(_)` when a profile recognized the header, but the image was truncated, CRC-corrupted, or malformed.
    pub fn extract(&self, data: &[u8]) -> Result<Option<ExtractedStockAssets>> {
        let Some((profile, detected)) = self.detect(data) else {
            return Ok(None);
        };
        profile.extract(data, &detected).map(Some)
    }
}

/// Built-in extractor profile for Focus Lab CTRL87 stock vendor firmware v1.13.
#[derive(Debug, Clone, Copy, Default)]
pub struct Fw113Profile;

impl StockExtractorProfile for Fw113Profile {
    fn id(&self) -> &'static str {
        "fw-1.13"
    }

    fn version(&self) -> &'static str {
        "1.13"
    }

    fn description(&self) -> &'static str {
        "Focus Lab CTRL87 stock firmware v1.13"
    }

    fn detect(&self, data: &[u8]) -> Option<DetectedFirmware> {
        if data.len() == FLASH_SIZE as usize {
            let banks = [BANK_B.start as usize, BANK_A_IMAGE.start as usize];
            let base = banks.into_iter().find(|&b| data.get(b..b + FW113_HEADER.len()) == Some(&FW113_HEADER))?;
            Some(DetectedFirmware {
                profile_id: self.id(),
                firmware_version: self.version(),
                base_offset: base,
                is_flash_dump: true,
            })
        } else if data.get(..FW113_HEADER.len()) == Some(&FW113_HEADER) {
            Some(DetectedFirmware {
                profile_id: self.id(),
                firmware_version: self.version(),
                base_offset: 0,
                is_flash_dump: false,
            })
        } else {
            None
        }
    }

    fn extract(&self, data: &[u8], detected: &DetectedFirmware) -> Result<ExtractedStockAssets> {
        let fw = Fw113Source::parse(data)?;
        let lighting_tables = extract_fw113_lighting_tables(&fw)?;
        let key_labels = extract_fw113_key_labels(&fw)?;
        let display_slots = extract_fw113_display_slots(&fw)?;

        Ok(ExtractedStockAssets {
            profile_id: detected.profile_id.to_owned(),
            firmware_version: detected.firmware_version.to_owned(),
            from_flash_dump: fw.flash().is_some(),
            lighting_tables,
            key_labels,
            display_slots,
        })
    }
}

/// Extracts the 1,756-byte **Lighting Tables** payload in the exact order required by `AssetPartition` v1.
fn extract_fw113_lighting_tables(fw: &Fw113Source<'_>) -> Result<LightingTablesData> {
    let mut raw = Vec::with_capacity(LIGHTING_TABLES_LEN);
    raw.extend_from_slice(fw.read(WHEEL, 256 * 3)?);
    raw.extend_from_slice(fw.read(BREATH, 128)?);
    raw.extend_from_slice(fw.read(GRID, 17 * 6)?);
    raw.extend_from_slice(fw.read(SERPENTINE, 6 * 17)?);
    raw.extend_from_slice(fw.read(SERPENTINE_REV, 6 * 17)?);
    raw.extend_from_slice(fw.read(RANDOM_ORDER, 102)?);
    raw.extend_from_slice(fw.read(RINGS, 9 * 12)?);
    raw.extend_from_slice(fw.read(SPOKES, 17 * 12)?);
    raw.extend_from_slice(fw.read(TWO_FOUNTAINS, 5 * 28)?);
    LightingTablesData::from_bytes(&raw).map_err(Error::from)
}

/// Extracts all 96 monochrome 16 × 12 **Key Labels** (2,304 bytes).
fn extract_fw113_key_labels(fw: &Fw113Source<'_>) -> Result<KeyLabelsData> {
    let raw = fw.read(KEY_LABELS, KEY_LABELS_LEN)?;
    KeyLabelsData::from_bytes(raw).map_err(Error::from)
}

/// Extracts fw 1.13's stock **Display Slots** (`eyes`, `dino`, `rain`) plus optional legacy custom picture/GIF from
/// `0xFC000`/`0xFD000` when the source is a 1 MiB flash dump.
fn extract_fw113_display_slots(fw: &Fw113Source<'_>) -> Result<Vec<ExtractedDisplaySlot>> {
    let mut slots = Vec::with_capacity(5);

    // 1. Blinking eyes: Mono + MONO_GRADIENT, 7 unique frames, 13-step order table, 120 ms/step.
    let seq = fw.read(EYES_SEQ, EYES_SEQ_LEN)?;
    let eye_count = usize::from(seq.iter().copied().max().unwrap_or(0)) + 1;
    let eyes_data = fw.read(EYES, eye_count * MONO_LEN)?.to_vec();
    let eyes_order: Vec<u16> = seq.iter().map(|&idx| u16::from(idx)).collect();
    let eyes_frame_count = u16::try_from(eye_count).map_err(|_| Error::Asset("eyes frame count overflow".into()))?;
    slots.push(ExtractedDisplaySlot {
        id: "stock-eyes".into(),
        name: "Blinking Eyes".into(),
        origin: SlotOrigin::Stock,
        slot: DisplaySlot {
            encoding: SlotEncoding::Mono,
            flags: FLAG_MONO_GRADIENT,
            frame_count: eyes_frame_count,
            default_delay_ms: 120,
            frame_data: eyes_data,
            frame_order: eyes_order,
            delays_ms: Vec::new(),
        },
    });

    // 2. Dinosaur breathing fire: Rgb888 (converted from fw 1.13 BGR), 24 frames, 60 ms/frame.
    let dino_data = extract_bgr_frames_as_rgb888(fw, DINO_PTRS, DINO_FRAMES)?;
    slots.push(ExtractedDisplaySlot {
        id: "stock-dino".into(),
        name: "Dinosaur".into(),
        origin: SlotOrigin::Stock,
        slot: DisplaySlot {
            encoding: SlotEncoding::Rgb888,
            flags: 0,
            frame_count: u16::try_from(DINO_FRAMES).expect("24 fits u16"),
            default_delay_ms: 60,
            frame_data: dino_data,
            frame_order: Vec::new(),
            delays_ms: Vec::new(),
        },
    });

    // 3. Hacker code rain: Rgb888 (converted from fw 1.13 BGR), REACTIVE_SPEED, 30 frames, 140 ms idle.
    let rain_data = extract_bgr_frames_as_rgb888(fw, RAIN_PTRS, RAIN_FRAMES)?;
    slots.push(ExtractedDisplaySlot {
        id: "stock-rain".into(),
        name: "Code Rain".into(),
        origin: SlotOrigin::Stock,
        slot: DisplaySlot {
            encoding: SlotEncoding::Rgb888,
            flags: FLAG_REACTIVE_SPEED,
            frame_count: u16::try_from(RAIN_FRAMES).expect("30 fits u16"),
            default_delay_ms: 140,
            frame_data: rain_data,
            frame_order: Vec::new(),
            delays_ms: Vec::new(),
        },
    });

    // 4 & 5. Optional legacy user custom picture (0xFC000) and custom GIF (0xFD000) from a 1 MiB Stock Backup.
    if let Some(flash) = fw.flash() {
        if let Some(custom_off) = last_record(flash, CUSTOM_SECTOR, RGB565_LEN) {
            let start = CUSTOM_SECTOR + custom_off;
            let frame_data = flash[start..start + RGB565_LEN].to_vec();
            slots.push(ExtractedDisplaySlot {
                id: "legacy-custom-picture".into(),
                name: "Legacy Custom Picture".into(),
                origin: SlotOrigin::LegacyCustom,
                slot: DisplaySlot {
                    encoding: SlotEncoding::Rgb565,
                    flags: 0,
                    frame_count: 1,
                    default_delay_ms: 0,
                    frame_data,
                    frame_order: Vec::new(),
                    delays_ms: Vec::new(),
                },
            });
        }

        let gif_count = gif_frame_count(flash);
        if gif_count > 0 {
            let end = GIF_FRAMES + gif_count * RGB565_LEN;
            if let Some(raw_gif) = flash.get(GIF_FRAMES..end) {
                slots.push(ExtractedDisplaySlot {
                    id: "legacy-custom-gif".into(),
                    name: "Legacy Custom GIF".into(),
                    origin: SlotOrigin::LegacyCustom,
                    slot: DisplaySlot {
                        encoding: SlotEncoding::Rgb565,
                        flags: 0,
                        frame_count: u16::try_from(gif_count).expect("<= 32 fits u16"),
                        default_delay_ms: 60,
                        frame_data: raw_gif.to_vec(),
                        frame_order: Vec::new(),
                        delays_ms: Vec::new(),
                    },
                });
            }
        }
    }

    for (index, item) in slots.iter().enumerate() {
        item.slot.validate(index)?;
    }

    Ok(slots)
}

fn extract_bgr_frames_as_rgb888(fw: &Fw113Source<'_>, ptr_table: u32, count: usize) -> Result<Vec<u8>> {
    let addrs = fw.u32s(ptr_table, count)?;
    let mut out = Vec::with_capacity(count * BGR_LEN);
    for &addr in &addrs {
        let bgr = fw.read(addr, BGR_LEN)?;
        for px in bgr.chunks_exact(3) {
            out.extend_from_slice(&[px[2], px[1], px[0]]);
        }
    }
    Ok(out)
}
