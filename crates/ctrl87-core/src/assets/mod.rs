//! Asset extraction from vendor fw 1.13: display pictures/animations (PNG, APNG, GIF) and lighting tables/settings
//! (JSON).
//!
//! Sources are either the vendor update file (`c87_keyboard_0113.bin`, `ABIN` image at offset 0) or a 1 MiB flash dump
//! (fw 1.13 in bank B at `0x78000` or bank A at `0x2000`; a flash dump also includes the user's custom picture, GIF
//! frames, saved lighting settings, and custom key-lighting profiles from the settings area `0xF0000`–`0x100000`).
//!
//! All offsets and formats follow `docs/display-fw113.md` and `docs/lighting-fw113.md` in the Ctrl87 research repo.

pub mod display;
pub mod encode;
pub mod extractor;
pub mod lighting;
pub mod media;

use std::path::Path;

use crate::flashmap::{BANK_A_IMAGE, BANK_B, FLASH_SIZE, SECTOR};
use crate::{Error, Result};

/// fw 1.13's `ABIN` header, first 20 bytes: magic, header version 1, word `0x6A9925C3`, payload length `0x51964`,
/// payload CRC-32 `0x31E4E3F1`. The update file and bank B differ only in `bin_boot_ver` (`0x24`) and header CRC
/// (`0x3C`), so this prefix matches both.
pub const FW113_HEADER: [u8; 20] = [
    b'A', b'B', b'I', b'N', 0x01, 0x00, 0x00, 0x00, 0xC3, 0x25, 0x99, 0x6A, 0x64, 0x19, 0x05, 0x00, 0xF1, 0xE3, 0xE4,
    0x31,
];
/// fw 1.13 links its flash-resident part (including the `ABIN` header) at this address.
pub const LINK_BASE: u32 = 0x1300_2000;
const FW113_PAYLOAD_LEN: usize = 0x51964;
const FW113_PAYLOAD_CRC: u32 = 0x31E4_E3F1;
const ABIN_HEADER_LEN: usize = 0x40;

/// Settings sector (`0xF0000`): 64-byte append-log records (`RAM 0x2000C1C4`).
pub(crate) const SETTINGS_SECTOR: usize = 0xF0000;
/// Length of one general settings record.
pub(crate) const SETTINGS_LEN: usize = 0x40;

/// A validated source containing vendor fw 1.13 (either the standalone update file or a 1 MiB flash dump).
#[derive(Debug, Clone)]
pub struct Fw113Source<'a> {
    data: &'a [u8],
    base: usize,
    is_flash: bool,
}

impl<'a> Fw113Source<'a> {
    /// Parses `data` as either a 1 MiB flash dump (checking bank B then bank A) or a standalone fw 1.13 update file,
    /// and verifies the fw 1.13 payload CRC-32.
    pub fn parse(data: &'a [u8]) -> Result<Self> {
        let (base, is_flash) = if data.len() == FLASH_SIZE as usize {
            let banks = [BANK_B.start as usize, BANK_A_IMAGE.start as usize];
            let found = banks.into_iter().find(|&b| data.get(b..b + FW113_HEADER.len()) == Some(&FW113_HEADER));
            let Some(base) = found else {
                return Err(Error::Asset(
                    "flash dump does not contain vendor fw 1.13 in bank B (0x78000) or bank A (0x2000)".into(),
                ));
            };
            (base, true)
        } else if data.get(..FW113_HEADER.len()) == Some(&FW113_HEADER) {
            (0, false)
        } else {
            return Err(Error::Asset("source is neither vendor fw 1.13 nor a 1 MiB flash dump".into()));
        };

        let payload_start = base + ABIN_HEADER_LEN;
        let payload_end = payload_start + FW113_PAYLOAD_LEN;
        let Some(payload) = data.get(payload_start..payload_end) else {
            return Err(Error::Asset("vendor fw 1.13 image is truncated".into()));
        };
        let crc = crc32fast::hash(payload);
        if crc != FW113_PAYLOAD_CRC {
            return Err(Error::Asset(format!(
                "vendor fw 1.13 payload CRC mismatch: got {crc:#010x}, expected {FW113_PAYLOAD_CRC:#010x}"
            )));
        }
        Ok(Self { data, base, is_flash })
    }

    /// Byte offset of fw 1.13 inside the source buffer (`0` for an update file, `0x78000` or `0x2000` for a dump).
    #[must_use]
    pub const fn base_offset(&self) -> usize {
        self.base
    }

    /// The full 1 MiB flash dump, if this source was a flash dump.
    #[must_use]
    pub const fn flash(&self) -> Option<&'a [u8]> {
        if self.is_flash { Some(self.data) } else { None }
    }

    /// Reads `len` bytes at fw 1.13's linked address `addr` (`LINK_BASE + image_offset`).
    pub fn read(&self, addr: u32, len: usize) -> Result<&'a [u8]> {
        let rel = addr
            .checked_sub(LINK_BASE)
            .ok_or_else(|| Error::Asset(format!("address {addr:#010x} is below fw 1.13 base {LINK_BASE:#010x}")))?
            as usize;
        let start = self.base + rel;
        let end = start.checked_add(len).ok_or_else(|| Error::Asset("address overflow".into()))?;
        self.data
            .get(start..end)
            .ok_or_else(|| Error::Asset(format!("read of {len} bytes at {addr:#010x} out of range")))
    }

    /// Reads `count` little-endian `u32` words starting at fw 1.13 address `addr`.
    pub fn u32s(&self, addr: u32, count: usize) -> Result<Vec<u32>> {
        let bytes = self.read(addr, count * 4)?;
        Ok(bytes.chunks_exact(4).map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect())
    }
}

/// Offset (relative to `sector`) of the last non-`0xFF` record of `size` bytes in a 4 KiB append-log sector.
/// Records never straddle the sector end.
#[must_use]
pub(crate) fn last_record(flash: &[u8], sector: usize, size: usize) -> Option<usize> {
    let sector_len = SECTOR as usize;
    let mut last = None;
    let mut off = 0;
    while off + size <= sector_len {
        let rec = &flash[sector + off..sector + off + size];
        if rec.iter().any(|&b| b != 0xFF) {
            last = Some(off);
        }
        off += size;
    }
    last
}

/// Writes `bytes` to `path`, creating parent directories as needed.
pub(crate) fn write_file(path: &Path, bytes: &[u8]) -> Result<()> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)
            .map_err(|source| Error::Io { context: format!("creating {}", parent.display()), source })?;
    }
    std::fs::write(path, bytes).map_err(|source| Error::Io { context: format!("writing {}", path.display()), source })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::assets::display::{
        BGR_LEN, COLS, Frame, MONO_LEN, RGB565_LEN, ROWS, contact_sheet, decode_bgr, decode_mono, decode_rgb565,
        full_brightness, raster,
    };
    use crate::assets::encode::{encode_gif, encode_png};
    use crate::assets::lighting::GeneralSettings;

    #[test]
    fn rejects_invalid_sources() {
        assert!(Fw113Source::parse(b"not firmware").is_err());
        let blank_flash = vec![0xFFu8; FLASH_SIZE as usize];
        assert!(Fw113Source::parse(&blank_flash).is_err());

        // Right 20-byte header but bad CRC / truncated.
        let mut fake = vec![0u8; 0x60000];
        fake[..FW113_HEADER.len()].copy_from_slice(&FW113_HEADER);
        assert!(Fw113Source::parse(&fake).is_err());
    }

    #[test]
    fn decoders_match_fw113_formats() {
        // Mono: row 0 has col 0 and col 15 lit; row 11 has col 8 lit.
        let mut mono_raw = [0u8; MONO_LEN];
        mono_raw[0] = 0x01; // bit 0 -> col 0
        mono_raw[1] = 0x80; // bit 7 of byte 1 -> col 15
        mono_raw[23] = 0x01; // row 11, col 8
        let f = decode_mono(&mono_raw, [10, 20, 30]);
        assert_eq!(f.pixels[0][0], [10, 20, 30]);
        assert_eq!(f.pixels[0][15], [10, 20, 30]);
        assert_eq!(f.pixels[11][8], [10, 20, 30]);
        assert_eq!(f.lit_pixels(), 3);

        // BGR: pixel (0, 0) = [B=0x11, G=0x22, R=0x33].
        let mut bgr_raw = [0u8; BGR_LEN];
        bgr_raw[0] = 0x11;
        bgr_raw[1] = 0x22;
        bgr_raw[2] = 0x33;
        let f = decode_bgr(&bgr_raw);
        assert_eq!(f.pixels[0][0], [0x33, 0x22, 0x11]);
        assert_eq!(f.lit_pixels(), 1);

        // RGB565: 0xE318 (fw 1.13's default pink GIF pixel) -> R=0xE0, G=0x60, B=0xC0.
        let mut rgb565_raw = [0u8; RGB565_LEN];
        for chunk in rgb565_raw.chunks_exact_mut(2) {
            chunk.copy_from_slice(&0xE318u16.to_le_bytes());
        }
        let f = decode_rgb565(&rgb565_raw);
        assert_eq!(f.pixels[0][0], [0xE0, 0x60, 0xC0]);
        assert_eq!(f.lit_pixels(), ROWS * COLS);

        // full_brightness matches c87-display-images.py: [0x14, 0x1E, 0x28] -> [127, 191, 255].
        assert_eq!(full_brightness([0x14, 0x1E, 0x28]), [127, 191, 255]);
        assert_eq!(full_brightness([0, 0, 0]), [0, 0, 0]);
    }

    #[test]
    fn png_apng_and_gif_encoding() {
        let mut f1 = Frame { pixels: [[[0u8; 3]; COLS]; ROWS] };
        f1.pixels[0][0] = [255, 0, 0];
        let mut f2 = Frame { pixels: [[[0u8; 3]; COLS]; ROWS] };
        f2.pixels[0][1] = [0, 255, 0];

        let r1 = raster(&f1, 8, 1);
        let r2 = raster(&f2, 8, 1);
        assert_eq!((r1.width, r1.height), (16 * 8, 12 * 8));
        // Border pixel is BG (24,24,24), lit LED interior is red, unlit LED interior is OFF (40,40,40).
        assert_eq!(r1.get(0, 0), [24, 24, 24]);
        assert_eq!(r1.get(2, 2), [255, 0, 0]);
        assert_eq!(r1.get(10, 2), [40, 40, 40]);

        let sheet = contact_sheet(&[f1, f2], 2, 8, 1, 6);
        assert_eq!((sheet.width, sheet.height), (2 * (16 * 8 + 6), 12 * 8 + 6));

        let png = encode_png(&[&r1], None).unwrap();
        assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"));
        assert!(!png.windows(4).any(|w| w == b"acTL"));

        let apng = encode_png(&[&r1, &r2], Some(&[60, 60])).unwrap();
        assert!(apng.starts_with(b"\x89PNG\r\n\x1a\n"));
        assert!(apng.windows(4).any(|w| w == b"acTL"));
        assert!(apng.windows(4).any(|w| w == b"fdAT"));

        let gif = encode_gif(&[&r1, &r2], &[60, 60]).unwrap();
        assert!(gif.starts_with(b"GIF89a"));
    }

    #[test]
    fn append_log_and_settings_decoding() {
        let mut flash = vec![0xFFu8; 0x2000];
        assert_eq!(last_record(&flash, 0x1000, 0x40), None);
        flash[0x1000] = 0x00;
        flash[0x1080] = 0x00;
        assert_eq!(last_record(&flash, 0x1000, 0x40), Some(0x80));

        let mut rec = [0u8; SETTINGS_LEN];
        rec[2] = 1; // backlight mode
        rec[3] = 0x50; // backlight bri
        rec[7] = 0xFF; // fixed R
        rec[30] = 2; // display mode
        rec[31] = 0x28; // display bri
        rec[46] = 180; // sleep_seconds = 180
        rec[59] = 5; // gif_frame_count = 5
        rec[63] = 1; // key_labels_off = true
        let s = GeneralSettings::from_bytes(&rec);
        assert_eq!(s.backlight.mode, 1);
        assert_eq!(s.backlight.brightness, 0x50);
        assert_eq!(s.backlight.fixed_rgb, [0xFF, 0, 0]);
        assert_eq!(s.display.mode, 2);
        assert_eq!(s.display.brightness, 0x28);
        assert_eq!(s.sleep_seconds, 180);
        assert_eq!(s.gif_frame_count, 5);
        assert!(s.key_labels_off);
    }
}
