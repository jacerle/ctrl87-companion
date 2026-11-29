//! The crate-wide error type.

use std::ops::Range;

use crate::abin::AbinError;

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
}

/// `Result` with [`Error`].
pub type Result<T, E = Error> = std::result::Result<T, E>;
