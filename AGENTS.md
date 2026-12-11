# Agent Guidelines

## Release Checklist

When cutting a new release `vX.Y.Z`:

1. **Write human-readable release notes in `CHANGELOG.md`:** Add a `## [vX.Y.Z] - YYYY-MM-DD` section at the top summarizing the user-facing highlights since the previous release (plain language, not raw commit logs). `.github/workflows/release.yml` extracts this section automatically for the GitHub Release page.
2. **Bump versions in sync:** Update `[workspace.package].version` in `Cargo.toml`, refresh `Cargo.lock` (all three workspace crates), and add a `<release version="X.Y.Z" date="YYYY-MM-DD" />` entry to `crates/ctrl87-gtk/data/io.github.jacerle.Ctrl87Flasher.metainfo.xml`.
3. **Verify checks:** Run `cargo fmt --all --check`, `RUSTFLAGS="-D warnings" cargo clippy --workspace --all-targets`, and `cargo test --workspace` (use `org.gnome.Sdk//51` for `ctrl87-gtk` if GTK4 headers are not installed on the host).
4. **Tag & push:** Create an annotated tag `git tag -a vX.Y.Z -m "Ctrl87 Flasher vX.Y.Z"` and push `main` and `vX.Y.Z`.
