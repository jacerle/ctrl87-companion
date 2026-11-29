//! An in-memory device for tests and for developing frontends without a keyboard (`--mock <dump.bin>`).

use std::ops::Range;

use crate::api::Transport;
use crate::flashmap::{self, FLASH_SIZE};
use crate::{Error, Result};

/// A [`Transport`] over an in-memory flash image. `download` erases whole sectors before programming, as the
/// X-Loader does, and every `download` range is recorded.
#[derive(Debug, Clone)]
pub struct MockLoader {
    flash: Vec<u8>,
    downloads: Vec<Range<u32>>,
}

impl MockLoader {
    /// A device whose flash holds `image`, a full flash dump.
    ///
    /// # Errors
    /// If the image is not exactly [`FLASH_SIZE`] bytes.
    pub fn new(image: Vec<u8>) -> Result<Self> {
        if image.len() != FLASH_SIZE as usize {
            return Err(Error::FlashSize { len: image.len(), expected: FLASH_SIZE });
        }
        Ok(Self { flash: image, downloads: Vec::new() })
    }

    /// The current flash contents.
    #[must_use]
    pub fn flash(&self) -> &[u8] {
        &self.flash
    }

    /// Every range passed to `download`, in order.
    #[must_use]
    pub fn downloads(&self) -> &[Range<u32>] {
        &self.downloads
    }

    fn range(&self, offset: u32, len: usize) -> Result<Range<u32>> {
        let size = self.flash_size();
        let end = u32::try_from(len).ok().and_then(|len| offset.checked_add(len));
        let range = offset..end.ok_or(Error::OutOfFlash { range: offset..u32::MAX, size })?;
        flashmap::check_in_flash(&range, size)?;
        Ok(range)
    }
}

impl Transport for MockLoader {
    fn flash_size(&self) -> u32 {
        FLASH_SIZE
    }

    fn dump(&mut self, offset: u32, buf: &mut [u8]) -> Result<()> {
        let range = self.range(offset, buf.len())?;
        buf.copy_from_slice(&self.flash[range.start as usize..range.end as usize]);
        Ok(())
    }

    fn download(&mut self, offset: u32, data: &[u8]) -> Result<()> {
        let range = self.range(offset, data.len())?;
        flashmap::check_aligned(&range)?;
        let sectors = &mut self.flash[range.start as usize..range.end as usize];
        sectors.fill(0xFF);
        sectors.copy_from_slice(data);
        self.downloads.push(range);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::abin::synthetic;
    use crate::flashmap::tests::flash_with;
    use crate::flashmap::{BANK_A, RESTORE, differing_sectors};

    fn erased() -> MockLoader {
        MockLoader::new(vec![0xFF; FLASH_SIZE as usize]).unwrap()
    }

    #[test]
    fn rejects_unaligned_and_out_of_flash_transfers() {
        let mut dev = erased();
        assert!(matches!(dev.download(0x3000, &[0; 0x800]), Err(Error::Unaligned(_))));
        assert!(matches!(dev.download(0xFF000, &[0; 0x2000]), Err(Error::OutOfFlash { .. })));
        assert!(matches!(dev.dump(0xFF800, &mut [0; 0x1000]), Err(Error::OutOfFlash { .. })));
        assert!(dev.downloads().is_empty());
        assert!(matches!(MockLoader::new(vec![0; 0x1000]), Err(Error::FlashSize { .. })));
    }

    #[test]
    fn download_replaces_whole_sectors() {
        let mut dev = erased();
        dev.download(0x3000, &[0x5A; 0x1000]).unwrap();
        assert!(dev.flash()[0x3000..0x4000].iter().all(|&b| b == 0x5A));
        assert!(dev.flash()[0x4000..0x5000].iter().all(|&b| b == 0xFF));
    }

    /// The restore strategy: read the device, write only the differing sectors, and end up with the backup.
    #[test]
    fn restoring_differing_sectors_reproduces_the_backup() {
        let backup = flash_with(Some(&synthetic(0x3000, 1)), Some(&synthetic(0x5000, 1)));
        let mut device = backup.clone();
        device[BANK_A.start as usize..0x5000].fill(0); // other firmware in bank A's first three sectors
        device[0xF2345] ^= 0x55; // a changed settings byte
        let mut dev = MockLoader::new(device).unwrap();

        let mut current = vec![0; (RESTORE.end - RESTORE.start) as usize];
        dev.dump(RESTORE.start, &mut current).unwrap();
        let wanted = &backup[RESTORE.start as usize..];
        let runs = differing_sectors(RESTORE.start, &current, wanted);
        for run in &runs {
            let data = &backup[run.start as usize..run.end as usize];
            flashmap::check_writable(run, dev.flash_size()).unwrap();
            dev.download(run.start, data).unwrap();
        }

        assert_eq!(dev.flash(), &backup[..]);
        assert_eq!(dev.downloads(), &[0x2000..0x5000, 0xF2000..0xF3000]);
    }
}
