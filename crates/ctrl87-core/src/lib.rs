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
//! - [`stage`]: the RAM loader the ROM runs, obtained from NationalChip's flash tool.
//! - [`xloader`]: the chip's USB boot ROM protocol, a [`api::Transport`] over USB.
//! - [`ops`]: whole operations (full dump, leaving the loader) with progress and cancellation.
//! - [`config`]: reading and writing live keyboard settings over the Ctrl87 CDC-ACM console.
//! - [`device`]: finding the keyboard and restarting it into the loader.
//! - [`profile`]: the CTRL87 as an [`api::KeyboardProfile`].
//! - [`udev`]: the Linux udev rules the keyboard needs.
//! - [`write`]: planning and executing flash writes (bank A, bank B, backup restore).
//! - [`assets`]: extracting display frames (PNG/APNG/GIF) and lighting tables (JSON) from vendor fw 1.13.
//! - [`asset_partition`]: versioned binary Bank B **Asset Partition** packer, parser, and validator.
//! - [`asset_library`]: portable local **Asset Library** directory, **Stock Backup** workflow, and manifest management.
//! - [`releases`]: listing and downloading Ctrl87 firmware releases from GitHub.

pub mod abin;
pub mod api;
pub mod asset_library;
pub mod asset_partition;
pub mod assets;
pub mod config;
pub mod device;
pub mod error;
pub mod flashmap;
pub mod key_layout;
pub mod mock;
pub mod ops;
pub mod profile;
pub mod releases;
pub mod spectrum;
pub mod stage;
pub mod udev;
pub mod write;
pub mod xloader;
pub use error::{Error, Result};
