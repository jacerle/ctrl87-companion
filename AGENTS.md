# Agent Guidelines

- **Cargo:** Run `./scripts/cargo.sh <args>` for targeted cargo commands (sets `PATH` and uses `org.gnome.Sdk//51` automatically when GTK4/libadwaita headers are not installed on the host).
- **Checks:** Run `./scripts/check.sh` to run `fmt`, `clippy -D warnings`, and tests across all crates.
- **Releases:** When cutting a new release `vX.Y.Z`, follow [docs/releasing.md](docs/releasing.md).
