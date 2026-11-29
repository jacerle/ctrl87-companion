//! Backup, asset extraction and flashing for the Focus Lab CTRL87.
//!
//! This crate holds all logic; frontends (the `ctrl87` CLI, the GTK app, or your own) only drive it. The API is
//! blocking: run long operations on a worker thread, report through [`api::Progress`], and stop them with
//! [`api::CancelToken`].
//!
//! - [`abin`]: the vendor's `ABIN` firmware image format, checked the way the bootloader checks it.
//! - [`flashmap`]: the 1 MiB SPI flash layout, write guards, and the bootloader's bank choice.
//! - [`api`]: the contracts between this crate, the device, and frontends.
//! - [`mock`]: an in-memory device for tests and hardware-free frontend development.

pub mod abin;
pub mod api;
pub mod error;
pub mod flashmap;
pub mod mock;

pub use error::{Error, Result};
