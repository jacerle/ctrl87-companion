# Agent Guidelines

- **Cargo:** Build/test with `./scripts/cargo.sh <args>` (runs inside `org.gnome.Sdk//51` when host GTK4 headers are absent, without D-Bus/USB). Run built binaries (`target/debug/ctrl87-flasher`, `target/debug/ctrl87`) directly on the host.
- **Checks:** Run `./scripts/check.sh` to run `fmt`, `clippy -D warnings`, tests, and AppStream validation across all crates.
- **UI verification:** After GTK layout or CSS changes, run `./scripts/screenshot.sh --all` (or pass a page: `keyboard`, `flash`, `configuration`, `assets`) to validate CSS and capture offscreen light/dark screenshots (`target/screenshots/`).
- **Firmware protocol & edits:** When reading or modifying sibling firmware in `../Ctrl87/ctrl87/`, read `../Ctrl87/ctrl87/AGENTS.md` first (container build command, Bank A XIP ceiling, and flashing safety rules), then check `../Ctrl87/ctrl87/firmware/src/app/` and `docs/layout.md`.
- **Transports & spectrum:** USB CDC-ACM + 2.4 GHz `AA C0`/`AA C1` hidraw live in `crates/ctrl87-core/src/device.rs`; live audio spectrum engine in `crates/ctrl87-core/src/spectrum.rs`; GNOME Shell Quick Settings extension in `gnome-extension/` (`install.sh`).
- **Releases:** When cutting a new release `vX.Y.Z`, follow [docs/releasing.md](docs/releasing.md).
