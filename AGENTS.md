# Agent Guidelines

- **Cargo:** Run `./scripts/cargo.sh <args>` for targeted cargo commands (sets `PATH` and uses `org.gnome.Sdk//51` automatically when GTK4/libadwaita headers are not installed on the host).
- **Checks:** Run `./scripts/check.sh` to run `fmt`, `clippy -D warnings`, tests, and AppStream validation across all crates.
- **UI verification:** After GTK layout or CSS changes, run `./scripts/screenshot.sh` to validate CSS and capture offscreen light/dark screenshots (`target/screenshots/`).
- **Releases:** When cutting a new release `vX.Y.Z`, follow [docs/releasing.md](docs/releasing.md).
