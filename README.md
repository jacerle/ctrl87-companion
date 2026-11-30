# Ctrl87 Flasher

Back up, extract assets from, and flash the Focus Lab CTRL87 keyboard running
[Ctrl87](https://github.com/jacerle/Ctrl87) RMK firmware.

| Crate | What it is |
|---|---|
| `ctrl87-core` | All logic, no UI dependencies. Build your own frontend on it. |
| `ctrl87-cli` | The `ctrl87` command-line tool. |
| `ctrl87-gtk` | The `ctrl87-flasher` GTK 4 / libadwaita desktop app (`io.github.jacerle.Ctrl87Flasher`). |

A `.flatpak` bundle is built via `./flatpak/build-bundle.sh` and published on GitHub Releases.

## Status

Early development. The `ctrl87` CLI can:

- `ctrl87 status`: show what is connected (vendor firmware, Ctrl87 firmware, or the ROM loader).
- `ctrl87 dump -o flash.bin`: restart the keyboard into its ROM loader, save the whole 1 MiB flash (read twice and
  compared), and restart it into its firmware.
- `ctrl87 enter-loader` / `ctrl87 leave-loader`: enter and leave the ROM loader.
- `ctrl87 flash <image.bin>` / `ctrl87 flash --release <tag|latest>`: write a Ctrl87 firmware image (local file or GitHub release) into bank A (keymap storage and bank B are kept).
- `ctrl87 releases`: list Ctrl87 firmware releases published on GitHub.
- `ctrl87 install-vendor <0113.bin>`: put the vendor firmware into bank B, where Ctrl87 firmware reads its lighting
  tables and display images from.
- `ctrl87 restore <backup.bin>`: restore a full backup, except the boot area.
- `ctrl87 extract <source>`: extract display pictures/animations (PNG, APNG, GIF) and lighting tables/settings (JSON) from a flash dump or vendor `0113.bin`.
- `ctrl87 inspect <file>`: check an ABIN firmware image or a flash dump offline, the way the bootloader would.

Every write first saves the whole flash (`--backup-to`), shows which sectors change and which bank will boot, asks
for confirmation (`--yes` skips it), writes only the sectors that differ, and reads them back.

The ROM loader needs NationalChip's RAM loader, which cannot be redistributed. The first time it is needed, the tool
downloads NationalChip's public flash tool `bootx` v1.13.9 and extracts it (pinned by SHA-256), or extracts it from a
`bootx_v1.13.9.zip` you pass with `--bootx-zip`.

## USB access on Linux

Install [the udev rules](crates/ctrl87-core/udev/70-ctrl87-flasher.rules) once:

```sh
sudo cp crates/ctrl87-core/udev/70-ctrl87-flasher.rules /etc/udev/rules.d/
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
./flatpak/build-bundle.sh ctrl87-flasher.flatpak
flatpak install --user ./ctrl87-flasher.flatpak
```

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT), at your option.
