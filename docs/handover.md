# Handover: where we are and the next steps

Last updated 2026-11-30 (M0–M8 complete).

## Where things are now

- **Repo:** `jacerle/ctrl87-flasher` (private on GitHub), branch `main`. Workspace with `ctrl87-core` (all logic)
  and `ctrl87-cli` (`ctrl87` binary). Rust 1.88+, edition 2024. Checks: `cargo fmt --all --check`,
  `RUSTFLAGS="-D warnings" cargo clippy --workspace --all-targets`, `cargo test --workspace` (35 tests).
  On this machine cargo is at `~/.cargo/bin/cargo` (not on PATH).
- **Keyboard (2026-11-29):** Ctrl87 M4 0.14 (RMK 0.9) in bank A, vendor 1.13 in bank B. Latest dump: `c.bin` in the
  repo root (git-ignored), SHA-256 in `c.bin.sha256`.
- **Stage loader:** cached in `~/.local/share/ctrl87-flasher/sagitta_boot.bin` (from
  `~/Projects/Ctrl87/ctrl87/work/nationalchip/bootx_v1.13.9.zip`).
- **udev:** `crates/ctrl87-core/udev/70-ctrl87-flasher.rules` installed; `status` works without sudo.

## Milestones

| # | What | State |
|---|---|---|
| M0 | Workspace, licence, CI | done |
| M1 | `abin`, `flashmap`, `api`, `mock` | done |
| M2 | `stage`, `xloader`, `ops::full_dump`, CLI `dump` | done; hardware: CLI dump byte-identical to `xloader.py` |
| M3 | `device` (detect, enter loader), `ops::clear_boot_mode`, `profile::Ctrl87`, `udev`; CLI `status`/`enter-loader`/`leave-loader` | done; hardware: status shows M4 0.14, dump enters and leaves by itself |
| M4 | `write` (plans for bank A, vendor in bank B, restore; execute + verify); CLI `flash`/`install-vendor`/`restore` | done; hardware: flashed 0.13 and back to 0.14, restore no-op byte-identical |
| M5 | Asset extraction (display frames → PNG/GIF, lighting → JSON) | done; 184/184 dump & 180/180 fw PNG/APNG pixel-identical to `c87-display-images.py` |
| M6 | GitHub release source | done; `releases` module + CLI `releases` and `flash --release <tag\|latest>` |
| M7 | GTK/libadwaita app | done; `ctrl87-gtk` builds & passes clippy/tests in `org.gnome.Sdk//51` |
| M8 | Flatpak bundle + release workflow | done; `flatpak/build-bundle.sh` produces 1.7 MB `.flatpak` bundle, `.github/workflows/release.yml` ready |

The agreed design (grilling session, 2026-11-29): separate repo, core/CLI/GTK crates, blocking core API with
`Progress`/`CancelToken`, ROM X-Loader as the only transport, NationalChip loader downloaded or user-supplied (never
bundled), boot area never written, dongle out of scope, every write with backup + plan + confirmation + read-back,
`.flatpak` bundle on GitHub Releases (no Flathub), app ID `io.github.jacerle.Ctrl87Flasher`.

## Next steps

1. **M4 hardware check** (writes to the keyboard; swaps bank A to 0.13 and back):
   ```sh
   cd ~/Projects/ctrl87-flasher && ~/.cargo/bin/cargo build --release
   R=~/Projects/Ctrl87/ctrl87/work/fwbuild
   ./target/release/ctrl87 flash $R/rmk-0.13/ctrl87-rmk-abin.bin --backup-to before.bin
   ./target/release/ctrl87 status        # expect M4 0.13
   ./target/release/ctrl87 flash $R/rmk-0.14/ctrl87-rmk-abin.bin --backup-to mid.bin
   ./target/release/ctrl87 restore before.bin --backup-to after.bin   # expect "nothing written"
   ```
   Offline, the plans against `c.bin` already match: re-flashing 0.14, installing `0113.bin` and restoring `c.bin`
   are all empty; flashing 0.13 is 15 runs / `0x34000` bytes, boots bank A.
2. **M5:** decoders per `~/Projects/Ctrl87/ctrl87/docs/display-fw113.md` and `docs/lighting-fw113.md`; validate PNG
   output pixel for pixel against `tools/c87-display-images.py`; sources: flash dump or `0113.bin`.
3. **Not yet exercised on hardware:** vendor-firmware loader entry (HID `0xF0`), the NationalChip download path.

## Notes

- Flash dumps hold BLE pairing keys and vendor firmware: `*.bin` is git-ignored; never commit them.
- `a.bin.sha256` / `c.bin.sha256` in the repo root are test leftovers (untracked).
