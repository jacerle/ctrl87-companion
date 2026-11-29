//! Whole operations over a [`Transport`], with progress and cancellation.

use std::ops::Range;

use crate::api::{CancelToken, Phase, Progress, Transport};
use crate::flashmap;
use crate::{Error, Result};

/// Bytes per `dump` call: progress and cancellation happen between calls.
const CHUNK: usize = 0x10000;

/// Reads `range`, reporting it as `phase`.
pub fn read<T: Transport + ?Sized>(
    transport: &mut T,
    range: Range<u32>,
    phase: Phase,
    progress: &mut dyn Progress,
    cancel: &CancelToken,
) -> Result<Vec<u8>> {
    flashmap::check_in_flash(&range, transport.flash_size())?;
    let mut out = vec![0; (range.end - range.start) as usize];
    progress.phase(phase, out.len() as u64);
    let mut offset = range.start;
    for (i, chunk) in out.chunks_mut(CHUNK).enumerate() {
        cancel.check()?;
        transport.dump(offset, chunk)?;
        offset += u32::try_from(chunk.len()).expect("chunk fits u32");
        progress.advance(((i * CHUNK) + chunk.len()) as u64);
    }
    Ok(out)
}

/// Reads the whole flash twice and returns it if both reads agree.
pub fn full_dump<T: Transport + ?Sized>(
    transport: &mut T,
    progress: &mut dyn Progress,
    cancel: &CancelToken,
) -> Result<Vec<u8>> {
    let all = 0..transport.flash_size();
    let first = read(transport, all.clone(), Phase::Read, progress, cancel)?;
    let second = read(transport, all, Phase::Verify, progress, cancel)?;
    if let Some(run) = flashmap::differing_sectors(0, &first, &second).into_iter().next() {
        return Err(Error::ReadMismatch(run));
    }
    Ok(first)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::NoProgress;
    use crate::flashmap::FLASH_SIZE;
    use crate::mock::MockLoader;

    fn device() -> MockLoader {
        MockLoader::new((0..FLASH_SIZE).map(|i| u8::try_from(i % 253).unwrap()).collect()).unwrap()
    }

    #[derive(Default)]
    struct Recorder(Vec<(Phase, u64)>, Vec<u64>);

    impl Progress for Recorder {
        fn phase(&mut self, phase: Phase, total: u64) {
            self.0.push((phase, total));
        }
        fn advance(&mut self, done: u64) {
            self.1.push(done);
        }
    }

    #[test]
    fn full_dump_reads_twice_with_progress() {
        let mut dev = device();
        let mut progress = Recorder::default();
        let dump = full_dump(&mut dev, &mut progress, &CancelToken::new()).unwrap();
        assert_eq!(dump, dev.flash());
        let total = u64::from(FLASH_SIZE);
        assert_eq!(progress.0, [(Phase::Read, total), (Phase::Verify, total)]);
        assert_eq!(progress.1.iter().filter(|&&d| d == total).count(), 2);
    }

    #[test]
    fn cancel_stops_between_chunks() {
        let cancel = CancelToken::new();
        cancel.cancel();
        assert!(matches!(full_dump(&mut device(), &mut NoProgress, &cancel), Err(Error::Cancelled)));
    }

    /// A link that corrupts one byte on the second read of the flash.
    struct Flaky {
        inner: MockLoader,
        reads: usize,
    }

    impl Transport for Flaky {
        fn flash_size(&self) -> u32 {
            self.inner.flash_size()
        }
        fn dump(&mut self, offset: u32, buf: &mut [u8]) -> Result<()> {
            self.inner.dump(offset, buf)?;
            self.reads += buf.len();
            if self.reads > FLASH_SIZE as usize && (offset..offset + 0x10000).contains(&0x5_0010) {
                buf[0x10] ^= 1;
            }
            Ok(())
        }
        fn download(&mut self, offset: u32, data: &[u8]) -> Result<()> {
            self.inner.download(offset, data)
        }
    }

    #[test]
    fn disagreeing_reads_name_the_sector() {
        let mut dev = Flaky { inner: device(), reads: 0 };
        let err = full_dump(&mut dev, &mut NoProgress, &CancelToken::new()).unwrap_err();
        assert!(matches!(err, Error::ReadMismatch(r) if r == (0x5_0000..0x5_1000)));
    }
}
