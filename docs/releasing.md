# Release Checklist

When cutting a new release `vX.Y.Z` (`X.Y.Z` must be valid Cargo SemVer `MAJOR.MINOR.PATCH[-pre]` and strictly greater than the latest `<release>` in `metainfo.xml` for `appstreamcli` and Flatpak upgrade ordering):

1. **Write human-readable release notes in `CHANGELOG.md`:** Add a `## [vX.Y.Z] - YYYY-MM-DD` section at the top summarizing the user-facing highlights since the previous release (plain language, not raw commit logs). `.github/workflows/release.yml` extracts this section automatically for the GitHub Release page.
2. **Bump versions in sync:** Update `[workspace.package].version` in `Cargo.toml`, refresh `Cargo.lock` with `./scripts/cargo.sh update --workspace`, and add a `<release version="X.Y.Z" date="YYYY-MM-DD" />` entry to `crates/ctrl87-gtk/data/io.github.jacerle.Ctrl87Companion.metainfo.xml`. (`.github/workflows/release.yml` enforces all three against the tag.)
3. **Verify checks:** Run `./scripts/check.sh` (enforces headless `logic.rs`, `cargo fmt --all --check`, `clippy --locked`, `test --locked`, and AppStream validation, using `org.gnome.Sdk//51` when host GTK4 headers are absent).
4. **Tag & push:** Create an annotated tag `git tag -a vX.Y.Z -m "Ctrl87 Companion vX.Y.Z"` and push `main` and `vX.Y.Z`.
5. **Verify release publication:** Confirm the GitHub Actions `Release` run succeeds and all release assets are attached (`gh run list --limit 3` and `gh release view vX.Y.Z`).

## Release Assets

The release workflow publishes:
- `ctrl87-vX.Y.Z-x86_64-linux.tar.gz` (+ `.sha256`) — standalone `ctrl87` CLI binary and udev rules.
- `ctrl87-companion-vX.Y.Z-x86_64.flatpak` (+ `.sha256`) — GTK 4 / libadwaita desktop app bundle.
- `ctrl87-spectrum-vX.Y.Z.shell-extension.zip` (+ `.sha256`) — GNOME Shell Quick Settings extension. Install with `gnome-extensions install --force ctrl87-spectrum-vX.Y.Z.shell-extension.zip` (requires the `ctrl87` CLI binary on `PATH` or in `~/.local/bin/ctrl87`).
