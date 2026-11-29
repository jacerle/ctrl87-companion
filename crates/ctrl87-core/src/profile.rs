//! The Focus Lab CTRL87 as a [`KeyboardProfile`].

use crate::Result;
use crate::api::KeyboardProfile;
use crate::device::{self, DeviceState};
use crate::ops;
use crate::stage::StageSource;
use crate::xloader::{UsbPipe, XLoader};

/// The CTRL87: vendor or Ctrl87 firmware, flashed through the chip's ROM loader with `S`'s stage loader.
#[derive(Debug, Clone)]
pub struct Ctrl87<S> {
    stage: S,
}

impl<S: StageSource> Ctrl87<S> {
    /// A profile whose sessions use the stage loader from `stage`.
    pub fn new(stage: S) -> Self {
        Self { stage }
    }
}

impl<S: StageSource> KeyboardProfile for Ctrl87<S> {
    type State = DeviceState;
    type Session = XLoader<UsbPipe>;

    fn detect(&self) -> Result<DeviceState> {
        device::detect()
    }

    fn enter_loader(&self, state: &DeviceState) -> Result<()> {
        device::enter_loader(state)
    }

    fn open_session(&self) -> Result<Self::Session> {
        let loader = self.stage.load()?;
        XLoader::start(UsbPipe::open()?, &loader)
    }

    /// Clears boot mode 3 if nothing was written (see [`ops::clear_boot_mode`]), then resets the chip, which then
    /// boots its firmware.
    fn close_session(&self, mut session: Self::Session) -> Result<()> {
        if !session.boot_mode_cleared() {
            ops::clear_boot_mode(&mut session)?;
        }
        session.reboot()
    }
}
