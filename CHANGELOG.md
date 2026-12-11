# Changelog

All notable user-facing changes to Ctrl87 Flasher are documented here.
Each release section (`## [vX.Y.Z]`) is published automatically as the GitHub Release notes.

## [v1.1.1] - 2026-12-11

### Highlights

- **Show Firmware Version on `v0.56.0+`:** Updated `info` console version parsing to support both `; sysclk` and the trimmed `; stack` format, so the GTK Keyboard tab and `ctrl87 status` display the full firmware version (e.g. `M4 0.56.0 (RMK 0.9 + BLE)`).
- **Flatpak Backup Paths & `.sha256` Sidecars Fixed:**
  - Guided Setup now detects Flatpak and requires choosing real host folders via the portal instead of defaulting to the ephemeral sandbox `$HOME`.
  - Backup pickers now select a folder via the portal so both the `.bin` dump and its `.bin.sha256` checksum sidecar (plus Step 3 pre-write backups) sync reliably to your host disk.
- **Optional Pre-Write Backup:** Flashing now asks whether to save a verified 1 MiB backup to a folder first or flash without saving a new backup (faster single-read bootloader check + sector diffing).
- **Cleaner Asset Manager Layout:** Moved the `Open Library…`, `New Library…`, and `Extract from Stock…` buttons into their own row below `Local Asset Library` so the title and library path have full width.
- **CI Green on Rust 1.100:** Fixed new Clippy lints in core tests.

## [v1.1.0] - 2026-12-11

### Highlights

- **Bank B Asset Partition (`C87A` v1):** Pack and flash Lighting Tables, Key Labels, and custom 16 × 12 Display Slots into Bank B (`0x78000`–`0xED000`, up to 468 KiB) without touching Bank A firmware, Vial keymap storage, or BLE pairings.
- **Guided First-Time Setup Wizard & Asset Manager UI:** New GTK 4 / libadwaita guided setup flow (Stock Backup → stock asset extraction → combined Bank A + Bank B flash) and an Asset Manager tab with live 16 × 12 animated preview and Bank B budget meter.
- **Custom Media Importer:** Import PNG, APNG, GIF, and JPEG files into a local Asset Library with Fit/Crop scaling, Smooth/Nearest downscaling, RGB565/RGB888/Mono encoding, and frame-count reduction.
- **CLI Commands:** Added `ctrl87 pack`, `ctrl87 flash-assets`, `ctrl87 flash --assets`, `ctrl87 extract --library`, and `ctrl87 import-media`.
- **ROM Loader Exit Sector Moved to `0xED000`:** Keeps the entire 468 KiB Asset Partition untouched during read-only dumps and `leave-loader`.

## [v1.0.0] - 2026-11-30

### Highlights

- Initial release of `ctrl87-core`, `ctrl87` CLI, and `ctrl87-flasher` GTK 4 / libadwaita Flatpak bundle.
- Safe ROM X-Loader backup (`dump`), Bank A flashing (`flash` local or GitHub Releases), vendor Bank B install, full restore (never touching `0x0`–`0x2000`), and stock display/lighting extraction.
