//! Contracts between `ctrl87-core`, the device, and frontends.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::{Error, Result};

/// Raw access to the keyboard's SPI flash through a loader (the ROM X-Loader on hardware, [`MockLoader`] in tests).
///
/// Implementations do no policy: no boot-area guard, no read-back. Callers chunk large transfers themselves so that
/// they can report progress and honour cancellation between calls.
///
/// [`MockLoader`]: crate::mock::MockLoader
pub trait Transport {
    /// The flash size in bytes.
    fn flash_size(&self) -> u32;

    /// Reads `buf.len()` bytes starting at flash offset `offset`. The range must lie inside the flash; reads past the
    /// end are rejected, because the X-Loader silently returns stale data there.
    fn dump(&mut self, offset: u32, buf: &mut [u8]) -> Result<()>;

    /// Erases the 4 KiB sectors covering `offset..offset + data.len()` and programs `data` into them. Both ends must
    /// be sector-aligned. The device does not read back; callers verify with [`dump`](Self::dump).
    fn download(&mut self, offset: u32, data: &[u8]) -> Result<()>;
}

/// One keyboard model: how to find it, get it into its loader, and open and close a flash session.
///
/// The generic parts of this crate ([`Transport`], [`crate::ops`], [`crate::abin`]) work with any profile; a frontend
/// for another keyboard implements this trait.
pub trait KeyboardProfile {
    /// What is connected, as shown to the user.
    type State: std::fmt::Display;
    /// An open flash session.
    type Session: Transport;

    /// Finds the connected keyboard.
    fn detect(&self) -> Result<Self::State>;

    /// Restarts the keyboard into its loader, if it is not there already.
    fn enter_loader(&self, state: &Self::State) -> Result<()>;

    /// Opens a flash session with the keyboard in its loader.
    fn open_session(&self) -> Result<Self::Session>;

    /// Ends a session and restarts the keyboard into its firmware.
    fn close_session(&self, session: Self::Session) -> Result<()>;
}
/// What a long-running operation is currently doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Phase {
    /// Reading flash.
    Read,
    /// Erasing and programming flash.
    Write,
    /// Reading back what was written and comparing it.
    Verify,
}

/// Receives progress from a long-running operation. Called on the operation's own thread.
pub trait Progress {
    /// A new phase begins; `total` is its size in bytes.
    fn phase(&mut self, phase: Phase, total: u64);

    /// `done` bytes of the current phase are finished (cumulative, not a delta).
    fn advance(&mut self, done: u64);
}

/// A [`Progress`] that ignores everything.
#[derive(Debug, Default, Clone, Copy)]
pub struct NoProgress;

impl Progress for NoProgress {
    fn phase(&mut self, _: Phase, _: u64) {}
    fn advance(&mut self, _: u64) {}
}

/// Stops a long-running operation from another thread. Operations check it between transfers, so they stop at a
/// safe point: never in the middle of a sector erase and program.
#[derive(Debug, Default, Clone)]
pub struct CancelToken(Arc<AtomicBool>);

impl CancelToken {
    /// A token that is not cancelled.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Asks every operation holding a clone of this token to stop.
    pub fn cancel(&self) {
        self.0.store(true, Ordering::Relaxed);
    }

    /// Whether [`cancel`](Self::cancel) was called.
    #[must_use]
    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }

    /// `Err(Error::Cancelled)` once cancelled, for `?` at an operation's safe points.
    pub fn check(&self) -> Result<()> {
        if self.is_cancelled() { Err(Error::Cancelled) } else { Ok(()) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancel_reaches_clones() {
        let token = CancelToken::new();
        let worker = token.clone();
        assert!(worker.check().is_ok());
        token.cancel();
        assert!(matches!(worker.check(), Err(Error::Cancelled)));
    }
}
