# Changelog

All notable user-facing changes to Ctrl87 Companion are documented here.
Each release section (`## [vX.Y.Z]`) is published automatically as the GitHub Release notes.

## [v1.9.0] - 2026-12-28

### Highlights

- **Renamed to Ctrl87 Companion:** Updated the app name, Flatpak ID (`io.github.jacerle.Ctrl87Companion`), udev rules (`70-ctrl87-companion.rules`), and shared config paths to reflect live configuration, audio spectrum streaming, and multi-platform support alongside flashing.
- **Android Companion App:** Added a native Android app (`android/`) supporting live keyboard configuration and audio spectrum streaming over Bluetooth LE (`Ctrl87VendorService`) and USB-OTG, capturing device audio output without screen-share prompts.
- **Spectrum v2 & Per-Key Audio Visualizer:** Consolidated seven on-device visualizers (**Spectrum Bars**, **Winamp Mirror**, **Audio Fire**, **Oscilloscope**, **Milkdrop**, **Matrix Rain**, and **Headbopper**) with selectable colour themes managed in the Asset Manager (`spectrum.json`), per-key RGB and dual (`screen`, `keys`, `both`) output targets, and beat-reactive effects.
- **GNOME Shell Extension Preferences:** Updated the GNOME Quick Settings extension with customizable visible-style toggles (`prefs.js`), output target selection, and a screen-sleep timer.
- **Firmware Feature Gating & Cross-Process Locking:** Live configuration controls now adapt automatically to firmware build-time feature flags (`feat:` line). Added a shared console lock (`$XDG_RUNTIME_DIR/ctrl87/console.lock`) so background spectrum streaming yields cleanly during console queries across both the host CLI and Flatpak, plus a Configuration loading indicator.

## [v1.8.0] - 2026-12-22

### Highlights

- **Live 16-Band Audio Spectrum Analyzer (`ctrl87 spectrum`):** Stream system audio output (via PipeWire / PulseAudio monitor) as a 16-column live spectrum analyzer on the CTRL87's `16 × 12` dot-matrix display, with sub-pixel bar smoothing, peak-hold decay, rolling AGC, automatic silence gating, and hotplug reconnect across both USB CDC-ACM and the 2.4 GHz dongle (`0xAA 0xC1`). Supports three on-device styles: **VU Meter**, **Synthwave**, and **Keyboard Theme** (follows `Fn+PgUp` colour / rainbow).
- **GNOME Shell Quick Settings Extension:** Added an optional GNOME Shell 47–51 Quick Settings toggle (`gnome-extension/ctrl87-spectrum@jacerle.github.io`) with an immutable-distro-safe user installer (`gnome-extension/install.sh`) to switch spectrum styles and transports directly from the GNOME top-right panel without keeping the GUI app or a terminal open.

## [v1.7.0] - 2026-12-22

### Highlights

- **Wireless Live Configuration over 2.4 GHz Dongle:** Connect to a paired CTRL87 running firmware `v1.1.0+` through the unmodified stock 2.4 GHz dongle (`36b0:2002`) using the new `AA C0` vendor HID console tunnel. Live Configuration (display, backlight, logo, per-key RGB, power/sleep, battery, wireless status) and Firmware & Diagnostics now work wirelessly with no USB cable attached; flashing and ROM loader access remain USB-only with an informational banner.
- **Dongle `udev` Rule:** Added `hidraw` `uaccess` permission for the 2.4 GHz dongle (`36b0:2002`) to `70-ctrl87-flasher.rules`.

## [v1.6.1] - 2026-12-20

### Highlights

- **Stepped Perceptual Brightness Sliders (0–10):** Replaced the Display and Esc Logo brightness spin buttons with Adwaita stepped sliders (`Off`, `1`–`10`) with tick marks and numeric readouts, matching CTRL87 firmware `v1.0.4`'s 10-step perceptual curve (reaching the hardware minimum for dark-room use, while also dimming automatic status popups).
- **Key Backlight Power & Brightness Controls:** Added a **Key Backlight** on/off switch and stepped `0–10` brightness slider to the **Backlight** group on the Configuration page (gracefully reporting unsupported on older firmware).

## [v1.6.0] - 2026-12-19

### Highlights

- **Instant, Flicker-Free Configuration Updates:** Changing live keyboard settings (brightness, display options, LEDs, sleep timers, wireless output) no longer dims or locks the Configuration page or spams success toast notifications. Rapid adjustments like stepping brightness from `1` to `4` queue smoothly in order and coalesce cleanly over USB.
- **Automatic USB Hotplug Detection:** Ctrl87 Flasher now listens to OS USB hotplug events and automatically detects when a CTRL87 keyboard is connected or disconnected, loading live settings and dismissing notifications without manual intervention.
- **Window-Wide Connection Banner:** Replaced per-page connection cards with a single libadwaita banner beneath the header bar that stays hidden while the keyboard is connected in Ctrl87 firmware mode, and surfaces actionable alerts (**Retry**, **Leave Loader**, or **Copy Install Command** for udev permissions) across every tab when attention is needed.
- **Streamlined 3-Tab Layout:** Removed the Guided First-Time Setup wizard and merged **Keyboard** and **Flash** into a single **Backup & Flash** tab. The app now opens directly on **Configuration** (with the redundant top status row removed), followed by **Backup & Flash** and **Asset Manager**, with a **Refresh** button in the header bar.
- **Clearer Display Option Subtitles & Tab Switching Fix:** Clarified which display animations and Key Labels are affected by *Animation Speed*, *Rainbow Colour*, and *Colour*, and fixed initial tab-switcher initialization so switching tabs works on the first click after launch.

## [v1.5.0] - 2026-12-18

### Highlights

- **Full Live Configuration Tab:** Expanded the Configuration page (and `ctrl87` CLI) to control the keyboard's live runtime settings directly over USB:
  - **16 × 12 Display Controls:** Toggle the dot-matrix display on or off, switch active Bank B animation slots (showing friendly Asset Library names when loaded), adjust brightness (`0–4`) and speed (`Slowest–Fastest`), and choose rainbow or fixed preset colours (`0–7`).
  - **Esc Logo LED Controls:** Toggle the five Esc-adjacent logo LEDs, pick an effect mode (*Off*, *Wave*, *Colour Cycle*, *Breathing*, *Static*, *Match Esc Key*), and adjust brightness, speed, and colour.
  - **Per-Key Static RGB Editor:** New visual 84-key CTRL87 colour editor with click-and-drag painting, right-click / Shift+click eyedropper, keyboard navigation, quick palette swatches, Fill/Clear, JSON import/export, and optional live preview on the keyboard.
  - **Extended Power & Sleep Controls:** Configure automatic battery deep sleep (now persisted across reboots and Bank A flashes), lighting idle dim and shutoff timers, dimmed brightness percentage, and idle clock scaling under *Advanced Power Saving*.
  - **Battery & Wireless Controls:** View live battery percentage, voltage, and charging state, switch the active output (*USB*, *2.4 GHz Dongle*, *Bluetooth 1–3*), and trigger 2.4 GHz or Bluetooth pairing.
  - **Maintenance & Diagnostics:** View, copy, or clear stored keyboard crash logs, and reset RMK keymap and Vial settings with confirmation.
- **Firmware & Diagnostics Info Dialog:** Replaced the top-right About button with an Information menu providing **Firmware & Diagnostics…** (firmware version, stack headroom, USB state, and compiled `diag-*` feature pills) alongside **About Ctrl87 Flasher**.
- **CLI Support:** Added `ctrl87 info`, `ctrl87 config`, `ctrl87 wireless`, `ctrl87 crash`, and `ctrl87 keymap` subcommands.
- **Cleaner Flash Confirmation Dialog:** Removed low-level hex sector runs, skipped-backup text, and bank-boot notes from the pre-write confirmation dialog so only actionable backup, Asset Partition, and safety messages are shown.

## [v1.4.1] - 2026-12-18

### Fixes

- **Adwaita Connected Status Icon:** Replaced the removed `emblem-ok-symbolic` icon with `object-select-symbolic` (with libadwaita semantic status styling) across the Keyboard tab, Configuration tab, and Guided Setup completion view so connected keyboards show a clean checkmark instead of a missing-icon placeholder.
- **Clearer Unsupported Firmware Feedback:** On the Configuration tab, settings not reported by the currently installed keyboard firmware now explain that a firmware update is needed to enable them instead of appearing greyed out without context.

## [v1.4.0] - 2026-12-17

### Highlights

- **Live Keyboard Configuration Tab:** Added a new **Configuration** page to the GTK app that reads live settings over the Ctrl87 console before showing them and greys out all controls whenever the keyboard is disconnected, in ROM loader mode, running vendor firmware, or busy.
  - **Show Key Labels on Display:** Toggle whether pressed key labels appear on the 16 × 12 dot-matrix display (saved to flash; handy to turn off when typing passwords).
  - **Automatic Deep Sleep & Idle Timeout:** Toggle automatic battery deep sleep on or off and configure its idle timeout (`10–3600 s`).

## [v1.3.1] - 2026-12-13

### Fixes

- **Clean Bank B on Asset Partition writes:** Flashing an Asset Partition (`flash-assets`, `flash --assets`, or the
  Asset Manager) now erases the rest of the partition after the new pack. Before, a pack shorter than the old bank B
  contents left the end of the stock vendor firmware behind it. That was harmless for booting, but later flash dumps
  still contained vendor code. Sectors that are already erased are still skipped.

## [v1.3.0] - 2026-12-12

### Highlights

- **Animation Speed Control:** Adjust the playback speed of any animated Display Slot directly from its detail page in the Asset Manager, non-destructively scaling frame delays while previewing live.
- **Remembered Asset Library & File Pickers:** Ctrl87 Flasher now remembers your last opened Asset Library and file picker folders across sessions, and defaults the wallpaper colour-matching picker to your desktop wallpaper directory.
- **Improved Keyboard Tab & Status Indicators:** Moved the Keyboard connection status card to the top of the Keyboard tab with clear status icons and visual highlighting for connected, disconnected, and ROM loader states. Removed the manual "Enter Loader" control and made "Leave Loader" appear automatically only when the keyboard is in ROM loader mode.

## [v1.2.0] - 2026-12-12

### Highlights

- **Blood Drops 16 × 12 Animation Asset:** Added `assets/blood-drops.gif`, a seamless looping 40-frame animation featuring 3 px teardrop blood droplets with glossy highlights and tapering trails that fade smoothly to black.
- **Typing-Reactive Speed (`FLAG_REACTIVE_SPEED`):** Any animated Display Slot (stock, legacy, or custom) can now enable typing-reactive speedup — playing faster the faster you type, just like the stock Code Rain animation. Available as a toggle in the GTK detail view (animations only) and via `--reactive-speed` in `ctrl87 import-media`.
- **Redesigned Asset Manager UI (GNOME Extensions Style):**
  - Replaced up/down buttons with a left-side drag handle on each Display Slot for click-and-drag reordering.
  - Moved the live 16 × 12 preview, animation settings, custom import options, and slot removal into a dedicated per-slot detail sub-page (`adw::NavigationView`), keeping the main slot list clean and compact.
- **Non-Destructive Colour Themes & Wallpaper Matching:** Recolour any RGB565 or RGB888 Display Slot from its detail page using a custom base colour picker or by extracting a vibrant accent colour from a desktop wallpaper image (`PNG`, `JPEG`, `GIF`). Supports both *Hue Shift* (preserving multi-colour harmony) and *Tint* (uniform colour theme), with instant, lossless reset to default colours.

## [v1.1.1] - 2026-12-11

### Highlights

- **Show Firmware Version on `v0.56.0+`:** Updated `info` console version parsing to support both `; sysclk` and the trimmed `; stack` format, so the GTK Keyboard tab and `ctrl87 status` display the full firmware version (e.g. `M4 0.56.0 (RMK 0.9 + BLE)`).
- **Flatpak Backup Paths & `.sha256` Sidecars Fixed:**
  - Guided Setup now detects Flatpak and requires choosing real host folders via the portal instead of defaulting to the ephemeral sandbox `$HOME`.
  - Backup pickers now select a folder via the portal so both the `.bin` dump and its `.bin.sha256` checksum sidecar (plus Step 3 pre-write backups) sync reliably to your host disk.
- **Optional Pre-Write Backup:** Flashing now asks whether to save a verified 1 MiB backup to a folder first or flash without saving a new backup (faster single-read bootloader check + sector diffing).
- **Cleaner Asset Manager Layout:** Moved the `Open Library…`, `New Library…`, and `Extract from Stock…` buttons into their own row below `Local Asset Library` so the title and library path have full width.
- **CI Green on Rust 1.100:** Fixed new Clippy lints in core tests.

## [v1.1.0] - 2026-12-11

### Highlights

- **Bank B Asset Partition (`C87A` v1):** Pack and flash Lighting Tables, Key Labels, and custom 16 × 12 Display Slots into Bank B (`0x78000`–`0xED000`, up to 468 KiB) without touching Bank A firmware, Vial keymap storage, or BLE pairings.
- **Guided First-Time Setup Wizard & Asset Manager UI:** New GTK 4 / libadwaita guided setup flow (Stock Backup → stock asset extraction → combined Bank A + Bank B flash) and an Asset Manager tab with live 16 × 12 animated preview and Bank B budget meter.
- **Custom Media Importer:** Import PNG, APNG, GIF, and JPEG files into a local Asset Library with Fit/Crop scaling, Smooth/Nearest downscaling, RGB565/RGB888/Mono encoding, and frame-count reduction.
- **CLI Commands:** Added `ctrl87 pack`, `ctrl87 flash-assets`, `ctrl87 flash --assets`, `ctrl87 extract --library`, and `ctrl87 import-media`.
- **ROM Loader Exit Sector Moved to `0xED000`:** Keeps the entire 468 KiB Asset Partition untouched during read-only dumps and `leave-loader`.

## [v1.0.0] - 2026-11-30

### Highlights

- Initial release of `ctrl87-core`, `ctrl87` CLI, and `ctrl87-flasher` GTK 4 / libadwaita Flatpak bundle.
- Safe ROM X-Loader backup (`dump`), Bank A flashing (`flash` local or GitHub Releases), vendor Bank B install, full restore (never touching `0x0`–`0x2000`), and stock display/lighting extraction.
