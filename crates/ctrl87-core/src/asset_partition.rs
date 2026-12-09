//! Versioned binary **Asset Partition** packer, parser, and validator.
//!
//! Implements the shared contract documented in `Ctrl87/docs/asset-partition.md` (format v1):
//!
//! - Lives in Bank B at `0x78000`–`0xED000` (max 468 KiB = `0x75000` bytes).
//! - Uses non-`ABIN` magic (`C87A`) so the `BINH` bootloader always boots Bank A.
//! - Protected by both a header CRC-32 (`0x3C`) and a payload CRC-32 (`0x0C`).
//! - Contains optional **Lighting Tables**, **Key Labels**, and **Display Slots** (`Mono`, `Rgb565`, `Rgb888`).

use crate::flashmap::ASSET_PARTITION;

/// Partition header magic (`C87A`), distinct from `ABIN`.
pub const MAGIC: [u8; 4] = *b"C87A";
/// Current binary format version.
pub const FORMAT_VERSION: u16 = 1;
/// Fixed header size in bytes.
pub const HEADER_LEN: usize = 64;
/// Maximum total partition size in bytes (468 KiB = 117 × 4 KiB sectors).
pub const MAX_SIZE: usize = (ASSET_PARTITION.end - ASSET_PARTITION.start) as usize;

/// Byte length of the fixed **Lighting Tables** section.
pub const LIGHTING_TABLES_LEN: usize = 1756;
/// Number of **Key Labels** glyphs.
pub const KEY_LABELS_COUNT: usize = 96;
/// Byte length of one monochrome 16 × 12 glyph.
pub const KEY_LABEL_LEN: usize = 24;
/// Byte length of the fixed **Key Labels** section (`96 × 24`).
pub const KEY_LABELS_LEN: usize = KEY_LABELS_COUNT * KEY_LABEL_LEN;

/// Display Slots table header size (`slot_count: u8` + 3 reserved bytes).
pub const SLOT_TABLE_HEADER_LEN: usize = 4;
/// Fixed size of each Display Slot descriptor in bytes.
pub const SLOT_DESCRIPTOR_LEN: usize = 24;
/// Maximum number of Display Slots (`u8::MAX`).
pub const MAX_DISPLAY_SLOTS: usize = 255;

/// Computes the exact packed byte cost of a **Display Slot** (descriptor + pixel frames + optional order/delay tables).
#[must_use]
pub const fn slot_packed_bytes(frame_data_len: usize, frame_order_len: usize, delays_len: usize) -> usize {
    SLOT_DESCRIPTOR_LEN + frame_data_len + frame_order_len * 2 + delays_len * 2
}
/// Frame size for `Mono` encoding (`12 × u16 LE`).
pub const MONO_FRAME_LEN: usize = 24;
/// Frame size for `Rgb565` encoding (`192 × u16 LE`).
pub const RGB565_FRAME_LEN: usize = 384;
/// Frame size for `Rgb888` encoding (`192 × [R, G, B]`).
pub const RGB888_FRAME_LEN: usize = 576;

/// Behaviour flag: blinking-eyes vertical breathing gradient / rainbow row scroll (`Mono` slots only).
pub const FLAG_MONO_GRADIENT: u8 = 0x01;
/// Behaviour flag: code-rain typing-reactive speedup (suppresses key labels).
pub const FLAG_REACTIVE_SPEED: u8 = 0x02;
/// Mask of all valid Display Slot behaviour flags in v1.
pub const KNOWN_SLOT_FLAGS: u8 = FLAG_MONO_GRADIENT | FLAG_REACTIVE_SPEED;

/// Errors returned when packing or parsing an **Asset Partition**.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AssetPartitionError {
    /// Input buffer is shorter than required.
    #[error("asset partition truncated: {len} bytes (need at least {min})")]
    TooShort {
        /// Actual length in bytes.
        len: usize,
        /// Minimum required length in bytes.
        min: usize,
    },
    /// Partition exceeds the 468 KiB (`0x75000`) Bank B budget.
    #[error("asset partition is {len} bytes, exceeding the {max}-byte (468 KiB) limit")]
    TooLarge {
        /// Actual or required length in bytes.
        len: usize,
        /// Maximum allowed length in bytes.
        max: usize,
    },
    /// Header magic is not `C87A`.
    #[error("unexpected asset partition magic: {0:02x?}")]
    BadMagic([u8; 4]),
    /// Format version is not supported.
    #[error("unsupported asset partition version {0} (expected {FORMAT_VERSION})")]
    UnsupportedVersion(u16),
    /// Partition-level flags contain unknown bits.
    #[error("unsupported asset partition flags {0:#06x}")]
    UnsupportedFlags(u16),
    /// Header CRC-32 mismatch.
    #[error("asset partition header CRC mismatch: got {actual:#010x}, expected {expected:#010x}")]
    HeaderCrcMismatch {
        /// CRC stored in the header.
        expected: u32,
        /// CRC computed over bytes `0..60`.
        actual: u32,
    },
    /// Payload CRC-32 mismatch.
    #[error("asset partition payload CRC mismatch: got {actual:#010x}, expected {expected:#010x}")]
    PayloadCrcMismatch {
        /// CRC stored in the header.
        expected: u32,
        /// CRC computed over bytes `64..total_len`.
        actual: u32,
    },
    /// A section offset/length pair is out of bounds or inconsistent.
    #[error("invalid {section} section ({offset:#x}..+{len:#x}) in {total_len:#x}-byte partition")]
    InvalidSection {
        /// Section name.
        section: &'static str,
        /// Start offset from partition base.
        offset: u32,
        /// Length in bytes.
        len: u32,
        /// Total partition length in bytes.
        total_len: u32,
    },
    /// A fixed-size section does not have the expected length.
    #[error("invalid {section} length: got {actual} bytes, expected {expected}")]
    InvalidSectionLength {
        /// Section name.
        section: &'static str,
        /// Expected byte length.
        expected: u32,
        /// Actual byte length.
        actual: u32,
    },
    /// More than 255 Display Slots were provided.
    #[error("too many display slots: {0} (maximum {MAX_DISPLAY_SLOTS})")]
    TooManySlots(usize),
    /// A Display Slot descriptor or its referenced data is invalid.
    #[error("invalid display slot {index}: {reason}")]
    InvalidSlot {
        /// Zero-based slot index.
        index: usize,
        /// Description of the validation failure.
        reason: &'static str,
    },
}

/// Raw binary **Lighting Tables** payload (1,756 bytes, exact order consumed by `firmware/src/effects.rs`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LightingTablesData {
    /// 256 × `[R, G, B]` hue wheel (768 B).
    pub wheel: [[u8; 3]; 256],
    /// 128-entry breathing curve (128 B).
    pub breath: [u8; 128],
    /// 17 × 6 key grid (102 B).
    pub grid: [u8; 102],
    /// Forward serpentine (102 B).
    pub snake: [u8; 102],
    /// Reverse serpentine (102 B).
    pub snake_up: [u8; 102],
    /// Random permutation of `0..102` (102 B).
    pub order: [u8; 102],
    /// 9 rings × 12 slots (108 B).
    pub rings: [[u8; 12]; 9],
    /// 17 spokes × 12 slots (204 B).
    pub spokes: [[u8; 12]; 17],
    /// 5 fountain levels × 28 slots (140 B).
    pub fountains: [[u8; 28]; 5],
}

impl LightingTablesData {
    /// Serializes all 9 tables into the fixed 1,756-byte binary layout.
    #[must_use]
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(LIGHTING_TABLES_LEN);
        for rgb in &self.wheel {
            out.extend_from_slice(rgb);
        }
        out.extend_from_slice(&self.breath);
        out.extend_from_slice(&self.grid);
        out.extend_from_slice(&self.snake);
        out.extend_from_slice(&self.snake_up);
        out.extend_from_slice(&self.order);
        for ring in &self.rings {
            out.extend_from_slice(ring);
        }
        for spoke in &self.spokes {
            out.extend_from_slice(spoke);
        }
        for fountain in &self.fountains {
            out.extend_from_slice(fountain);
        }
        debug_assert_eq!(out.len(), LIGHTING_TABLES_LEN);
        out
    }

    /// Parses the fixed 1,756-byte binary layout.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, AssetPartitionError> {
        if bytes.len() != LIGHTING_TABLES_LEN {
            return Err(AssetPartitionError::InvalidSectionLength {
                section: "lighting_tables",
                expected: u32::try_from(LIGHTING_TABLES_LEN).unwrap_or(u32::MAX),
                actual: u32::try_from(bytes.len()).unwrap_or(u32::MAX),
            });
        }
        let mut cursor = 0usize;
        let mut take = |n: usize| -> &[u8] {
            let slice = &bytes[cursor..cursor + n];
            cursor += n;
            slice
        };

        let mut wheel = [[0u8; 3]; 256];
        for (dst, src) in wheel.iter_mut().zip(take(256 * 3).chunks_exact(3)) {
            *dst = [src[0], src[1], src[2]];
        }
        let mut breath = [0u8; 128];
        breath.copy_from_slice(take(128));
        let mut grid = [0u8; 102];
        grid.copy_from_slice(take(102));
        let mut snake = [0u8; 102];
        snake.copy_from_slice(take(102));
        let mut snake_up = [0u8; 102];
        snake_up.copy_from_slice(take(102));
        let mut order = [0u8; 102];
        order.copy_from_slice(take(102));

        let mut rings = [[0u8; 12]; 9];
        for (dst, src) in rings.iter_mut().zip(take(9 * 12).chunks_exact(12)) {
            dst.copy_from_slice(src);
        }
        let mut spokes = [[0u8; 12]; 17];
        for (dst, src) in spokes.iter_mut().zip(take(17 * 12).chunks_exact(12)) {
            dst.copy_from_slice(src);
        }
        let mut fountains = [[0u8; 28]; 5];
        for (dst, src) in fountains.iter_mut().zip(take(5 * 28).chunks_exact(28)) {
            dst.copy_from_slice(src);
        }
        debug_assert_eq!(cursor, LIGHTING_TABLES_LEN);

        Ok(Self { wheel, breath, grid, snake, snake_up, order, rings, spokes, fountains })
    }
}

/// 96 monochrome 16 × 12 **Key Labels** (24 bytes each, 2,304 bytes total).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyLabelsData {
    /// Monochrome glyph `n` (`0..96`) as 12 rows × `u16` LE.
    pub glyphs: [[u8; KEY_LABEL_LEN]; KEY_LABELS_COUNT],
}

impl KeyLabelsData {
    /// Serializes all 96 glyphs into 2,304 bytes.
    #[must_use]
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(KEY_LABELS_LEN);
        for glyph in &self.glyphs {
            out.extend_from_slice(glyph);
        }
        out
    }

    /// Parses 2,304 bytes into 96 monochrome glyphs.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, AssetPartitionError> {
        if bytes.len() != KEY_LABELS_LEN {
            return Err(AssetPartitionError::InvalidSectionLength {
                section: "key_labels",
                expected: u32::try_from(KEY_LABELS_LEN).unwrap_or(u32::MAX),
                actual: u32::try_from(bytes.len()).unwrap_or(u32::MAX),
            });
        }
        let mut glyphs = [[0u8; KEY_LABEL_LEN]; KEY_LABELS_COUNT];
        for (dst, src) in glyphs.iter_mut().zip(bytes.chunks_exact(KEY_LABEL_LEN)) {
            dst.copy_from_slice(src);
        }
        Ok(Self { glyphs })
    }
}

/// Pixel encoding for a **Display Slot**.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[repr(u8)]
pub enum SlotEncoding {
    /// 1-bit monochrome (24 B/frame: 12 × `u16` LE), tinted live by display colour settings.
    Mono = 0,
    /// 16-bit RGB565 little-endian (384 B/frame: 192 × `u16` LE).
    Rgb565 = 1,
    /// 24-bit RGB888 (576 B/frame: 192 × `[R, G, B]`).
    Rgb888 = 2,
}

impl SlotEncoding {
    /// Byte length of one 16 × 12 frame in this encoding.
    #[must_use]
    pub const fn frame_bytes(self) -> usize {
        match self {
            Self::Mono => MONO_FRAME_LEN,
            Self::Rgb565 => RGB565_FRAME_LEN,
            Self::Rgb888 => RGB888_FRAME_LEN,
        }
    }

    /// Decodes the on-flash encoding tag.
    #[must_use]
    pub const fn from_u8(v: u8) -> Option<Self> {
        match v {
            0 => Some(Self::Mono),
            1 => Some(Self::Rgb565),
            2 => Some(Self::Rgb888),
            _ => None,
        }
    }

    /// Encodes as the on-flash tag byte.
    #[must_use]
    pub const fn as_u8(self) -> u8 {
        self as u8
    }
}

/// A single **Display Slot** in the **Asset Partition**.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DisplaySlot {
    /// Pixel encoding (`Mono`, `Rgb565`, or `Rgb888`).
    pub encoding: SlotEncoding,
    /// Behaviour flags bitmask (`FLAG_MONO_GRADIENT`, `FLAG_REACTIVE_SPEED`).
    pub flags: u8,
    /// Number of unique stored frames (`>= 1`).
    pub frame_count: u16,
    /// Uniform delay in ms when `delays_ms` is empty (`0` for static pictures).
    pub default_delay_ms: u16,
    /// Raw contiguous pixel data (`frame_count * encoding.frame_bytes()` bytes).
    pub frame_data: Vec<u8>,
    /// Optional playback sequence of frame indices (empty = play `0..frame_count` sequentially).
    pub frame_order: Vec<u16>,
    /// Optional per-step delays in ms (empty = uniform `default_delay_ms`; non-empty must have `step_count()` entries).
    pub delays_ms: Vec<u16>,
}

impl DisplaySlot {
    /// Number of playback steps (`frame_order.len()` if non-empty, otherwise `frame_count`).
    #[must_use]
    pub fn step_count(&self) -> usize {
        if self.frame_order.is_empty() { usize::from(self.frame_count) } else { self.frame_order.len() }
    }

    /// Validates this slot's internal invariants.
    pub fn validate(&self, index: usize) -> Result<(), AssetPartitionError> {
        if self.flags & !KNOWN_SLOT_FLAGS != 0 {
            return Err(AssetPartitionError::InvalidSlot { index, reason: "unknown behaviour flags" });
        }
        if (self.flags & FLAG_MONO_GRADIENT != 0) && self.encoding != SlotEncoding::Mono {
            return Err(AssetPartitionError::InvalidSlot {
                index,
                reason: "MONO_GRADIENT flag is only valid for Mono encoding",
            });
        }
        if self.frame_count == 0 {
            return Err(AssetPartitionError::InvalidSlot { index, reason: "frame_count must be >= 1" });
        }
        let expected_data = usize::from(self.frame_count) * self.encoding.frame_bytes();
        if self.frame_data.len() != expected_data {
            return Err(AssetPartitionError::InvalidSlot {
                index,
                reason: "frame_data length does not match frame_count * frame_bytes",
            });
        }
        if self.frame_order.len() > usize::from(u16::MAX) {
            return Err(AssetPartitionError::InvalidSlot { index, reason: "frame_order exceeds u16::MAX" });
        }
        if self.frame_order.iter().any(|&f| f >= self.frame_count) {
            return Err(AssetPartitionError::InvalidSlot { index, reason: "frame_order index out of range" });
        }
        if !self.delays_ms.is_empty() && self.delays_ms.len() != self.step_count() {
            return Err(AssetPartitionError::InvalidSlot { index, reason: "delays_ms length must match step_count" });
        }
        Ok(())
    }

    /// Exact payload byte cost of this slot (descriptor + pixel data + optional order/delay tables).
    #[must_use]
    pub fn packed_bytes(&self) -> usize {
        slot_packed_bytes(self.frame_data.len(), self.frame_order.len(), self.delays_ms.len())
    }
}

/// In-memory representation of a complete Bank B **Asset Partition**.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AssetPartition {
    /// Optional **Lighting Tables** section.
    pub lighting_tables: Option<LightingTablesData>,
    /// Optional **Key Labels** section.
    pub key_labels: Option<KeyLabelsData>,
    /// Optional **Display Slots** (empty = section absent).
    pub display_slots: Vec<DisplaySlot>,
}

impl AssetPartition {
    /// Computes the exact packed byte size of this partition and validates all constraints (including the 468 KiB cap).
    pub fn packed_size(&self) -> Result<usize, AssetPartitionError> {
        if self.display_slots.len() > MAX_DISPLAY_SLOTS {
            return Err(AssetPartitionError::TooManySlots(self.display_slots.len()));
        }
        let mut size = HEADER_LEN;
        if self.lighting_tables.is_some() {
            size += LIGHTING_TABLES_LEN;
        }
        if self.key_labels.is_some() {
            size += KEY_LABELS_LEN;
        }
        if !self.display_slots.is_empty() {
            size += SLOT_TABLE_HEADER_LEN;
            for (i, slot) in self.display_slots.iter().enumerate() {
                slot.validate(i)?;
                size += slot.packed_bytes();
            }
        }
        if size > MAX_SIZE {
            return Err(AssetPartitionError::TooLarge { len: size, max: MAX_SIZE });
        }
        Ok(size)
    }

    /// Packs this **Asset Partition** into its versioned binary representation.
    pub fn pack(&self) -> Result<Vec<u8>, AssetPartitionError> {
        let total_len = self.packed_size()?;
        let mut out = vec![0u8; total_len];
        let mut cursor = HEADER_LEN;

        let (lighting_off, lighting_len) = if let Some(tables) = &self.lighting_tables {
            let off = u32::try_from(cursor).expect("total_len <= MAX_SIZE fits in u32");
            let bytes = tables.to_bytes();
            out[cursor..cursor + bytes.len()].copy_from_slice(&bytes);
            cursor += bytes.len();
            (off, u32::try_from(bytes.len()).expect("fits in u32"))
        } else {
            (0, 0)
        };

        let (key_labels_off, key_labels_len) = if let Some(labels) = &self.key_labels {
            let off = u32::try_from(cursor).expect("fits in u32");
            let bytes = labels.to_bytes();
            out[cursor..cursor + bytes.len()].copy_from_slice(&bytes);
            cursor += bytes.len();
            (off, u32::try_from(bytes.len()).expect("fits in u32"))
        } else {
            (0, 0)
        };

        let (display_slots_off, display_slots_len) = if self.display_slots.is_empty() {
            (0, 0)
        } else {
            let table_off = cursor;
            let slot_count = u8::try_from(self.display_slots.len()).expect("checked <= 255");
            let table_len = SLOT_TABLE_HEADER_LEN + self.display_slots.len() * SLOT_DESCRIPTOR_LEN;
            out[table_off] = slot_count;
            cursor += table_len;

            for (i, slot) in self.display_slots.iter().enumerate() {
                let data_off = u32::try_from(cursor).expect("fits in u32");
                out[cursor..cursor + slot.frame_data.len()].copy_from_slice(&slot.frame_data);
                cursor += slot.frame_data.len();

                let order_len = u16::try_from(slot.frame_order.len()).expect("validated <= u16::MAX");
                let order_off = if slot.frame_order.is_empty() {
                    0
                } else {
                    let off = u32::try_from(cursor).expect("fits in u32");
                    for &idx in &slot.frame_order {
                        out[cursor..cursor + 2].copy_from_slice(&idx.to_le_bytes());
                        cursor += 2;
                    }
                    off
                };

                let delays_off = if slot.delays_ms.is_empty() {
                    0
                } else {
                    let off = u32::try_from(cursor).expect("fits in u32");
                    for &d in &slot.delays_ms {
                        out[cursor..cursor + 2].copy_from_slice(&d.to_le_bytes());
                        cursor += 2;
                    }
                    off
                };

                let desc_off = table_off + SLOT_TABLE_HEADER_LEN + i * SLOT_DESCRIPTOR_LEN;
                let desc = &mut out[desc_off..desc_off + SLOT_DESCRIPTOR_LEN];
                desc[0] = slot.encoding.as_u8();
                desc[1] = slot.flags;
                desc[2..4].copy_from_slice(&slot.frame_count.to_le_bytes());
                desc[4..8].copy_from_slice(&data_off.to_le_bytes());
                desc[8..10].copy_from_slice(&slot.default_delay_ms.to_le_bytes());
                desc[10..12].copy_from_slice(&order_len.to_le_bytes());
                desc[12..16].copy_from_slice(&delays_off.to_le_bytes());
                desc[16..20].copy_from_slice(&order_off.to_le_bytes());
                desc[20..24].fill(0);
            }

            (u32::try_from(table_off).expect("fits in u32"), u32::try_from(table_len).expect("fits in u32"))
        };

        debug_assert_eq!(cursor, total_len);
        let payload_crc = crc32fast::hash(&out[HEADER_LEN..total_len]);

        out[0..4].copy_from_slice(&MAGIC);
        out[4..6].copy_from_slice(&FORMAT_VERSION.to_le_bytes());
        out[6..8].copy_from_slice(&0u16.to_le_bytes());
        out[8..12].copy_from_slice(&u32::try_from(total_len).expect("fits in u32").to_le_bytes());
        out[12..16].copy_from_slice(&payload_crc.to_le_bytes());
        out[16..20].copy_from_slice(&lighting_off.to_le_bytes());
        out[20..24].copy_from_slice(&lighting_len.to_le_bytes());
        out[24..28].copy_from_slice(&key_labels_off.to_le_bytes());
        out[28..32].copy_from_slice(&key_labels_len.to_le_bytes());
        out[32..36].copy_from_slice(&display_slots_off.to_le_bytes());
        out[36..40].copy_from_slice(&display_slots_len.to_le_bytes());
        out[40..60].fill(0);
        let header_crc = crc32fast::hash(&out[0..60]);
        out[60..64].copy_from_slice(&header_crc.to_le_bytes());

        Ok(out)
    }

    /// Parses and validates a binary **Asset Partition** (accepting either exact-sized buffers or a full Bank B slice
    /// with trailing `0xFF` padding).
    pub fn parse(data: &[u8]) -> Result<Self, AssetPartitionError> {
        if data.len() < HEADER_LEN {
            return Err(AssetPartitionError::TooShort { len: data.len(), min: HEADER_LEN });
        }
        let magic = [data[0], data[1], data[2], data[3]];
        if magic != MAGIC {
            return Err(AssetPartitionError::BadMagic(magic));
        }

        let expected_hdr_crc = u32_le(data, 60);
        let actual_hdr_crc = crc32fast::hash(&data[0..60]);
        if actual_hdr_crc != expected_hdr_crc {
            return Err(AssetPartitionError::HeaderCrcMismatch { expected: expected_hdr_crc, actual: actual_hdr_crc });
        }

        let version = u16_le(data, 4);
        if version != FORMAT_VERSION {
            return Err(AssetPartitionError::UnsupportedVersion(version));
        }
        let flags = u16_le(data, 6);
        if flags != 0 {
            return Err(AssetPartitionError::UnsupportedFlags(flags));
        }

        let total_len_u32 = u32_le(data, 8);
        let total_len = total_len_u32 as usize;
        if total_len < HEADER_LEN {
            return Err(AssetPartitionError::TooShort { len: total_len, min: HEADER_LEN });
        }
        if total_len > MAX_SIZE {
            return Err(AssetPartitionError::TooLarge { len: total_len, max: MAX_SIZE });
        }
        if data.len() < total_len {
            return Err(AssetPartitionError::TooShort { len: data.len(), min: total_len });
        }

        let expected_payload_crc = u32_le(data, 12);
        let actual_payload_crc = crc32fast::hash(&data[HEADER_LEN..total_len]);
        if actual_payload_crc != expected_payload_crc {
            return Err(AssetPartitionError::PayloadCrcMismatch {
                expected: expected_payload_crc,
                actual: actual_payload_crc,
            });
        }

        let lighting_tables =
            match section_slice(data, total_len_u32, "lighting_tables", u32_le(data, 16), u32_le(data, 20))? {
                Some(bytes) => Some(LightingTablesData::from_bytes(bytes)?),
                None => None,
            };

        let key_labels = match section_slice(data, total_len_u32, "key_labels", u32_le(data, 24), u32_le(data, 28))? {
            Some(bytes) => Some(KeyLabelsData::from_bytes(bytes)?),
            None => None,
        };

        let display_slots =
            match section_slice(data, total_len_u32, "display_slots", u32_le(data, 32), u32_le(data, 36))? {
                Some(table) => parse_display_slots(data, total_len_u32, table)?,
                None => Vec::new(),
            };

        Ok(Self { lighting_tables, key_labels, display_slots })
    }
}

fn u16_le(buf: &[u8], off: usize) -> u16 {
    u16::from_le_bytes([buf[off], buf[off + 1]])
}

fn u32_le(buf: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([buf[off], buf[off + 1], buf[off + 2], buf[off + 3]])
}

fn section_slice<'a>(
    data: &'a [u8],
    total_len: u32,
    section: &'static str,
    offset: u32,
    len: u32,
) -> Result<Option<&'a [u8]>, AssetPartitionError> {
    if offset == 0 && len == 0 {
        return Ok(None);
    }
    let header_len_u32 = u32::try_from(HEADER_LEN).expect("64 fits in u32");
    let end = offset.checked_add(len).ok_or(AssetPartitionError::InvalidSection { section, offset, len, total_len })?;
    if offset < header_len_u32 || len == 0 || end > total_len {
        return Err(AssetPartitionError::InvalidSection { section, offset, len, total_len });
    }
    Ok(Some(&data[offset as usize..end as usize]))
}

fn parse_display_slots(data: &[u8], total_len: u32, table: &[u8]) -> Result<Vec<DisplaySlot>, AssetPartitionError> {
    if table.len() < SLOT_TABLE_HEADER_LEN {
        return Err(AssetPartitionError::InvalidSectionLength {
            section: "display_slots",
            expected: u32::try_from(SLOT_TABLE_HEADER_LEN).expect("fits in u32"),
            actual: u32::try_from(table.len()).unwrap_or(u32::MAX),
        });
    }
    let slot_count = usize::from(table[0]);
    let expected_len = SLOT_TABLE_HEADER_LEN + slot_count * SLOT_DESCRIPTOR_LEN;
    if table.len() != expected_len {
        return Err(AssetPartitionError::InvalidSectionLength {
            section: "display_slots",
            expected: u32::try_from(expected_len).expect("fits in u32"),
            actual: u32::try_from(table.len()).unwrap_or(u32::MAX),
        });
    }

    let mut slots = Vec::with_capacity(slot_count);
    for i in 0..slot_count {
        let base = SLOT_TABLE_HEADER_LEN + i * SLOT_DESCRIPTOR_LEN;
        slots.push(parse_one_slot(data, total_len, i, &table[base..base + SLOT_DESCRIPTOR_LEN])?);
    }
    Ok(slots)
}

fn parse_one_slot(data: &[u8], total_len: u32, index: usize, desc: &[u8]) -> Result<DisplaySlot, AssetPartitionError> {
    let header_len_u32 = u32::try_from(HEADER_LEN).expect("64 fits in u32");
    let encoding = SlotEncoding::from_u8(desc[0])
        .ok_or(AssetPartitionError::InvalidSlot { index, reason: "unknown pixel encoding" })?;
    let flags = desc[1];
    if flags & !KNOWN_SLOT_FLAGS != 0 {
        return Err(AssetPartitionError::InvalidSlot { index, reason: "unknown behaviour flags" });
    }
    if (flags & FLAG_MONO_GRADIENT != 0) && encoding != SlotEncoding::Mono {
        return Err(AssetPartitionError::InvalidSlot {
            index,
            reason: "MONO_GRADIENT flag is only valid for Mono encoding",
        });
    }
    let frame_count = u16_le(desc, 2);
    if frame_count == 0 {
        return Err(AssetPartitionError::InvalidSlot { index, reason: "frame_count must be >= 1" });
    }
    let data_off = u32_le(desc, 4);
    let default_delay_ms = u16_le(desc, 8);
    let order_len = u16_le(desc, 10);
    let delays_off = u32_le(desc, 12);
    let order_off = u32_le(desc, 16);

    let frame_data_len = u32::from(frame_count)
        .checked_mul(u32::try_from(encoding.frame_bytes()).expect("fits in u32"))
        .ok_or(AssetPartitionError::InvalidSlot { index, reason: "frame data length overflow" })?;
    let data_end = data_off
        .checked_add(frame_data_len)
        .ok_or(AssetPartitionError::InvalidSlot { index, reason: "data_off overflow" })?;
    if data_off < header_len_u32 || data_end > total_len {
        return Err(AssetPartitionError::InvalidSlot { index, reason: "frame data out of bounds" });
    }
    let frame_data = data[data_off as usize..data_end as usize].to_vec();

    let frame_order = if order_len == 0 {
        if order_off != 0 {
            return Err(AssetPartitionError::InvalidSlot { index, reason: "order_off must be 0 when order_len is 0" });
        }
        Vec::new()
    } else {
        let order_bytes = u32::from(order_len) * 2;
        let order_end = order_off
            .checked_add(order_bytes)
            .ok_or(AssetPartitionError::InvalidSlot { index, reason: "order_off overflow" })?;
        if order_off < header_len_u32 || order_end > total_len {
            return Err(AssetPartitionError::InvalidSlot { index, reason: "frame_order out of bounds" });
        }
        let mut order = Vec::with_capacity(usize::from(order_len));
        for chunk in data[order_off as usize..order_end as usize].chunks_exact(2) {
            let idx = u16::from_le_bytes([chunk[0], chunk[1]]);
            if idx >= frame_count {
                return Err(AssetPartitionError::InvalidSlot { index, reason: "frame_order index out of range" });
            }
            order.push(idx);
        }
        order
    };

    let step_count = if order_len > 0 { usize::from(order_len) } else { usize::from(frame_count) };
    let delays_ms = if delays_off == 0 {
        Vec::new()
    } else {
        let delay_bytes = u32::try_from(step_count * 2).expect("fits in u32");
        let delays_end = delays_off
            .checked_add(delay_bytes)
            .ok_or(AssetPartitionError::InvalidSlot { index, reason: "delays_off overflow" })?;
        if delays_off < header_len_u32 || delays_end > total_len {
            return Err(AssetPartitionError::InvalidSlot { index, reason: "delays_ms out of bounds" });
        }
        data[delays_off as usize..delays_end as usize]
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect()
    };

    Ok(DisplaySlot { encoding, flags, frame_count, default_delay_ms, frame_data, frame_order, delays_ms })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::abin;
    use crate::flashmap::{self, Bank, LOADER_EXIT_SECTOR};

    fn sample_lighting_tables() -> LightingTablesData {
        let mut wheel = [[0u8; 3]; 256];
        for (i, rgb) in wheel.iter_mut().enumerate() {
            let b = u8::try_from(i).unwrap();
            *rgb = [b, b.wrapping_mul(3), b.wrapping_add(17)];
        }
        let mut breath = [0u8; 128];
        for (i, v) in breath.iter_mut().enumerate() {
            *v = u8::try_from(i * 2).unwrap();
        }
        let mut grid = [0xFFu8; 102];
        let mut snake = [0xFFu8; 102];
        let mut snake_up = [0xFFu8; 102];
        let mut order = [0u8; 102];
        for i in 0..84usize {
            let led = u8::try_from(5 + i).unwrap();
            grid[i] = led;
            snake[i] = led;
            snake_up[83 - i] = led;
        }
        for (i, o) in order.iter_mut().enumerate() {
            *o = u8::try_from(i).unwrap();
        }
        LightingTablesData {
            wheel,
            breath,
            grid,
            snake,
            snake_up,
            order,
            rings: [[0xFF; 12]; 9],
            spokes: [[0xFF; 12]; 17],
            fountains: [[0xFF; 28]; 5],
        }
    }

    fn sample_key_labels() -> KeyLabelsData {
        let mut glyphs = [[0u8; KEY_LABEL_LEN]; KEY_LABELS_COUNT];
        for (i, g) in glyphs.iter_mut().enumerate() {
            g[0] = u8::try_from(i).unwrap();
            g[23] = 0xA5;
        }
        KeyLabelsData { glyphs }
    }

    fn sample_partition() -> AssetPartition {
        AssetPartition {
            lighting_tables: Some(sample_lighting_tables()),
            key_labels: Some(sample_key_labels()),
            display_slots: vec![
                // Mono blinking eyes with frame order and MONO_GRADIENT flag.
                DisplaySlot {
                    encoding: SlotEncoding::Mono,
                    flags: FLAG_MONO_GRADIENT,
                    frame_count: 3,
                    default_delay_ms: 120,
                    frame_data: vec![0xAA; 3 * MONO_FRAME_LEN],
                    frame_order: vec![0, 1, 2, 1, 0],
                    delays_ms: Vec::new(),
                },
                // Rgb565 custom GIF with per-frame ms delays.
                DisplaySlot {
                    encoding: SlotEncoding::Rgb565,
                    flags: 0,
                    frame_count: 2,
                    default_delay_ms: 0,
                    frame_data: vec![0x34; 2 * RGB565_FRAME_LEN],
                    frame_order: Vec::new(),
                    delays_ms: vec![80, 150],
                },
                // Rgb888 reactive code rain.
                DisplaySlot {
                    encoding: SlotEncoding::Rgb888,
                    flags: FLAG_REACTIVE_SPEED,
                    frame_count: 2,
                    default_delay_ms: 140,
                    frame_data: vec![0x77; 2 * RGB888_FRAME_LEN],
                    frame_order: Vec::new(),
                    delays_ms: Vec::new(),
                },
            ],
        }
    }

    #[test]
    fn round_trip_full_partition() {
        let part = sample_partition();
        let bytes = part.pack().unwrap();
        assert_eq!(bytes.len(), part.packed_size().unwrap());
        assert_eq!(&bytes[..4], b"C87A");
        assert_ne!(&bytes[..4], b"ABIN");
        let parsed = AssetPartition::parse(&bytes).unwrap();
        assert_eq!(parsed, part);

        // Also parses cleanly when embedded in a full 468 KiB Bank B region padded with 0xFF.
        let mut padded = vec![0xFFu8; MAX_SIZE];
        padded[..bytes.len()].copy_from_slice(&bytes);
        assert_eq!(AssetPartition::parse(&padded).unwrap(), part);
    }

    #[test]
    fn round_trip_empty_partition() {
        let empty = AssetPartition::default();
        let bytes = empty.pack().unwrap();
        assert_eq!(bytes.len(), HEADER_LEN);
        assert_eq!(AssetPartition::parse(&bytes).unwrap(), empty);
    }

    #[test]
    fn bootloader_always_boots_bank_a_when_bank_b_holds_asset_partition() {
        let bank_a = abin::synthetic(0x800, 1);
        let assets = sample_partition().pack().unwrap();
        let flash = flashmap::tests::flash_with(Some(&bank_a), Some(&assets));
        let report = flashmap::boot_report(&flash);
        assert_eq!(report.boots, Some(Bank::A));
        assert!(matches!(report.banks.unwrap()[1].image, Err(abin::AbinError::BadMagic)));
        assert!(flash[LOADER_EXIT_SECTOR.start as usize..LOADER_EXIT_SECTOR.end as usize].iter().all(|&b| b == 0xFF));
    }

    #[test]
    fn rejects_oversized_partition() {
        let too_many_frames = u16::try_from((MAX_SIZE / RGB888_FRAME_LEN) + 2).unwrap();
        let huge = AssetPartition {
            lighting_tables: None,
            key_labels: None,
            display_slots: vec![DisplaySlot {
                encoding: SlotEncoding::Rgb888,
                flags: 0,
                frame_count: too_many_frames,
                default_delay_ms: 60,
                frame_data: vec![0u8; usize::from(too_many_frames) * RGB888_FRAME_LEN],
                frame_order: Vec::new(),
                delays_ms: Vec::new(),
            }],
        };
        assert!(matches!(huge.pack(), Err(AssetPartitionError::TooLarge { .. })));
    }

    #[test]
    fn parse_rejects_header_claiming_total_len_over_max_size() {
        let mut buf = AssetPartition::default().pack().unwrap();
        let claimed_len = MAX_SIZE + 1;
        buf[8..12].copy_from_slice(&u32::try_from(claimed_len).unwrap().to_le_bytes());
        let hcrc = crc32fast::hash(&buf[..60]);
        buf[60..64].copy_from_slice(&hcrc.to_le_bytes());

        let err = AssetPartition::parse(&buf).expect_err("header claiming > 468 KiB must be rejected");
        assert_eq!(err, AssetPartitionError::TooLarge { len: claimed_len, max: MAX_SIZE });
        assert!(err.to_string().contains("468 KiB"), "unexpected error message: {err}");
    }

    #[test]
    fn rejects_truncated_bad_magic_bad_version_and_bad_crcs() {
        let valid = sample_partition().pack().unwrap();

        // Truncated header & truncated payload.
        assert!(matches!(AssetPartition::parse(&valid[..16]), Err(AssetPartitionError::TooShort { .. })));
        assert!(matches!(AssetPartition::parse(&valid[..valid.len() - 1]), Err(AssetPartitionError::TooShort { .. })));

        // Bad magic (e.g. erased 0xFF or ABIN).
        let erased = vec![0xFFu8; HEADER_LEN];
        assert!(matches!(AssetPartition::parse(&erased), Err(AssetPartitionError::BadMagic(_))));

        // Corrupted header CRC.
        let mut bad_hdr = valid.clone();
        bad_hdr[60] ^= 1;
        assert!(matches!(AssetPartition::parse(&bad_hdr), Err(AssetPartitionError::HeaderCrcMismatch { .. })));

        // Unsupported version (with recomputed header CRC).
        let mut bad_ver = valid.clone();
        bad_ver[4..6].copy_from_slice(&2u16.to_le_bytes());
        let hcrc = crc32fast::hash(&bad_ver[..60]);
        bad_ver[60..64].copy_from_slice(&hcrc.to_le_bytes());
        assert!(matches!(AssetPartition::parse(&bad_ver), Err(AssetPartitionError::UnsupportedVersion(2))));

        // Corrupted payload CRC.
        let mut bad_payload = valid.clone();
        bad_payload[HEADER_LEN] ^= 0x80;
        assert!(matches!(AssetPartition::parse(&bad_payload), Err(AssetPartitionError::PayloadCrcMismatch { .. })));
    }

    #[test]
    fn rejects_invalid_slot_descriptors() {
        let bad_flag = AssetPartition {
            display_slots: vec![DisplaySlot {
                encoding: SlotEncoding::Rgb565,
                flags: FLAG_MONO_GRADIENT,
                frame_count: 1,
                default_delay_ms: 0,
                frame_data: vec![0; RGB565_FRAME_LEN],
                frame_order: Vec::new(),
                delays_ms: Vec::new(),
            }],
            ..AssetPartition::default()
        };
        assert!(matches!(bad_flag.pack(), Err(AssetPartitionError::InvalidSlot { index: 0, .. })));

        let bad_order = AssetPartition {
            display_slots: vec![DisplaySlot {
                encoding: SlotEncoding::Mono,
                flags: 0,
                frame_count: 2,
                default_delay_ms: 100,
                frame_data: vec![0; 2 * MONO_FRAME_LEN],
                frame_order: vec![0, 2],
                delays_ms: Vec::new(),
            }],
            ..AssetPartition::default()
        };
        assert!(matches!(bad_order.pack(), Err(AssetPartitionError::InvalidSlot { index: 0, .. })));
    }
}
