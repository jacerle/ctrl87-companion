# Agent Guidelines

- **Checks:** Run `./scripts/check.sh` to run `fmt`, `clippy -D warnings`, and tests across all crates (automatically uses `org.gnome.Sdk//51` when GTK4/libadwaita headers are not installed on the host).
- **Releases:** When cutting a new release `vX.Y.Z`, follow [docs/releasing.md](docs/releasing.md).
