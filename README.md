# Ctrl87 Companion

Desktop app, CLI, GNOME Shell extension, and Android companion for the **Focus Lab CTRL87** keyboard running [Ctrl87](https://github.com/jacerle/Ctrl87) open firmware.

| Component | Path | What it is |
|---|---|---|
| Desktop app | `crates/ctrl87-gtk` | GTK 4 / libadwaita Linux app (`ctrl87-companion`, Flatpak ID `io.github.jacerle.Ctrl87Companion`). |
| CLI | `crates/ctrl87-cli` | Standalone `ctrl87` command-line tool for flashing, asset packing, live config, and audio spectrum streaming. |
| GNOME extension | `gnome-extension/` | GNOME Shell 47–51 Quick Settings toggle for the live audio spectrum analyzer. |
| Android app | `android/` | Native Android companion for live keyboard configuration and audio spectrum streaming over Bluetooth LE or USB. |
| Core library | `crates/ctrl87-core` | Shared Rust library with no UI dependencies for building custom frontends. |

## What it does (vs. the stock web driver)

The stock CTRL87 relies on a proprietary Chrome WebHID web app over USB with fixed animation slots and no safe flash backup workflow. Ctrl87 Companion replaces it with native, offline-capable tools:

- **Live configuration over USB, 2.4 GHz, and Bluetooth LE.** Configure the 16 × 12 display, per-key static RGB painter, Esc logo LEDs, stepped perceptual brightness, idle dimming, deep-sleep timers, wireless slots, and crash diagnostics without plugging in a cable. Changes apply immediately without locking the UI.
- **Live 16-band audio spectrum analyzer.** Stream desktop audio (PipeWire or PulseAudio monitor) or Android playback audio to the 16 × 12 dot-matrix display, the 84 per-key LEDs, or both. Supports seven on-device visualizers (**Spectrum Bars**, **Winamp Mirror**, **Audio Fire**, **Oscilloscope**, **Milkdrop**, **Matrix Rain**, and **Headbopper**) with selectable colour themes, rolling AGC, and automatic silence gating.
- **Asset Manager for the 468 KiB Bank B Asset Partition.** Extract stock lighting tables, key labels, and animations locally from your own Stock Backup. Import custom PNG, APNG, GIF, or JPEG animations, drag to reorder slots, adjust playback speed, toggle typing-reactive speedup, and apply non-destructive colour themes (including accent extraction from your desktop wallpaper).
- **Safe backup, flashing, and restore.** Every flash write first dumps the entire 1 MiB flash (read twice and compared), verifies GitHub release manifests and SHA-256 checksums, writes only changed sectors, and reads every written sector back. You can restore your original stock firmware at any time.
- **GNOME Shell Quick Settings integration.** Toggle the audio spectrum analyzer, pick visualizers, switch output targets (screen, keys, or both), and set screen-sleep timers directly from the GNOME top panel.
- **Android companion app.** Control live keyboard settings and stream device audio to the keyboard's visualizers over Bluetooth LE or USB-OTG without screen-share prompts.

## Installing

Prebuilt Linux releases are published on the [GitHub Releases](https://github.com/jacerle/ctrl87-companion/releases) page:

- **Desktop app (Flatpak):** Download `ctrl87-companion-vX.Y.Z-x86_64.flatpak` and install it for your user:
  ```sh
  flatpak install --user ./ctrl87-companion-vX.Y.Z-x86_64.flatpak
  ```
- **CLI tool:** Download `ctrl87-vX.Y.Z-x86_64-linux.tar.gz` and place `ctrl87` on your `PATH` (for example `~/.local/bin/ctrl87`).
- **GNOME Shell extension:** Download `ctrl87-spectrum-vX.Y.Z.shell-extension.zip` (requires the `ctrl87` CLI binary on `PATH` or in `~/.local/bin/ctrl87`):
  ```sh
  gnome-extensions install --force ./ctrl87-spectrum-vX.Y.Z.shell-extension.zip
  ```

### USB and 2.4 GHz dongle permissions on Linux

Install [the udev rules](crates/ctrl87-core/udev/70-ctrl87-companion.rules) once so non-root users can access the keyboard over USB and the 2.4 GHz dongle (`hidraw`):

```sh
sudo cp crates/ctrl87-core/udev/70-ctrl87-companion.rules /etc/udev/rules.d/
sudo udevadm control --reload && sudo udevadm trigger
```

If the rules are missing, both the desktop app and CLI print the install command.

## CLI quick reference

| Command | Action |
|---|---|
| `ctrl87 status` | Detect connected keyboard mode (Ctrl87 firmware, vendor firmware, or ROM loader). |
| `ctrl87 info` | Print firmware version, compiled feature flags, battery, and wireless state. |
| `ctrl87 config` | Read or update live display, backlight, logo, and power settings. |
| `ctrl87 spectrum` | Stream live system audio to the 16 × 12 display or per-key LEDs. |
| `ctrl87 dump -o flash.bin` | Enter the ROM loader, save a verified 1 MiB flash backup, and reboot. |
| `ctrl87 flash --release latest` | Download and flash the latest verified Ctrl87 firmware release to Bank A (`--assets` flashes Bank B in the same session). |
| `ctrl87 extract <backup.bin> --library <dir>` | Extract stock lighting tables, key labels, and display slots into a local Asset Library. |
| `ctrl87 import-media <library> <file>` | Import a PNG, APNG, GIF, or JPEG into an Asset Library as a 16 × 12 Display Slot. |
| `ctrl87 pack <library> -o assets.bin` | Pack an Asset Library into a Bank B Asset Partition (`C87A`, max 468 KiB). |
| `ctrl87 flash-assets <library\|assets.bin>` | Flash a Bank B Asset Partition without touching Bank A firmware. |
| `ctrl87 restore <backup.bin>` | Restore a full flash backup (preserving the boot area). |
| `ctrl87 inspect <file>` | Validate an ABIN firmware image or flash dump offline. |

## Known limitations

- **Linux-first desktop support.** The GTK 4 desktop app, CLI release tarball, and GNOME extension target `x86_64` Linux. Windows and macOS desktop packages are not built yet (keymaps can still be edited on all three platforms with Vial).
- **Flashing requires a wired USB connection.** Live configuration and audio spectrum streaming work wirelessly over the 2.4 GHz dongle (and over Bluetooth LE on Android), but dumping flash and writing firmware or Asset Partitions require USB-C.
- **Desktop Bluetooth LE transport is not implemented yet.** Linux desktop connects over USB CDC-ACM and the 2.4 GHz dongle; Bluetooth LE configuration and spectrum streaming currently live in the Android app.
- **Android APKs are built from source.** Prebuilt signed APKs are not yet attached to GitHub Releases. Build locally using `./scripts/android-gradle.sh`.
- **RAM loader download on first flash.** NationalChip's RAM loader cannot be redistributed. On first use, `ctrl87` downloads NationalChip's public `bootx` v1.13.9 archive (verified by SHA-256) or extracts it from a local file passed with `--bootx-zip`.
- **No bundled vendor assets.** Copyrighted vendor animations and lighting tables are not shipped in this repository; extract them locally from your own keyboard backup.

## Safety

The keyboard's bootloader (`0x0`–`0x2000`) has no recovery mode. This project never writes to the boot area and never writes to the 2.4 GHz dongle.

Flash dumps contain your Bluetooth pairing keys and the vendor's copyrighted firmware. Keep backups private and do not share them.

## Building from source

Build and test the Rust workspace (runs inside `org.gnome.Sdk//51` automatically if host GTK 4 headers are not installed):

```sh
./scripts/check.sh
./scripts/cargo.sh build --release
```

Build a single-file `.flatpak` bundle locally (requires `flatpak-builder`, `org.gnome.Sdk//51`, and `org.freedesktop.Sdk.Extension.rust-stable//26.08`):

```sh
./flatpak/build-bundle.sh ctrl87-companion.flatpak
flatpak install --user ./ctrl87-companion.flatpak
```

Install the GNOME Shell extension locally:

```sh
./gnome-extension/install.sh
```

Build and test the Android app (via the Podman Android SDK 35 wrapper):

```sh
./scripts/android-gradle.sh testDebugUnitTest assembleDebug
```

## License

Licensed under either [Apache License, Version 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT), at your option.
