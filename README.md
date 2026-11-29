# Ctrl87 Flasher

Back up, extract assets from, and flash the Focus Lab CTRL87 keyboard running
[Ctrl87](https://github.com/jacerle/Ctrl87) RMK firmware.

| Crate | What it is |
|---|---|
| `ctrl87-core` | All logic, no UI dependencies. Build your own frontend on it. |
| `ctrl87-cli` | The `ctrl87` command-line tool. |

A libadwaita app, distributed as a `.flatpak` bundle on GitHub Releases, is planned.

## Status

Early development. Talking to the keyboard is not implemented yet. For now, `ctrl87 inspect <file>` checks an ABIN
firmware image or a 1 MiB flash dump offline, the way the keyboard's bootloader would.

## Safety

The keyboard's bootloader has no recovery mode. This project never writes the boot area (`0x0`–`0x2000`), and it
never writes to the 2.4 GHz dongle.

Flash dumps contain your BLE pairing keys and the vendor's copyrighted firmware. Do not share them.

## Building

```sh
cargo build --release
cargo test
```

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT), at your option.
