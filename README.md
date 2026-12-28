# Ctrl87 Companion

Back up, extract assets from, and flash the Focus Lab CTRL87 keyboard running
[Ctrl87](https://github.com/jacerle/Ctrl87) RMK firmware.

| Crate | What it is |
|---|---|
| `ctrl87-core` | All logic, no UI dependencies. Build your own frontend on it. |
| `ctrl87-cli` | The `ctrl87` command-line tool. |
| `ctrl87-gtk` | The `ctrl87-companion` GTK 4 / libadwaita desktop app (`io.github.jacerle.Ctrl87Companion`). |

A `.flatpak` bundle is built via `./flatpak/build-bundle.sh` and published on GitHub Releases.

## Status

Early development. The `ctrl87` CLI can:

- `ctrl87 status`: show what is connected (vendor firmware, Ctrl87 firmware, or the ROM loader).
- `ctrl87 dump -o flash.bin`: restart the keyboard into its ROM loader, save the whole 1 MiB flash (read twice and
  compared), and restart it into its firmware.
- `ctrl87 enter-loader` / `ctrl87 leave-loader`: enter and leave the ROM loader.
- `ctrl87 flash <image.bin>` / `ctrl87 flash --release <tag|latest>`: write a Ctrl87 firmware image (local file or GitHub release) into bank A (keymap storage and bank B are kept). Pass `--assets <library|pack.bin>` to also flash a Bank B **Asset Partition** in the same loader session.
- `ctrl87 pack <library> -o <assets.bin>`: pack a local **Asset Library** directory into a binary Bank B **Asset Partition** (`C87A`, max 468 KiB) and print the per-slot budget summary.
- `ctrl87 flash-assets <library|assets.bin>`: flash a Bank B **Asset Partition** (`0x78000`–`0xED000`) from an **Asset Library** directory or pre-packed `.bin` file without touching bank A or the loader exit sector (`0xED000`). The rest of the partition after the new pack is erased, so nothing older (such as vendor firmware) stays behind it.
- `ctrl87 releases`: list Ctrl87 firmware releases published on GitHub.
- `ctrl87 install-vendor <0113.bin>`: install vendor firmware into bank B (warning: overwrites any Bank B **Asset Partition**; modern Ctrl87 firmware reads Lighting Tables, Key Labels, and Display Slots from the Bank B **Asset Partition** instead).
- `ctrl87 restore <backup.bin>`: restore a full flash backup, except the boot area.
- `ctrl87 extract <source> --library <dir>`: extract Lighting Tables, Key Labels, stock Display Slots, and legacy custom slots from a **Stock Backup** or supported vendor firmware update file into a local **Asset Library** via the extractor registry. Without `--library`, exports rendered PNG/APNG/GIF display assets and `lighting.json` into `--out`.
- `ctrl87 import-media <library> <file>`: import a custom PNG, APNG, GIF, or JPEG into a local **Asset Library** as a 16 × 12 **Display Slot** (initializing a custom-only library if none exists yet).
- `ctrl87 inspect <file>`: check an ABIN firmware image or a flash dump offline, the way the bootloader would.

Every write first saves the whole flash (`--backup-to`), shows which sectors change and which bank will boot, asks
for confirmation (`--yes` skips it), writes only the sectors that differ, and reads them back.

The ROM loader needs NationalChip's RAM loader, which cannot be redistributed. The first time it is needed, the tool
downloads NationalChip's public flash tool `bootx` v1.13.9 and extracts it (pinned by SHA-256), or extracts it from a
`bootx_v1.13.9.zip` you pass with `--bootx-zip`.

## USB access on Linux

Install [the udev rules](crates/ctrl87-core/udev/70-ctrl87-companion.rules) once:

```sh
sudo cp crates/ctrl87-core/udev/70-ctrl87-companion.rules /etc/udev/rules.d/
sudo udevadm control --reload && sudo udevadm trigger
```

If they are missing, the tool prints the command to install them.

## Safety

The keyboard's bootloader has no recovery mode. This project never writes the boot area (`0x0`–`0x2000`), and it
never writes to the 2.4 GHz dongle.

Flash dumps contain your BLE pairing keys and the vendor's copyrighted firmware. Do not share them.

## Building

```sh
cargo build --release
cargo test
```

To build a single-file `.flatpak` bundle locally (requires `flatpak-builder`, `org.gnome.Sdk//51`, and `org.freedesktop.Sdk.Extension.rust-stable//26.08`):

```sh
./flatpak/build-bundle.sh ctrl87-companion.flatpak
flatpak install --user ./ctrl87-companion.flatpak
```

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT), at your option.
