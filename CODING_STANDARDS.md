# Coding Standards

Judgement-call conventions for code review (mechanical formatting and lints are enforced by `Cargo.toml`, `rustfmt.toml`, and `./scripts/check.sh`).

- **Headless GTK logic seam:** Keep testable UI state, formatting, persistence, and preview logic in `crates/ctrl87-gtk/src/logic.rs` with zero GTK widget imports, and keep `window.rs` / `assets_view.rs` / `setup_dialog.rs` as thin widget wiring.
- **Core vs. UI boundary:** Put flash-format, asset-library, media, and hardware logic in `ctrl87-core` so both `ctrl87-cli` and `ctrl87-gtk` share one source of truth.
- **Non-destructive asset edits:** Store per-slot overrides (such as colour or playback speed) in `manifest.json` and apply them in `AssetLibrary::load_slot`, leaving extracted/imported source binaries untouched.
- **Flatpak sandbox safety:** Guard host filesystem assumptions (such as XDG portal paths under `/run/user/<uid>/doc/`) so both native and Flatpak builds degrade cleanly.
