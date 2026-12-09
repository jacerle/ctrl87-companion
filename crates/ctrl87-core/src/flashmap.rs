//! The CTRL87's 1 MiB SPI NOR flash (Puya P25Q80L): layout, write guards, and the bootloader's bank choice.
//!
//! Offsets follow the Ctrl87 research repo's `docs/flash-map.md`. All ranges are flash offsets, end exclusive.

use std::ops::Range;

use crate::abin::{self, AbinError, Header};
use crate::{Error, Result};

/// The flash size.
pub const FLASH_SIZE: u32 = 0x10_0000;
/// The erase unit: the loader's `download` erases whole sectors.
pub const SECTOR: u32 = 0x1000;

/// The bootloader (`BINH`).
pub const BINH: Range<u32> = 0x0000..0x1000;
/// The boot environment (`BENV`): the two bank offsets and a CRC-32.
pub const BENV: Range<u32> = 0x1000..0x2000;
/// `BINH` and `BENV`. The bootloader has no recovery mode, so this crate never writes here.
pub const BOOT_AREA: Range<u32> = 0x0000..0x2000;

/// Bank A: the factory image, replaced by Ctrl87 firmware.
pub const BANK_A: Range<u32> = 0x2000..0x78000;
/// The end of bank A that Ctrl87 firmware writes itself when it runs from bank A: battery and backlight sectors,
/// then RMK's storage (keymap, Vial settings) at `0x70000`. A bank-A image must end before it.
pub const BANK_A_STORAGE: Range<u32> = 0x6E000..0x78000;
/// Where a bank-A image may go.
pub const BANK_A_IMAGE: Range<u32> = BANK_A.start..BANK_A_STORAGE.start;
/// Bank B (`0x78000`–`0xEE000`, 472 KiB): holds the Asset Partition (`0x78000`–`0xED000`, 468 KiB) and the
/// permanently reserved ROM-loader exit scratch sector (`0xED000`–`0xEE000`, 4 KiB). On a stock keyboard it holds
/// vendor firmware 1.13 (`0x78000`–`0xC99A4`) with the tail erased.
pub const BANK_B: Range<u32> = 0x78000..0xEE000;
/// The Asset Partition inside Bank B (`0x78000`–`0xED000`, 468 KiB = 117 sectors).
pub const ASSET_PARTITION: Range<u32> = 0x78000..0xED000;
/// Final 4 KiB sector of Bank B (`0xED000`–`0xEE000`), permanently reserved as the ROM-loader exit scratch sector.
/// The X-Loader's boot mode persists until a `download`, so a read-only session ends by rewriting this erased sector
/// with `0xFF` without touching any user assets in [`ASSET_PARTITION`].
pub const LOADER_EXIT_SECTOR: Range<u32> = 0xED000..0xEE000;
/// The vendor's `EasyFlash` key-value store (BLE pairing data).
pub const KV_STORE: Range<u32> = 0xEE000..0xF0000;
/// The vendor's settings records, one sector per type (general, keymap layers, per-key RGB, battery).
pub const SETTINGS: Range<u32> = 0xF0000..0xFC000;
/// Display mode 4: the user's custom picture, an append log of `0x180`-byte records.
pub const CUSTOM_PICTURE: Range<u32> = 0xFC000..0xFD000;
/// Display mode 5: the user's GIF, up to 32 frames of `0x180` bytes.
pub const GIF_FRAMES: Range<u32> = 0xFD000..FLASH_SIZE;
/// What a backup restore writes: everything but the boot area.
pub const RESTORE: Range<u32> = BOOT_AREA.end..FLASH_SIZE;

const BENV_MAGIC: [u8; 4] = *b"BENV";
const BENV_CRC: usize = 0xFFC;

/// Fails unless `range` lies inside a flash of `size` bytes.
pub fn check_in_flash(range: &Range<u32>, size: u32) -> Result<()> {
    if range.start > range.end || range.end > size {
        return Err(Error::OutOfFlash { range: range.clone(), size });
    }
    Ok(())
}

/// Fails unless both ends of `range` are on sector boundaries.
pub fn check_aligned(range: &Range<u32>) -> Result<()> {
    if !range.start.is_multiple_of(SECTOR) || !range.end.is_multiple_of(SECTOR) {
        return Err(Error::Unaligned(range.clone()));
    }
    Ok(())
}

/// The guard every write passes: inside the flash, sector-aligned, and clear of the boot area.
pub fn check_writable(range: &Range<u32>, size: u32) -> Result<()> {
    check_in_flash(range, size)?;
    check_aligned(range)?;
    if range.start < BOOT_AREA.end && range.end > BOOT_AREA.start {
        return Err(Error::BootArea(range.clone()));
    }
    Ok(())
}

/// The smallest sector-aligned range covering `range`: what a `download` of it actually erases.
#[must_use]
pub fn sector_align(range: &Range<u32>) -> Range<u32> {
    range.start / SECTOR * SECTOR..range.end.div_ceil(SECTOR) * SECTOR
}

/// Fails unless an image with this header fits in `slot`.
pub fn check_fits(header: &Header, slot: &Range<u32>, region: &'static str) -> Result<()> {
    let capacity = slot.end - slot.start;
    let len = header.image_len();
    if len > capacity as usize {
        return Err(Error::DoesNotFit { region, len, capacity });
    }
    Ok(())
}

/// Sectors (merged into runs) where `current` and `wanted` differ. Both are the same flash range starting at the
/// sector-aligned offset `base`; a short last sector counts as a whole one.
///
/// # Panics
/// If the lengths differ or `base` is not sector-aligned.
#[must_use]
pub fn differing_sectors(base: u32, current: &[u8], wanted: &[u8]) -> Vec<Range<u32>> {
    assert_eq!(current.len(), wanted.len(), "compared ranges differ in length");
    assert_eq!(base % SECTOR, 0, "base is not sector-aligned");
    let mut runs: Vec<Range<u32>> = Vec::new();
    let mut start = base;
    for (cur, want) in current.chunks(SECTOR as usize).zip(wanted.chunks(SECTOR as usize)) {
        let end = start + SECTOR;
        if cur != want {
            match runs.last_mut() {
                Some(run) if run.end == start => run.end = end,
                _ => runs.push(start..end),
            }
        }
        start = end;
    }
    runs
}

/// The boot environment: where the bootloader looks for the two banks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Benv {
    /// Bank A's flash offset (`0x2000` on the CTRL87).
    pub bank_a: u32,
    /// Bank B's flash offset (`0x78000` on the CTRL87).
    pub bank_b: u32,
}

impl Benv {
    /// Parses the 4 KiB `BENV` sector; `None` if its magic or CRC is wrong (the bootloader then hangs).
    #[must_use]
    pub fn parse(sector: &[u8]) -> Option<Self> {
        let sector = sector.get(..SECTOR as usize)?;
        let word = |off: usize| u32::from_le_bytes([sector[off], sector[off + 1], sector[off + 2], sector[off + 3]]);
        if sector[..4] != BENV_MAGIC || crc32fast::hash(&sector[..BENV_CRC]) != word(BENV_CRC) {
            return None;
        }
        Some(Self { bank_a: word(0x08), bank_b: word(0x0C) })
    }
}

/// One of the two firmware banks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Bank {
    /// Bank A, at `0x2000`.
    A,
    /// Bank B, at `0x78000`.
    B,
}

/// One bank as the bootloader sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BankImage {
    /// Which bank.
    pub bank: Bank,
    /// Its flash offset, from `BENV`.
    pub offset: u32,
    /// Its image's header, or why the bootloader rejects it.
    pub image: Result<Header, AbinError>,
}

/// What the bootloader would do with a flash image.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BootReport {
    /// Both banks; `None` if `BENV` is invalid.
    pub banks: Option<[BankImage; 2]>,
    /// The bank it boots; `None` if it hangs (bad `BENV` or no valid bank).
    pub boots: Option<Bank>,
}

/// Mirrors the bootloader's bank choice on a full flash image: it boots the valid bank with the higher
/// `bin_boot_ver`, bank A on a tie.
#[must_use]
pub fn boot_report(flash: &[u8]) -> BootReport {
    let Some(benv) = flash.get(BENV.start as usize..).and_then(Benv::parse) else {
        return BootReport { banks: None, boots: None };
    };
    let bank = |bank, offset: u32| BankImage {
        bank,
        offset,
        image: abin::parse(flash.get(offset as usize..).unwrap_or_default()),
    };
    let banks = [bank(Bank::A, benv.bank_a), bank(Bank::B, benv.bank_b)];
    let boots = match (&banks[0].image, &banks[1].image) {
        (Ok(a), Ok(b)) if b.boot_ver > a.boot_ver => Some(Bank::B),
        (Ok(_), _) => Some(Bank::A),
        (Err(_), Ok(_)) => Some(Bank::B),
        (Err(_), Err(_)) => None,
    };
    BootReport { banks: Some(banks), boots }
}

/// Human-readable flash region label for a sector offset.
#[must_use]
pub fn region_name(offset: u32) -> &'static str {
    [
        (BANK_A_STORAGE, "bank A, Ctrl87 firmware storage"),
        (BANK_A, "bank A"),
        (ASSET_PARTITION, "Asset Partition"),
        (LOADER_EXIT_SECTOR, "Loader exit scratch"),
        (BANK_B, "bank B"),
        (KV_STORE, "vendor key-value store (BLE pairing)"),
        (SETTINGS, "vendor settings"),
        (CUSTOM_PICTURE, "custom display picture"),
        (GIF_FRAMES, "display GIF frames"),
    ]
    .into_iter()
    .find(|(range, _)| range.contains(&offset))
    .map_or("", |(_, name)| name)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::abin::synthetic;

    /// An erased flash with a valid `BENV`, and the given images in banks A and B.
    pub(crate) fn flash_with(a: Option<&[u8]>, b: Option<&[u8]>) -> Vec<u8> {
        let mut flash = vec![0xFF; FLASH_SIZE as usize];
        let benv = &mut flash[BENV.start as usize..BENV.end as usize];
        benv.fill(0);
        benv[..4].copy_from_slice(&BENV_MAGIC);
        benv[4..8].copy_from_slice(&1u32.to_le_bytes());
        benv[8..12].copy_from_slice(&BANK_A.start.to_le_bytes());
        benv[12..16].copy_from_slice(&BANK_B.start.to_le_bytes());
        let crc = crc32fast::hash(&benv[..BENV_CRC]);
        benv[BENV_CRC..].copy_from_slice(&crc.to_le_bytes());
        for (img, at) in [(a, BANK_A.start), (b, BANK_B.start)] {
            if let Some(img) = img {
                flash[at as usize..at as usize + img.len()].copy_from_slice(img);
            }
        }
        flash
    }

    #[test]
    fn write_guard() {
        let size = FLASH_SIZE;
        assert!(check_writable(&BANK_A, size).is_ok());
        assert!(check_writable(&RESTORE, size).is_ok());
        assert!(matches!(check_writable(&(0x1000..0x3000), size), Err(Error::BootArea(_))));
        assert!(matches!(check_writable(&(0x0..0x1000), size), Err(Error::BootArea(_))));
        assert!(matches!(check_writable(&(0x2000..0x2800), size), Err(Error::Unaligned(_))));
        assert!(matches!(check_writable(&(0xFF000..0x101000), size), Err(Error::OutOfFlash { .. })));
    }

    #[test]
    fn sector_align_covers_the_range() {
        assert_eq!(sector_align(&(0x2010..0x3001)), 0x2000..0x4000);
        assert_eq!(sector_align(&(0x2000..0x3000)), 0x2000..0x3000);
    }

    #[test]
    fn bank_a_image_must_end_before_firmware_storage() {
        let max = (BANK_A_IMAGE.end - BANK_A_IMAGE.start) as usize;
        let fits = abin::parse(&synthetic(u32::try_from(max - abin::HEADER_LEN).unwrap(), 1)).unwrap();
        assert!(check_fits(&fits, &BANK_A_IMAGE, "bank A").is_ok());
        let over = abin::parse(&synthetic(u32::try_from(max - abin::HEADER_LEN + 1).unwrap(), 1)).unwrap();
        assert!(matches!(check_fits(&over, &BANK_A_IMAGE, "bank A"), Err(Error::DoesNotFit { .. })));
    }

    #[test]
    fn differing_sectors_merges_adjacent_runs() {
        let current = vec![0u8; 0x5800];
        let mut wanted = current.clone();
        wanted[0x10] = 1; // sector 0
        wanted[0x1FFF] = 1; // sector 1
        wanted[0x4000] = 1; // sector 4
        wanted[0x57FF] = 1; // short sector 5
        assert_eq!(differing_sectors(0x2000, &current, &wanted), vec![0x2000..0x4000, 0x6000..0x8000]);
        assert_eq!(differing_sectors(0x2000, &current, &current), Vec::new());
    }

    #[test]
    fn benv_rejects_bad_crc() {
        let mut flash = flash_with(None, None);
        let sector = &mut flash[BENV.start as usize..BENV.end as usize];
        assert_eq!(Benv::parse(sector), Some(Benv { bank_a: 0x2000, bank_b: 0x78000 }));
        sector[8] ^= 1;
        assert_eq!(Benv::parse(sector), None);
    }

    #[test]
    fn boot_choice_matches_bootloader() {
        let low = synthetic(0x800, 1);
        let high = synthetic(0x800, 2);
        let boots = |a: Option<&[u8]>, b: Option<&[u8]>| boot_report(&flash_with(a, b)).boots;
        assert_eq!(boots(Some(&low), Some(&low)), Some(Bank::A), "tie goes to A");
        assert_eq!(boots(Some(&low), Some(&high)), Some(Bank::B));
        assert_eq!(boots(Some(&high), Some(&low)), Some(Bank::A));
        assert_eq!(boots(None, Some(&low)), Some(Bank::B));
        assert_eq!(boots(None, None), None);

        let mut no_benv = flash_with(Some(&low), Some(&low));
        no_benv[BENV.start as usize] = 0;
        assert_eq!(boot_report(&no_benv), BootReport { banks: None, boots: None });
    }

    #[test]
    fn region_name_maps_asset_partition_and_loader_exit_sector() {
        assert_eq!(region_name(0x02000), "bank A");
        assert_eq!(region_name(0x70000), "bank A, Ctrl87 firmware storage");
        assert_eq!(region_name(0x78000), "Asset Partition");
        assert_eq!(region_name(0xEC000), "Asset Partition");
        assert_eq!(region_name(0xED000), "Loader exit scratch");
        assert_eq!(region_name(0xEE000), "vendor key-value store (BLE pairing)");
    }
}
