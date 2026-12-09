//! The crate-wide error type.

use std::ops::Range;

use crate::abin::AbinError;
use crate::asset_partition::AssetPartitionError;

/// Everything that can go wrong in `ctrl87-core`.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// The operation was stopped through its [`CancelToken`](crate::api::CancelToken).
    #[error("cancelled")]
    Cancelled,
    /// The file is not an image the bootloader would boot.
    #[error("invalid ABIN image: {0}")]
    Abin(#[from] AbinError),
    /// Invalid Bank B Asset Partition.
    #[error("invalid asset partition: {0}")]
    AssetPartition(#[from] AssetPartitionError),
    /// A write range does not start and end on 4 KiB sector boundaries.
    #[error("range {:#x}..{:#x} is not aligned to 4 KiB sectors", .0.start, .0.end)]
    Unaligned(Range<u32>),
    /// A range reaches past the end of the flash.
    #[error("range {:#x}..{:#x} is outside the {size:#x}-byte flash", .range.start, .range.end)]
    OutOfFlash {
        /// The offending range.
        range: Range<u32>,
        /// The flash size in bytes.
        size: u32,
    },
    /// A write would touch the bootloader (`BINH`) or its environment (`BENV`). The bootloader has no recovery mode,
    /// so this crate never writes there.
    #[error("range {:#x}..{:#x} overlaps the boot area 0x0..0x2000, which is never written", .0.start, .0.end)]
    BootArea(Range<u32>),
    /// An image is larger than the flash region it is meant for.
    #[error("the {len:#x}-byte image does not fit in {region} ({capacity:#x} bytes)")]
    DoesNotFit {
        /// The region's name.
        region: &'static str,
        /// The image length in bytes.
        len: usize,
        /// The region's capacity in bytes.
        capacity: u32,
    },
    /// A flash dump does not have the flash's size.
    #[error("the dump is {len:#x} bytes; a CTRL87 flash dump is {expected:#x}")]
    FlashSize {
        /// The dump's length in bytes.
        len: usize,
        /// The flash size in bytes.
        expected: u32,
    },
    /// No X-Loader (`a700:0002`) is connected.
    #[error("no keyboard in loader mode (a700:0002) found")]
    NoLoader,
    /// More than one CTRL87 (in any mode) is connected.
    #[error("more than one CTRL87 is connected; connect only the one to work on")]
    SeveralDevices,
    /// No keyboard to restart into the loader: the user has to enter it by hand.
    #[error("no CTRL87 found to restart into the loader. {}", crate::device::MANUAL_ENTRY)]
    ManualLoaderEntry,
    /// The sector used to leave the loader cleanly is not erased on this keyboard, so it is not rewritten.
    #[error("flash sector 0xED000 is in use on this keyboard; leave the loader by unplugging it and switching it off")]
    ExitSectorInUse,
    /// What was read back after a write differs from what was written.
    #[error("verification failed: {:#x}..{:#x} does not hold what was written", .0.start, .0.end)]
    VerifyFailed(Range<u32>),
    /// The bootloader would not boot the intended firmware after this write; nothing was written.
    #[error("refusing to write: {0}")]
    WouldNotBoot(String),
    /// The OS refused access to a USB device; on Linux the udev rules are missing.
    #[error("no permission to open the USB device {0}; install the udev rules")]
    UsbPermission(String),
    /// A USB operation failed.
    #[error("USB: {0}")]
    Usb(String),
    /// The device did not answer in time.
    #[error("timed out waiting for {0}")]
    Timeout(String),
    /// The device answered something the protocol does not allow at this point.
    #[error("unexpected answer from the loader: {0}")]
    Protocol(String),
    /// The device reported a failure (`FAIL` and its reason).
    #[error("the loader reported a failure: {0}")]
    DeviceFailed(String),
    /// Two reads of the same range differ: the USB link or the flash is unreliable.
    #[error("two reads of {:#x}..{:#x} differ", .0.start, .0.end)]
    ReadMismatch(Range<u32>),
    /// The stage loader could not be obtained or is not the expected one.
    #[error("stage loader: {0}")]
    StageLoader(String),
    /// Asset extraction failed (source does not contain vendor fw 1.13, or encoding failed).
    #[error("assets: {0}")]
    Asset(String),
    /// Fetching or validating a firmware release failed.
    #[error("release: {0}")]
    Release(String),
    /// File system I/O.
    #[error("{context}: {source}")]
    Io {
        /// What was being done, usually with the path.
        context: String,
        /// The underlying error.
        source: std::io::Error,
    },
}

/// `Result` with [`Error`].
pub type Result<T, E = Error> = std::result::Result<T, E>;
