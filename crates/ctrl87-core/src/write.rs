//! Writing flash: plan first, then execute.
//!
//! A [`WritePlan`] is computed from the current flash contents without touching the device. It says which sectors
//! change and which bank the bootloader will boot afterwards, so a frontend can show it before asking for
//! confirmation. [`execute`] writes only the sectors that differ and reads every written range back.
//!
//! Plans never touch the boot area (`0x0..0x2000`), and refuse results the bootloader would not boot.

use std::ops::Range;

use crate::abin;
use crate::api::{CancelToken, Phase, Progress, Transport};
use crate::flashmap::{self, BANK_A, BANK_A_IMAGE, BANK_B, BOOT_AREA, Bank, BootReport, FLASH_SIZE, RESTORE, SECTOR};
use crate::{Error, Result};

/// `bin_boot_ver` for vendor firmware installed in bank B: what the vendor's own update path gave it on the CTRL87, so
/// that any Ctrl87 image in bank A (whose `boot_ver` is at least 1) keeps booting.
pub const VENDOR_BANK_B_BOOT_VER: u32 = 1;
/// Bytes per `download` call: progress and cancellation happen between calls.
const CHUNK: u32 = 0x10000;

/// What a write will do.
#[derive(Debug, Clone)]
pub struct WritePlan {
    /// The flash contents after the write.
    pub after: Vec<u8>,
    /// Sector runs that differ from the current contents: what will be erased and programmed.
    pub runs: Vec<Range<u32>>,
    /// What the bootloader will do with [`after`](Self::after).
    pub boot: BootReport,
}

impl WritePlan {
    /// Bytes that will be erased and programmed.
    #[must_use]
    pub fn bytes(&self) -> u64 {
        self.runs.iter().map(|r| u64::from(r.end - r.start)).sum()
    }

    /// Whether the device already holds the result.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.runs.is_empty()
    }
}

/// Puts a Ctrl87 (or any ABIN) image into bank A, which must then be the bank that boots.
pub fn plan_bank_a(current: &[u8], image: &[u8]) -> Result<WritePlan> {
    let header = abin::parse(image)?;
    flashmap::check_fits(&header, &BANK_A_IMAGE, "bank A")?;
    let plan = plan_image(current, &image[..header.image_len()], BANK_A.start)?;
    if plan.boot.boots != Some(Bank::A) {
        return Err(Error::WouldNotBoot(
            "bank B's firmware has a higher boot_ver than this image, so the keyboard would keep booting bank B".into(),
        ));
    }
    Ok(plan)
}

/// Installs vendor firmware (the vendor's `.bin` update file, e.g. 1.13) into bank B, with `boot_ver` set to
/// [`VENDOR_BANK_B_BOOT_VER`], as the vendor's update path stores it. A bootable bank A keeps booting.
pub fn plan_vendor_bank_b(current: &[u8], update_file: &[u8]) -> Result<WritePlan> {
    let header = abin::parse(update_file)?;
    flashmap::check_fits(&header, &BANK_B, "bank B")?;
    let mut image = update_file[..header.image_len()].to_vec();
    abin::set_boot_ver(&mut image, VENDOR_BANK_B_BOOT_VER);
    let before = flashmap::boot_report(current).boots;
    let plan = plan_image(current, &image, BANK_B.start)?;
    if before == Some(Bank::A) && plan.boot.boots != Some(Bank::A) {
        return Err(Error::WouldNotBoot("bank A's image would no longer be the one that boots".into()));
    }
    Ok(plan)
}

/// Restores a full flash backup, except the boot area, which is never written.
pub fn plan_restore(current: &[u8], backup: &[u8]) -> Result<WritePlan> {
    check_flash_len(current)?;
    check_flash_len(backup)?;
    let mut after = current.to_vec();
    after[RESTORE.start as usize..].copy_from_slice(&backup[RESTORE.start as usize..]);
    finish(current, after, RESTORE)
}

/// Whether a backup's boot area differs from the device's. A restore leaves the device's boot area as it is.
#[must_use]
pub fn boot_area_differs(current: &[u8], backup: &[u8]) -> bool {
    let boot = BOOT_AREA.start as usize..BOOT_AREA.end as usize;
    current.get(boot.clone()) != backup.get(boot)
}

/// `image` at `offset`, the rest of its last sector erased.
fn plan_image(current: &[u8], image: &[u8], offset: u32) -> Result<WritePlan> {
    check_flash_len(current)?;
    let len =
        u32::try_from(image.len()).map_err(|_| Error::OutOfFlash { range: offset..u32::MAX, size: FLASH_SIZE })?;
    let region = flashmap::sector_align(&(offset..offset + len));
    let mut after = current.to_vec();
    let at = offset as usize;
    after[at..at + image.len()].copy_from_slice(image);
    after[at + image.len()..region.end as usize].fill(0xFF);
    finish(current, after, region)
}

fn finish(current: &[u8], after: Vec<u8>, region: Range<u32>) -> Result<WritePlan> {
    flashmap::check_writable(&region, FLASH_SIZE)?;
    let span = region.start as usize..region.end as usize;
    let runs = flashmap::differing_sectors(region.start, &current[span.clone()], &after[span]);
    let boot = flashmap::boot_report(&after);
    if boot.boots.is_none() {
        return Err(Error::WouldNotBoot("no bank would hold a valid image".into()));
    }
    Ok(WritePlan { after, runs, boot })
}

fn check_flash_len(data: &[u8]) -> Result<()> {
    if data.len() != FLASH_SIZE as usize {
        return Err(Error::FlashSize { len: data.len(), expected: FLASH_SIZE });
    }
    Ok(())
}

/// Erases and programs the plan's runs, then reads them back and compares. Cancellation stops between 64 KiB
/// chunks, never inside one; a cancelled write leaves the remaining runs as they were.
pub fn execute<T: Transport + ?Sized>(
    transport: &mut T,
    plan: &WritePlan,
    progress: &mut dyn Progress,
    cancel: &CancelToken,
) -> Result<()> {
    let chunks =
        || plan.runs.iter().flat_map(|r| (r.start..r.end).step_by(CHUNK as usize).map(|s| s..(s + CHUNK).min(r.end)));
    for chunk in chunks() {
        flashmap::check_writable(&chunk, transport.flash_size())?;
        debug_assert!(chunk.start.is_multiple_of(SECTOR));
    }
    let total = plan.bytes();

    progress.phase(Phase::Write, total);
    let mut done = 0;
    for chunk in chunks() {
        cancel.check()?;
        transport.download(chunk.start, &plan.after[chunk.start as usize..chunk.end as usize])?;
        done += u64::from(chunk.end - chunk.start);
        progress.advance(done);
    }

    progress.phase(Phase::Verify, total);
    let mut done = 0;
    let mut back = vec![0; CHUNK as usize];
    for chunk in chunks() {
        let len = (chunk.end - chunk.start) as usize;
        transport.dump(chunk.start, &mut back[..len])?;
        let want = &plan.after[chunk.start as usize..chunk.end as usize];
        if let Some(bad) = flashmap::differing_sectors(chunk.start, &back[..len], want).into_iter().next() {
            return Err(Error::VerifyFailed(bad));
        }
        done += len as u64;
        progress.advance(done);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::abin::synthetic;
    use crate::api::NoProgress;
    use crate::flashmap::tests::flash_with;
    use crate::mock::MockLoader;

    fn run(current: Vec<u8>, plan: &WritePlan) -> MockLoader {
        let mut dev = MockLoader::new(current).unwrap();
        execute(&mut dev, plan, &mut NoProgress, &CancelToken::new()).unwrap();
        assert_eq!(dev.flash(), plan.after);
        dev
    }

    #[test]
    fn bank_a_writes_only_changed_sectors_and_keeps_storage() {
        let old = synthetic(0x4000, 2);
        let mut current = flash_with(Some(&old), Some(&synthetic(0x5000, 1)));
        current[0x70000..0x70010].copy_from_slice(&[0x42; 16]); // RMK storage
        let mut new = old.clone();
        new[0x3000] ^= 0xFF; // one changed payload byte, in the image's third sector
        abin::seal(&mut new);

        let plan = plan_bank_a(&current, &new).unwrap();
        assert_eq!(plan.boot.boots, Some(Bank::A));
        // The header sector (new CRC) and the changed sector.
        assert_eq!(plan.runs, vec![0x2000..0x3000, 0x5000..0x6000]);
        let dev = run(current.clone(), &plan);
        assert_eq!(dev.flash()[0x70000..0x70010], [0x42; 16]);
    }

    #[test]
    fn bank_a_pads_the_last_sector_and_leaves_the_rest() {
        let current = flash_with(Some(&synthetic(0x8000, 2)), Some(&synthetic(0x5000, 1)));
        let plan = plan_bank_a(&current, &synthetic(0x1000, 2)).unwrap();
        // The new image ends at 0x3040; its last sector is padded with 0xFF. The old tail beyond it stays.
        assert!(plan.after[0x3040..0x4000].iter().all(|&b| b == 0xFF));
        assert_eq!(plan.after[0x4000..0xA040], current[0x4000..0xA040]);
    }

    #[test]
    fn bank_a_must_win_the_boot_choice() {
        let current = flash_with(Some(&synthetic(0x1000, 2)), Some(&synthetic(0x1000, 5)));
        assert!(matches!(plan_bank_a(&current, &synthetic(0x1000, 3)), Err(Error::WouldNotBoot(_))));
        assert!(plan_bank_a(&current, &synthetic(0x1000, 5)).is_ok(), "a tie boots bank A");
    }

    #[test]
    fn vendor_firmware_goes_to_bank_b_with_boot_ver_1() {
        let current = flash_with(Some(&synthetic(0x1000, 2)), None);
        let update = synthetic(0x5000, 0x0A99_25C3);
        let plan = plan_vendor_bank_b(&current, &update).unwrap();
        let banks = plan.boot.banks.as_ref().unwrap();
        assert_eq!(banks[1].image.as_ref().unwrap().boot_ver, VENDOR_BANK_B_BOOT_VER);
        assert_eq!(plan.boot.boots, Some(Bank::A));
        // Apart from boot_ver and the header CRC, the update file is stored as is.
        let stored = &plan.after[BANK_B.start as usize..BANK_B.start as usize + update.len()];
        let differing: Vec<usize> = (0..update.len()).filter(|&i| stored[i] != update[i]).collect();
        assert!(differing.iter().all(|i| (0x24..0x28).contains(i) || (0x3C..0x40).contains(i)), "{differing:x?}");
        run(current, &plan);
    }

    #[test]
    fn restore_never_writes_the_boot_area() {
        let backup = flash_with(Some(&synthetic(0x3000, 1)), Some(&synthetic(0x5000, 1)));
        let mut current = backup.clone();
        current[0x0100] ^= 1; // a different bootloader byte on the device
        current[0x2000..0x5000].fill(0);
        current[0xF2345] ^= 0x55;
        assert!(boot_area_differs(&current, &backup));
        let plan = plan_restore(&current, &backup).unwrap();
        assert_eq!(plan.runs, vec![0x2000..0x5000, 0xF2000..0xF3000]);
        let dev = run(current.clone(), &plan);
        assert_eq!(dev.flash()[0x0100], current[0x0100]);
        assert_eq!(dev.flash()[0x2000..], backup[0x2000..]);
    }

    #[test]
    fn restore_refuses_an_unbootable_result() {
        let current = flash_with(Some(&synthetic(0x1000, 1)), None);
        let empty = flash_with(None, None);
        assert!(matches!(plan_restore(&current, &empty), Err(Error::WouldNotBoot(_))));
        assert!(matches!(plan_restore(&current, &empty[..0x1000]), Err(Error::FlashSize { .. })));
    }

    /// A device whose program step loses one byte.
    struct BadFlash(MockLoader);

    impl Transport for BadFlash {
        fn flash_size(&self) -> u32 {
            self.0.flash_size()
        }
        fn dump(&mut self, offset: u32, buf: &mut [u8]) -> Result<()> {
            self.0.dump(offset, buf)
        }
        fn download(&mut self, offset: u32, data: &[u8]) -> Result<()> {
            let mut data = data.to_vec();
            data[0x10] = !data[0x10];
            self.0.download(offset, &data)
        }
    }

    #[test]
    fn verify_catches_a_bad_write() {
        let current = flash_with(Some(&synthetic(0x1000, 1)), Some(&synthetic(0x1000, 1)));
        let plan = plan_bank_a(&current, &synthetic(0x1800, 2)).unwrap();
        let mut dev = BadFlash(MockLoader::new(current).unwrap());
        let err = execute(&mut dev, &plan, &mut NoProgress, &CancelToken::new()).unwrap_err();
        assert!(matches!(err, Error::VerifyFailed(r) if r == (0x2000..0x3000)));
    }

    #[test]
    fn cancel_before_writing_writes_nothing() {
        let current = flash_with(Some(&synthetic(0x1000, 1)), None);
        let plan = plan_bank_a(&current, &synthetic(0x1800, 2)).unwrap();
        let mut dev = MockLoader::new(current).unwrap();
        let cancel = CancelToken::new();
        cancel.cancel();
        assert!(matches!(execute(&mut dev, &plan, &mut NoProgress, &cancel), Err(Error::Cancelled)));
        assert!(dev.downloads().is_empty());
    }
}
