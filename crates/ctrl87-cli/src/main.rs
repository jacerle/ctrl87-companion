//! `ctrl87`: the command-line frontend for `ctrl87-core`.

use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::{Parser, Subcommand, ValueEnum};
use ctrl87_core::abin::{self, Header};
use ctrl87_core::api::{CancelToken, KeyboardProfile, Phase, Progress};
use ctrl87_core::asset_library::{AssetLibrary, BudgetSummary, ExtractResult, ExtractionStatus, MANIFEST_FILE};
use ctrl87_core::asset_partition::{self, AssetPartition, SlotEncoding};
use ctrl87_core::assets::extractor::ExtractorRegistry;
use ctrl87_core::assets::media::{DownscaleFilter, MediaImportOptions, ScaleMode};
use ctrl87_core::assets::{Fw113Source, display, lighting};
use ctrl87_core::config::{
    self, BatteryChargeState, CrashLogStatus, DeepSleep, LogoMode, PerKeyColors, SlowSleepMode, WirelessOutput,
    ZoneColour,
};
use ctrl87_core::flashmap::{self, BANK_A_IMAGE, BANK_B, Bank, FLASH_SIZE};
use ctrl87_core::profile::Ctrl87;
use ctrl87_core::releases::{self, DEFAULT_REPO, GitHubReleases, ReleaseSource};
use ctrl87_core::spectrum::{self, SpectrumConfig, SpectrumStyle, SpectrumTarget, SpectrumTransportMode};
use ctrl87_core::stage::{self, BootxZip, Cache, Container, NationalChipDownload, StageSource};
use ctrl87_core::write::{self, WritePlan};
use ctrl87_core::{device, ops, udev};

type CliResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

#[derive(Parser)]
#[command(version, about = "Back up, extract assets from, and flash the Focus Lab CTRL87")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Check a firmware image or a full flash dump without touching a device.
    ///
    /// An ABIN image is checked the way the bootloader checks it, and against the bank sizes. A 1 MiB flash dump
    /// shows both banks and the bank the bootloader would boot.
    Inspect {
        /// An ABIN image (`.bin` update file or Ctrl87 release) or a 1 MiB flash dump.
        file: PathBuf,
    },
    /// Show what is connected: vendor firmware, Ctrl87 firmware, or the loader.
    Status,
    /// Restart the keyboard into its ROM loader (a700:0002).
    EnterLoader,
    /// Leave the loader: the keyboard restarts into its firmware.
    ///
    /// If nothing was written since the loader was entered, this first rewrites the erased flash sector 0xED000 with
    /// 0xFF (no content change), which clears the loader's boot mode.
    LeaveLoader {
        #[command(flatten)]
        stage: StageArgs,
    },
    /// Save the whole 1 MiB flash, read twice and compared, with a `.sha256` file next to it.
    ///
    /// Restarts the keyboard into the loader and back into its firmware afterwards (see `leave-loader`). The dump
    /// holds your BLE pairing keys; do not share it.
    Dump {
        /// Where to save the dump.
        #[arg(short, long, default_value = "ctrl87-flash.bin")]
        output: PathBuf,
        /// Overwrite an existing file.
        #[arg(long)]
        force: bool,
        #[command(flatten)]
        stage: StageArgs,
    },
    /// Flash a firmware image (a local ABIN `.bin` or a GitHub release via `--release`) into bank A.
    ///
    /// Only the sectors that change are written; RMK's storage (keymap, settings) and bank B are kept unless
    /// `--assets` is also given to flash a Bank B Asset Partition in the same loader session. The whole flash is
    /// saved first (--backup-to).
    Flash {
        /// Local ABIN image file (omit when using `--release`).
        #[arg(required_unless_present = "release", conflicts_with = "release")]
        image: Option<PathBuf>,
        /// Download and flash a Ctrl87 GitHub release (`latest` or an exact tag like `v0.14`).
        #[arg(long, value_name = "TAG")]
        release: Option<String>,
        /// GitHub repository (`owner/repo`) used with `--release`.
        #[arg(long, default_value = DEFAULT_REPO)]
        repo: String,
        /// Also flash a Bank B Asset Partition (Asset Library directory or pre-packed `.bin`) in the same session.
        #[arg(long, value_name = "DIR_OR_BIN")]
        assets: Option<PathBuf>,
        #[command(flatten)]
        write: WriteArgs,
    },
    /// Pack a local Asset Library directory into a binary Bank B Asset Partition (`.bin`).
    Pack {
        /// Path to the local Asset Library directory (containing `manifest.json`).
        library: PathBuf,
        /// Output path for the packed Asset Partition binary.
        #[arg(short, long)]
        output: PathBuf,
    },
    /// Flash a Bank B Asset Partition (from an Asset Library directory or a pre-packed `.bin` file).
    ///
    /// The rest of 0x78000-0xED000 after the pack is erased, and only changed 4 KiB sectors are written; Bank A and
    /// the loader exit sector (0xED000) are never touched. The whole flash is saved first (--backup-to).
    FlashAssets {
        /// Path to an Asset Library directory or a pre-packed Asset Partition `.bin` file.
        source: PathBuf,
        #[command(flatten)]
        write: WriteArgs,
    },
    /// List Ctrl87 firmware releases published on GitHub.
    Releases {
        /// GitHub repository (`owner/repo`).
        #[arg(long, default_value = DEFAULT_REPO)]
        repo: String,
        /// Include pre-releases in the listing.
        #[arg(long)]
        include_prereleases: bool,
    },
    /// Install vendor firmware (the vendor's update file, e.g. `0113.bin`) into bank B.
    ///
    /// WARNING: this overwrites any Bank B Asset Partition (0x78000-0xED000). Modern Ctrl87 firmware reads
    /// lighting tables, key labels, and display animations from a Bank B Asset Partition instead (`flash-assets`).
    /// Bank A keeps booting.
    InstallVendor {
        /// The vendor's ABIN update file.
        update_file: PathBuf,
        #[command(flatten)]
        write: WriteArgs,
    },
    /// Restore a full flash backup made by `dump`, except the boot area (0x0-0x2000), which is never written.
    Restore {
        /// The 1 MiB backup.
        backup: PathBuf,
        #[command(flatten)]
        write: WriteArgs,
    },
    /// Extract stock assets from a Stock Backup or supported vendor firmware file via the extractor registry.
    ///
    /// Pass `--library <DIR>` to create or populate a local Asset Library directory (`manifest.json`, Lighting Tables,
    /// Key Labels, stock Display Slots, and legacy custom slots). Without `--library`, exports rendered PNG/APNG/GIF
    /// display assets and `lighting.json` into `--out`.
    Extract {
        /// A 1 MiB Stock Backup or supported vendor firmware update file (e.g. `0113.bin`).
        source: PathBuf,
        /// Create or populate a local Asset Library directory via the extractor registry.
        #[arg(long, value_name = "DIR")]
        library: Option<PathBuf>,
        /// Directory to write rendered display assets (`display/` and `lighting.json`) when `--library` is not set.
        #[arg(short, long, default_value = "ctrl87-assets")]
        out: PathBuf,
        /// Pixels per LED cell for display PNG/GIF renders.
        #[arg(long, default_value_t = 24)]
        scale: u32,
        /// Write PNG/APNG only, skipping animated GIFs.
        #[arg(long)]
        no_gif: bool,
        /// List available display groups and lighting info without writing files.
        #[arg(long)]
        list: bool,
    },
    /// Import a custom PNG, APNG, GIF, or JPEG into a local Asset Library as a 16x12 Display Slot.
    ///
    /// Opens an existing Asset Library at LIBRARY, or initializes a new custom-only Asset Library if none exists there.
    ImportMedia {
        /// Path to the local Asset Library directory.
        library: PathBuf,
        /// Path to a PNG, APNG, GIF, or JPEG file to import.
        file: PathBuf,
        /// Display name for the new slot [default: filename stem].
        #[arg(long)]
        name: Option<String>,
        /// How non-4:3 media is mapped onto 16x12 (`fit` or `crop`).
        #[arg(long, value_enum, default_value_t = CliScaleMode::Fit)]
        scale: CliScaleMode,
        /// Resampling filter (`smooth` or `nearest`).
        #[arg(long, value_enum, default_value_t = CliFilter::Smooth)]
        filter: CliFilter,
        /// Pixel encoding (`rgb565`, `rgb888`, or `mono`).
        #[arg(long, value_enum, default_value_t = CliEncoding::Rgb565)]
        encoding: CliEncoding,
        /// Optional maximum number of frames to keep (even sampling preserving total duration).
        #[arg(long)]
        max_frames: Option<u16>,
        /// Speed up animation playback as you type (animations only; hides key labels while active).
        #[arg(long)]
        reactive_speed: bool,
    },
    /// Show connected keyboard firmware build, stack headroom, USB state, and compiled diagnostic features.
    Info,
    /// Read or update live keyboard configuration over the Ctrl87 CDC-ACM console.
    Config {
        #[command(subcommand)]
        action: Option<ConfigCommand>,
    },
    /// Show battery & wireless status, switch active output, or start wireless pairing.
    Wireless {
        #[command(subcommand)]
        action: Option<WirelessCommand>,
    },
    /// Inspect or clear the keyboard crash log.
    Crash {
        /// Dismiss the crash alert (`crash clear`).
        #[arg(long)]
        clear: bool,
    },
    /// Inspect RMK keymap storage or erase all Vial changes (`keymap reset`).
    Keymap {
        /// Erase stored layers, macros, combos, tap-dance, and Vial settings, then reboot the keyboard.
        #[arg(long)]
        reset: bool,
        /// Skip the interactive confirmation prompt when resetting.
        #[arg(long)]
        yes: bool,
    },
    /// Stream a live 16-band system audio spectrum analyzer to the CTRL87 display and/or key backlights.
    Spectrum {
        /// Visualizer style (`vu`, `mirror`, `fire`, `scope`, `tunnel`, `rain`, `headbopper`; legacy aliases `synth`, `theme`, `rooster`, `shades`).
        #[arg(long, value_enum, default_value_t = CliSpectrumStyle::Vu)]
        style: CliSpectrumStyle,
        /// Override colour theme / character index (`0..=15`; omit to use and hot-reload the Companion app's `spectrum.json`).
        #[arg(long)]
        theme: Option<u8>,
        /// Target LED surface (`screen`, `keys`, or `both`).
        #[arg(long, value_enum, default_value_t = CliSpectrumTarget::Both)]
        target: CliSpectrumTarget,
        /// Keyboard link (`auto`, `usb`, or `wireless`).
        #[arg(long, value_enum, default_value_t = CliSpectrumTransport::Auto)]
        transport: CliSpectrumTransport,
        /// Target update rate in Hz (`5..=50`).
        #[arg(long, default_value_t = 30)]
        fps: u8,
        /// Sensitivity multiplier.
        #[arg(long, default_value_t = 1.0)]
        gain: f32,
        /// Noise floor in dBFS.
        #[arg(long, default_value_t = -54.0)]
        floor_db: f32,
        /// PulseAudio/PipeWire capture device (default: `@DEFAULT_MONITOR@`).
        #[arg(long)]
        device: Option<String>,
        /// Immediately clear the spectrum overlay and exit (returns to active Bank B slot).
        #[arg(long)]
        off: bool,
    },
}

#[derive(Subcommand)]
enum ConfigCommand {
    /// Show all live keyboard settings (default).
    Show,
    /// Configure the 16x12 dot-matrix display.
    Display {
        #[arg(long, conflicts_with = "off")]
        on: bool,
        #[arg(long, conflicts_with = "on")]
        off: bool,
        #[arg(long)]
        slot: Option<u8>,
        #[arg(long)]
        level: Option<u8>,
        #[arg(long)]
        speed: Option<u8>,
        #[arg(long, conflicts_with = "rainbow")]
        colour: Option<u8>,
        #[arg(long, conflicts_with = "colour")]
        rainbow: bool,
        #[arg(long, value_parser = ["on", "off"])]
        labels: Option<String>,
    },
    /// Configure the 5 Esc logo LEDs (LEDs 0-4).
    Logo {
        #[arg(long, conflicts_with = "off")]
        on: bool,
        #[arg(long, conflicts_with = "on")]
        off: bool,
        #[arg(long)]
        mode: Option<u8>,
        #[arg(long)]
        level: Option<u8>,
        #[arg(long)]
        speed: Option<u8>,
        #[arg(long, conflicts_with = "rainbow")]
        colour: Option<u8>,
        #[arg(long, conflicts_with = "colour")]
        rainbow: bool,
    },
    /// Configure power, deep sleep, idle clock scaling, and lighting idle dim/off timers.
    Power {
        /// Automatic deep sleep (`off` or `10..3600` seconds).
        #[arg(long)]
        deep: Option<String>,
        /// Idle clock scaling (`off`, `pll`, or `idle`).
        #[arg(long)]
        slow: Option<String>,
        /// Lighting idle dim timeout (`off` or `10..3600` seconds).
        #[arg(long)]
        dim_after: Option<String>,
        /// Lighting idle shutoff timeout (`off` or `10..3600` seconds).
        #[arg(long)]
        off_after: Option<String>,
        /// Dimmed brightness percentage (`5..90`).
        #[arg(long)]
        dim_percent: Option<u8>,
    },
    /// Export, import, fill, or activate custom per-key static RGB backlight colours.
    Backlight {
        #[command(subcommand)]
        action: BacklightCommand,
    },
}

#[derive(Subcommand)]
enum BacklightCommand {
    /// Read the keyboard's 84-key static RGB colours and save them as JSON.
    Export { file: PathBuf },
    /// Load an 84-key RGB JSON file onto the keyboard and activate custom mode.
    Import { file: PathBuf },
    /// Fill all 84 keys with a single `#RRGGBB` or `RRGGBB` colour.
    Fill { color: String },
    /// Switch the key backlight into custom static mode.
    Mode,
}

#[derive(Subcommand)]
enum WirelessCommand {
    /// Show battery and wireless output status (default).
    Status,
    /// Switch active output (`usb`, `2.4g`, `bt1`, `bt2`, `bt3`).
    Output { target: String },
    /// Start pairing (`2.4g`, `bt1`, `bt2`, `bt3`; Bluetooth clears the slot's existing bond).
    Pair { target: String },
}

#[derive(Clone, Copy, ValueEnum)]
enum CliScaleMode {
    Fit,
    Crop,
}

impl From<CliScaleMode> for ScaleMode {
    fn from(value: CliScaleMode) -> Self {
        match value {
            CliScaleMode::Fit => Self::Fit,
            CliScaleMode::Crop => Self::CenterCrop,
        }
    }
}

#[derive(Clone, Copy, ValueEnum)]
enum CliFilter {
    Smooth,
    Nearest,
}

impl From<CliFilter> for DownscaleFilter {
    fn from(value: CliFilter) -> Self {
        match value {
            CliFilter::Smooth => Self::Smooth,
            CliFilter::Nearest => Self::Nearest,
        }
    }
}

#[derive(Clone, Copy, ValueEnum)]
enum CliEncoding {
    Rgb565,
    Rgb888,
    Mono,
}

#[derive(Clone, Copy, ValueEnum)]
enum CliSpectrumStyle {
    #[value(alias = "bars")]
    Vu,
    Theme,
    Synth,
    Mirror,
    Fire,
    Scope,
    Tunnel,
    Rain,
    #[value(alias = "rooster")]
    Headbopper,
    Shades,
}

impl From<CliSpectrumStyle> for SpectrumStyle {
    fn from(value: CliSpectrumStyle) -> Self {
        match value {
            CliSpectrumStyle::Vu => Self::Vu,
            CliSpectrumStyle::Theme => Self::Theme,
            CliSpectrumStyle::Synth => Self::Synth,
            CliSpectrumStyle::Mirror => Self::Mirror,
            CliSpectrumStyle::Fire => Self::Fire,
            CliSpectrumStyle::Scope => Self::Scope,
            CliSpectrumStyle::Tunnel => Self::Tunnel,
            CliSpectrumStyle::Rain => Self::Rain,
            CliSpectrumStyle::Headbopper => Self::Rooster,
            CliSpectrumStyle::Shades => Self::Shades,
        }
    }
}

#[derive(Clone, Copy, ValueEnum)]
enum CliSpectrumTarget {
    Screen,
    Keys,
    Both,
}

impl From<CliSpectrumTarget> for SpectrumTarget {
    fn from(value: CliSpectrumTarget) -> Self {
        match value {
            CliSpectrumTarget::Screen => Self::Screen,
            CliSpectrumTarget::Keys => Self::Keys,
            CliSpectrumTarget::Both => Self::Both,
        }
    }
}

#[derive(Clone, Copy, ValueEnum)]
enum CliSpectrumTransport {
    Auto,
    Usb,
    Wireless,
}

impl From<CliSpectrumTransport> for SpectrumTransportMode {
    fn from(value: CliSpectrumTransport) -> Self {
        match value {
            CliSpectrumTransport::Auto => Self::Auto,
            CliSpectrumTransport::Usb => Self::Usb,
            CliSpectrumTransport::Wireless => Self::Wireless,
        }
    }
}

impl From<CliEncoding> for SlotEncoding {
    fn from(value: CliEncoding) -> Self {
        match value {
            CliEncoding::Rgb565 => Self::Rgb565,
            CliEncoding::Rgb888 => Self::Rgb888,
            CliEncoding::Mono => Self::Mono,
        }
    }
}

#[derive(clap::Args)]
struct WriteArgs {
    /// Do not ask for confirmation.
    #[arg(long)]
    yes: bool,
    /// Where to save the whole flash before writing [default: ctrl87-backup-<unix time>.bin].
    #[arg(long, value_name = "FILE")]
    backup_to: Option<PathBuf>,
    #[command(flatten)]
    stage: StageArgs,
}

/// Per-slot budget entry for CLI reporting.
struct PackSlotSummary {
    label: String,
    enabled: bool,
    encoding: SlotEncoding,
    frame_count: u16,
    packed_bytes: usize,
}

/// Budget and contents summary for a Bank B Asset Partition.
struct PackSummary {
    total_bytes: usize,
    max_bytes: usize,
    has_lighting_tables: bool,
    has_key_labels: bool,
    enabled_slots: usize,
    slots: Vec<PackSlotSummary>,
}

impl PackSummary {
    fn from_library(budget: &BudgetSummary) -> Self {
        let slots = budget
            .slots
            .iter()
            .map(|s| PackSlotSummary {
                label: s.id.clone(),
                enabled: s.enabled,
                encoding: s.encoding,
                frame_count: s.frame_count,
                packed_bytes: s.packed_bytes,
            })
            .collect();
        Self {
            total_bytes: budget.total_bytes,
            max_bytes: budget.max_bytes,
            has_lighting_tables: budget.lighting_tables_bytes > 0,
            has_key_labels: budget.key_labels_bytes > 0,
            enabled_slots: budget.enabled_slot_count,
            slots,
        }
    }

    fn from_partition(partition: &AssetPartition, total_bytes: usize) -> Self {
        let slots = partition
            .display_slots
            .iter()
            .enumerate()
            .map(|(i, slot)| PackSlotSummary {
                label: format!("slot-{i}"),
                enabled: true,
                encoding: slot.encoding,
                frame_count: slot.frame_count,
                packed_bytes: slot.packed_bytes(),
            })
            .collect();
        Self {
            total_bytes,
            max_bytes: asset_partition::MAX_SIZE,
            has_lighting_tables: partition.lighting_tables.is_some(),
            has_key_labels: partition.key_labels.is_some(),
            enabled_slots: partition.display_slots.len(),
            slots,
        }
    }

    fn format(&self) -> String {
        use std::fmt::Write as _;

        let mut out = String::new();
        #[allow(clippy::cast_precision_loss)]
        let used_kib = self.total_bytes as f64 / 1024.0;
        #[allow(clippy::cast_precision_loss)]
        let max_kib = self.max_bytes as f64 / 1024.0;
        #[allow(clippy::cast_precision_loss)]
        let pct = (self.total_bytes as f64 / self.max_bytes as f64) * 100.0;
        let _ = writeln!(
            out,
            "Asset Partition budget: {} / {} bytes ({used_kib:.1} / {max_kib:.0} KiB, {pct:.1}%)",
            self.total_bytes, self.max_bytes
        );
        let _ = writeln!(
            out,
            "  lighting tables: {}, key labels: {}, display slots: {} enabled ({} total)",
            if self.has_lighting_tables { "yes" } else { "no" },
            if self.has_key_labels { "yes" } else { "no" },
            self.enabled_slots,
            self.slots.len(),
        );
        for slot in &self.slots {
            let enc = match slot.encoding {
                SlotEncoding::Mono => "Mono",
                SlotEncoding::Rgb565 => "Rgb565",
                SlotEncoding::Rgb888 => "Rgb888",
            };
            let state = if slot.enabled { "" } else { " [disabled]" };
            let _ = writeln!(
                out,
                "  - {:<24} {:<6} {:>3} frame(s)  {:>6} bytes{state}",
                slot.label, enc, slot.frame_count, slot.packed_bytes
            );
        }
        out
    }
}

/// What a write command writes.
enum Target {
    BankA(Vec<u8>),
    AssetPartition { pack: Vec<u8>, summary: PackSummary },
    BankAAndAssets { image: Vec<u8>, pack: Vec<u8>, summary: PackSummary },
    VendorBankB(Vec<u8>),
    Restore(Vec<u8>),
}

impl Target {
    fn plan(&self, current: &[u8]) -> ctrl87_core::Result<WritePlan> {
        match self {
            Self::BankA(image) => write::plan_bank_a(current, image),
            Self::AssetPartition { pack, .. } => write::plan_asset_partition(current, pack),
            Self::BankAAndAssets { image, pack, .. } => write::plan_bank_a_and_assets(current, image, pack),
            Self::VendorBankB(file) => write::plan_vendor_bank_b(current, file),
            Self::Restore(backup) => write::plan_restore(current, backup),
        }
    }

    fn pack_summary(&self) -> Option<&PackSummary> {
        match self {
            Self::AssetPartition { summary, .. } | Self::BankAAndAssets { summary, .. } => Some(summary),
            Self::BankA(_) | Self::VendorBankB(_) | Self::Restore(_) => None,
        }
    }
}

#[derive(clap::Args)]
struct StageArgs {
    /// Extract the stage loader from this `bootx_v1.13.9.zip` instead of downloading it from NationalChip.
    #[arg(long, value_name = "ZIP")]
    bootx_zip: Option<PathBuf>,
}

impl StageArgs {
    /// The stage loader, obtained before the keyboard is touched: from the zip if given, else the cache or
    /// NationalChip.
    fn load(&self) -> CliResult<Container> {
        let cache = Cache::default_location().ok_or("no per-user data directory (HOME is not set)")?;
        if let Some(path) = &self.bootx_zip {
            return Ok(BootxZip::new(path, cache).load()?);
        }
        if cache.load().is_none() {
            eprintln!("Downloading NationalChip's flash tool to extract the stage loader (once)…");
        }
        Ok(NationalChipDownload { cache }.load()?)
    }
}

fn main() -> ExitCode {
    let result = match Cli::parse().command {
        Command::Inspect { file } => inspect(&file),
        Command::Status => status(),
        Command::EnterLoader => enter_loader(),
        Command::LeaveLoader { stage } => leave_loader(&stage),
        Command::Dump { output, force, stage } => dump(&output, force, &stage),
        Command::Flash { image, release, repo, assets, write } => {
            let fw = match (image, release) {
                (Some(path), None) => read_abin(&path),
                (None, Some(tag)) => download_release(&repo, &tag),
                _ => unreachable!("clap enforces exactly one of image or --release"),
            };
            fw.and_then(|image| match assets {
                Some(src) => {
                    let (pack, summary) = load_asset_pack(&src)?;
                    write_cmd(&Target::BankAAndAssets { image, pack, summary }, &write)
                }
                None => write_cmd(&Target::BankA(image), &write),
            })
        }
        Command::Pack { library, output } => pack_cmd(&library, &output),
        Command::FlashAssets { source, write } => load_asset_pack(&source)
            .and_then(|(pack, summary)| write_cmd(&Target::AssetPartition { pack, summary }, &write)),
        Command::Releases { repo, include_prereleases } => list_releases(&repo, include_prereleases),
        Command::InstallVendor { update_file, write } => {
            read_abin(&update_file).and_then(|d| write_cmd(&Target::VendorBankB(d), &write))
        }
        Command::Restore { backup, write } => read_dump(&backup).and_then(|d| write_cmd(&Target::Restore(d), &write)),
        Command::Extract { source, library, out, scale, no_gif, list } => {
            extract(&source, library.as_deref(), &out, scale, !no_gif, list)
        }
        Command::ImportMedia { library, file, name, scale, filter, encoding, max_frames, reactive_speed } => {
            let opts = MediaImportOptions {
                scale_mode: scale.into(),
                filter: filter.into(),
                encoding: encoding.into(),
                max_frames,
                reactive_speed,
            };
            import_media_cmd(&library, &file, name.as_deref(), opts)
        }
        Command::Info => info_cmd(),
        Command::Config { action } => config_cmd(action.unwrap_or(ConfigCommand::Show)),
        Command::Wireless { action } => wireless_cmd(action.unwrap_or(WirelessCommand::Status)),
        Command::Crash { clear } => crash_cmd(clear),
        Command::Keymap { reset, yes } => keymap_cmd(reset, yes),
        Command::Spectrum { style, theme, target, transport, fps, gain, floor_db, device, off } => {
            if off {
                spectrum::clear_spectrum(transport.into()).map_err(Into::into)
            } else {
                let cfg = SpectrumConfig {
                    style: style.into(),
                    theme,
                    target: target.into(),
                    transport: transport.into(),
                    fps,
                    gain,
                    floor_db,
                    device,
                };
                spectrum::run_spectrum(&cfg, &CancelToken::new()).map_err(Into::into)
            }
        }
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            if let Some(ctrl87_core::Error::UsbPermission(_)) = e.downcast_ref() {
                eprintln!("\nInstall the udev rules with:\n\n{}", udev::install_command());
            }
            ExitCode::FAILURE
        }
    }
}

fn status() -> CliResult {
    println!("{}", device::detect()?);
    Ok(())
}

fn info_cmd() -> CliResult {
    let info = config::read_firmware_info()?;
    println!("Version: {}", info.version);
    if let (Some(free), Some(total)) = (info.stack_free, info.stack_total) {
        println!("Stack free: {free} / {total} B");
    }
    if let Some(usb) = info.usb_state {
        println!("USB: {usb}");
    }
    if let Some(out) = info.output {
        match info.radio_summary {
            Some(r) => println!("Output: {out} (radio: {r})"),
            None => println!("Output: {out}"),
        }
    }
    match info.diag {
        Some(d) => println!(
            "Diagnostics: crash={} logs={} console={}",
            if d.crash { "enabled" } else { "stripped" },
            if d.logs { "enabled" } else { "stripped" },
            if d.console { "enabled" } else { "stripped" },
        ),
        None => println!("Diagnostics: not reported by this firmware"),
    }
    Ok(())
}

fn parse_off_or_secs(s: &str) -> CliResult<Option<u16>> {
    if s.eq_ignore_ascii_case("off") || s == "0" {
        return Ok(None);
    }
    let secs: u16 = s.parse().map_err(|_| format!("expected 'off' or seconds (10..3600), got '{s}'"))?;
    Ok(Some(secs))
}

fn parse_hex_rgb(s: &str) -> CliResult<[u8; 3]> {
    let clean = s.trim().strip_prefix('#').unwrap_or(s.trim());
    if clean.len() != 6 || !clean.is_ascii() {
        return Err(format!("expected RRGGBB hex colour, got '{s}'").into());
    }
    let r = u8::from_str_radix(&clean[0..2], 16)?;
    let g = u8::from_str_radix(&clean[2..4], 16)?;
    let b = u8::from_str_radix(&clean[4..6], 16)?;
    Ok([r, g, b])
}

#[allow(clippy::too_many_lines)]
fn config_cmd(action: ConfigCommand) -> CliResult {
    match action {
        ConfigCommand::Show => {
            let cfg = config::read_config()?;
            if let Some(d) = cfg.display {
                println!(
                    "Display: {} slot {}/{} level {} speed {} colour {:?} labels={}",
                    if d.on { "on" } else { "off" },
                    d.slot,
                    d.slot_count,
                    d.level,
                    d.speed,
                    d.colour,
                    if d.key_labels { "on" } else { "off" },
                );
            } else if let Some(labels) = cfg.display_key_labels {
                println!("Display key labels: {}", if labels { "on" } else { "off" });
            }
            if let Some(l) = cfg.logo {
                println!(
                    "Esc Logo: {} mode={} level {} speed {} colour {:?}",
                    if l.on { "on" } else { "off" },
                    l.mode.label(),
                    l.level,
                    l.speed,
                    l.colour,
                );
            }
            if let Some(ds) = cfg.deep_sleep {
                match ds {
                    DeepSleep::Off => println!("Deep sleep: off"),
                    DeepSleep::AfterSeconds(s) => println!("Deep sleep: {s}s"),
                }
            }
            if let Some(slow) = cfg.slow_sleep {
                println!("Idle clock scaling: {}", slow.label());
            }
            if let Some(idle) = cfg.lighting_idle {
                println!(
                    "Lighting idle: dim={}s off={}s dim_percent={}%",
                    idle.dim_after_secs, idle.off_after_secs, idle.dim_percent
                );
            }
        }
        ConfigCommand::Display { on, off, slot, level, speed, colour, rainbow, labels } => {
            if on {
                let d = config::set_display_on(true)?;
                println!("Display: on (slot {}, level {}, speed {})", d.slot, d.level, d.speed);
            }
            if off {
                let _ = config::set_display_on(false)?;
                println!("Display: off");
            }
            if let Some(s) = slot {
                let d = config::set_display_slot(s)?;
                println!("Display slot: {}", d.slot);
            }
            if let Some(l) = level {
                let d = config::set_display_level(l)?;
                println!("Display level: {}", d.level);
            }
            if let Some(sp) = speed {
                let d = config::set_display_speed(sp)?;
                println!("Display speed: {}", d.speed);
            }
            if rainbow {
                let _ = config::set_display_colour(ZoneColour::Rainbow)?;
                println!("Display colour: rainbow");
            } else if let Some(c) = colour {
                let _ = config::set_display_colour(ZoneColour::Fixed(c))?;
                println!("Display colour: {c}");
            }
            if let Some(l) = labels {
                let enabled = l == "on";
                let actual = config::set_display_key_labels(enabled)?;
                println!("Display key labels: {}", if actual { "on" } else { "off" });
            }
        }
        ConfigCommand::Logo { on, off, mode, level, speed, colour, rainbow } => {
            if on {
                let _ = config::set_logo_on(true)?;
                println!("Esc logo: on");
            }
            if off {
                let _ = config::set_logo_on(false)?;
                println!("Esc logo: off");
            }
            if let Some(m) = mode {
                let parsed = LogoMode::from_u8(m).ok_or_else(|| format!("logo mode {m} is outside 0..=5"))?;
                let l = config::set_logo_mode(parsed)?;
                println!("Esc logo mode: {}", l.mode.label());
            }
            if let Some(lv) = level {
                let l = config::set_logo_level(lv)?;
                println!("Esc logo level: {}", l.level);
            }
            if let Some(sp) = speed {
                let l = config::set_logo_speed(sp)?;
                println!("Esc logo speed: {}", l.speed);
            }
            if rainbow {
                let _ = config::set_logo_colour(ZoneColour::Rainbow)?;
                println!("Esc logo colour: rainbow");
            } else if let Some(c) = colour {
                let _ = config::set_logo_colour(ZoneColour::Fixed(c))?;
                println!("Esc logo colour: {c}");
            }
        }
        ConfigCommand::Power { deep, slow, dim_after, off_after, dim_percent } => {
            if let Some(d) = deep {
                let setting = match parse_off_or_secs(&d)? {
                    None => DeepSleep::Off,
                    Some(s) => DeepSleep::AfterSeconds(s),
                };
                let actual = config::set_deep_sleep(setting)?;
                println!("Deep sleep: {actual:?}");
            }
            if let Some(sl) = slow {
                let mode = SlowSleepMode::parse_token(&sl)
                    .ok_or_else(|| format!("invalid slow mode '{sl}' (expected off, pll, or idle)"))?;
                let actual = config::set_slow_sleep(mode)?;
                println!("Idle clock scaling: {}", actual.label());
            }
            if let Some(dim) = dim_after {
                let cfg = config::set_lighting_idle_dim(parse_off_or_secs(&dim)?)?;
                println!(
                    "Lighting idle: dim={}s off={}s pct={}%",
                    cfg.dim_after_secs, cfg.off_after_secs, cfg.dim_percent
                );
            }
            if let Some(off) = off_after {
                let cfg = config::set_lighting_idle_off(parse_off_or_secs(&off)?)?;
                println!(
                    "Lighting idle: dim={}s off={}s pct={}%",
                    cfg.dim_after_secs, cfg.off_after_secs, cfg.dim_percent
                );
            }
            if let Some(pct) = dim_percent {
                let cfg = config::set_lighting_idle_percent(pct)?;
                println!(
                    "Lighting idle: dim={}s off={}s pct={}%",
                    cfg.dim_after_secs, cfg.off_after_secs, cfg.dim_percent
                );
            }
        }
        ConfigCommand::Backlight { action } => match action {
            BacklightCommand::Export { file } => {
                let colors = config::read_per_key_colors()?;
                std::fs::write(&file, colors.to_json_string()?)?;
                println!("Exported 84 per-key colours to {}", file.display());
            }
            BacklightCommand::Import { file } => {
                let text = std::fs::read_to_string(&file)?;
                let colors = PerKeyColors::from_json_str(&text)?;
                config::write_per_key_colors(&colors, true)?;
                println!("Imported 84 per-key colours from {} and activated custom mode", file.display());
            }
            BacklightCommand::Fill { color } => {
                let rgb = parse_hex_rgb(&color)?;
                config::fill_per_key_colors(rgb)?;
                println!("Filled all 84 keys with #{:02X}{:02X}{:02X}", rgb[0], rgb[1], rgb[2]);
            }
            BacklightCommand::Mode => {
                config::activate_custom_backlight_mode()?;
                println!("Switched key backlight to custom static mode");
            }
        },
    }
    Ok(())
}

fn wireless_cmd(action: WirelessCommand) -> CliResult {
    match action {
        WirelessCommand::Status => {
            let bat = config::read_battery()?;
            let state = match bat.state {
                BatteryChargeState::Charging => "charging",
                BatteryChargeState::Full => "full",
                BatteryChargeState::Discharging => "discharging",
            };
            println!("Battery: {}% ({} mV, {state})", bat.percent, bat.millivolts);
            let wl = config::read_wireless_status()?;
            println!("Output: {:?}", wl.output);
            if let Some(st) = wl.ble_state {
                println!("BLE: {st:?} (slot {})", wl.ble_slot.unwrap_or(1));
            }
        }
        WirelessCommand::Output { target } => {
            let out = match target.to_ascii_lowercase().as_str() {
                "usb" => WirelessOutput::Usb,
                "2.4g" | "radio" | "dongle" => WirelessOutput::Radio24G,
                "bt1" | "ble1" => WirelessOutput::Ble(1),
                "bt2" | "ble2" => WirelessOutput::Ble(2),
                "bt3" | "ble3" => WirelessOutput::Ble(3),
                _ => return Err(format!("unknown output '{target}' (expected usb, 2.4g, bt1, bt2, bt3)").into()),
            };
            let wl = config::set_wireless_output(out)?;
            println!("Active output: {:?}", wl.output);
        }
        WirelessCommand::Pair { target } => match target.to_ascii_lowercase().as_str() {
            "2.4g" | "radio" | "dongle" => println!("{}", config::pair_radio()?),
            "bt1" | "ble1" => println!("{}", config::pair_ble(1)?),
            "bt2" | "ble2" => println!("{}", config::pair_ble(2)?),
            "bt3" | "ble3" => println!("{}", config::pair_ble(3)?),
            _ => return Err(format!("unknown pairing target '{target}' (expected 2.4g, bt1, bt2, bt3)").into()),
        },
    }
    Ok(())
}

fn crash_cmd(clear: bool) -> CliResult {
    let status = if clear { config::clear_crash_log()? } else { config::read_crash_log()? };
    match status {
        CrashLogStatus::Unavailable => println!("Crash log not available (firmware built without diag-crash)"),
        CrashLogStatus::Available { raw, .. } => println!("{raw}"),
    }
    Ok(())
}

fn keymap_cmd(reset: bool, yes: bool) -> CliResult {
    if !reset {
        let km = config::read_keymap_status()?;
        println!("{}", km.raw);
        return Ok(());
    }
    if !yes {
        eprint!("Erase all stored Vial layers, macros, combos, and settings and reboot? [y/N] ");
        let _ = std::io::stderr().flush();
        let mut line = String::new();
        std::io::stdin().lock().read_line(&mut line)?;
        if !matches!(line.trim().to_ascii_lowercase().as_str(), "y" | "yes") {
            println!("Cancelled.");
            return Ok(());
        }
    }
    config::reset_keymap()?;
    println!("Keymap & Vial storage erased; keyboard is rebooting.");
    Ok(())
}

fn enter_loader() -> CliResult {
    let state = device::detect()?;
    eprintln!("found: {state}");
    device::enter_loader(&state)?;
    println!("in loader mode");
    Ok(())
}

fn leave_loader(stage: &StageArgs) -> CliResult {
    let keyboard = Ctrl87::new(stage.load()?);
    keyboard.close_session(keyboard.open_session()?)?;
    println!("left the loader; the keyboard restarts into its firmware");
    Ok(())
}

fn dump(output: &Path, force: bool, stage: &StageArgs) -> CliResult {
    if output.exists() && !force {
        return Err(format!("{} exists; pass --force to overwrite it", output.display()).into());
    }
    let keyboard = Ctrl87::new(stage.load()?);
    let found = keyboard.detect()?;
    eprintln!("found: {found}");
    keyboard.enter_loader(&found)?;
    let mut session = keyboard.open_session()?;
    let mut progress = CliProgress { label: "", total: 0 };
    let data = ops::full_dump(&mut session, &mut progress, &CancelToken::new())?;
    save_dump(output, &data)?;
    eprintln!("leaving the loader (rewrites the erased sector 0xED000 with 0xFF to clear the boot mode)");
    keyboard.close_session(session)?;
    println!("the keyboard restarts into its firmware");
    Ok(())
}

/// Saves a dump and its `sha256sum`-style `.sha256` file.
fn save_dump(output: &Path, data: &[u8]) -> CliResult {
    let sha = stage::sha256_hex(data);
    std::fs::write(output, data).map_err(|e| format!("{}: {e}", output.display()))?;
    let name = output.file_name().map_or_else(|| output.display().to_string(), |n| n.to_string_lossy().into_owned());
    let sidecar = PathBuf::from(format!("{}.sha256", output.display()));
    std::fs::write(&sidecar, format!("{sha}  {name}\n")).map_err(|e| format!("{}: {e}", sidecar.display()))?;
    println!("saved {} (SHA-256 {sha})", output.display());
    Ok(())
}

fn read_file(path: &Path) -> CliResult<Vec<u8>> {
    Ok(std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?)
}

/// An ABIN image, checked before the keyboard is touched.
fn read_abin(path: &Path) -> CliResult<Vec<u8>> {
    let data = read_file(path)?;
    abin::parse(&data).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(data)
}

/// A full flash dump, checked before the keyboard is touched.
fn read_dump(path: &Path) -> CliResult<Vec<u8>> {
    let data = read_file(path)?;
    if data.len() != FLASH_SIZE as usize {
        return Err(
            format!("{} is {:#x} bytes, not a {FLASH_SIZE:#x}-byte flash dump", path.display(), data.len()).into()
        );
    }
    Ok(data)
}

/// Loads and validates a Bank B Asset Partition from either an Asset Library directory or a pre-packed `.bin` file.
fn load_asset_pack(source: &Path) -> CliResult<(Vec<u8>, PackSummary)> {
    if source.is_dir() {
        let lib = AssetLibrary::open(source)?;
        let budget = lib.budget();
        let pack = lib.to_asset_partition()?.pack()?;
        return Ok((pack, PackSummary::from_library(&budget)));
    }
    let data = read_file(source)?;
    if data.len() > asset_partition::MAX_SIZE {
        return Err(ctrl87_core::Error::DoesNotFit {
            region: "asset partition",
            len: data.len(),
            capacity: u32::try_from(asset_partition::MAX_SIZE).expect("MAX_SIZE fits in u32"),
        }
        .into());
    }
    let partition = AssetPartition::parse(&data).map_err(|e| format!("{}: {e}", source.display()))?;
    let packed_len = partition.packed_size().map_err(|e| format!("{}: {e}", source.display()))?;
    let summary = PackSummary::from_partition(&partition, packed_len);
    Ok((data, summary))
}

fn pack_cmd(library: &Path, output: &Path) -> CliResult {
    let lib = AssetLibrary::open(library)?;
    let budget = lib.budget();
    let summary = PackSummary::from_library(&budget);
    print!("{}", summary.format());
    let pack = lib.to_asset_partition()?.pack()?;
    if let Some(parent) = output.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
    }
    std::fs::write(output, &pack).map_err(|e| format!("{}: {e}", output.display()))?;
    println!("wrote {} ({} bytes, SHA-256 {})", output.display(), pack.len(), stage::sha256_hex(&pack));
    Ok(())
}

fn write_cmd(target: &Target, args: &WriteArgs) -> CliResult {
    let backup = args.backup_to.clone().unwrap_or_else(|| {
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
        PathBuf::from(format!("ctrl87-backup-{now}.bin"))
    });
    if backup.exists() {
        return Err(format!("{} exists; choose another --backup-to", backup.display()).into());
    }
    let keyboard = Ctrl87::new(args.stage.load()?);
    let found = keyboard.detect()?;
    eprintln!("found: {found}");
    keyboard.enter_loader(&found)?;
    let mut session = keyboard.open_session()?;
    let mut progress = CliProgress { label: "", total: 0 };
    let cancel = CancelToken::new();
    let current = ops::full_dump(&mut session, &mut progress, &cancel)?;
    save_dump(&backup, &current)?;

    let plan = match target.plan(&current) {
        Ok(plan) => plan,
        Err(e) => {
            keyboard.close_session(session)?;
            return Err(e.into());
        }
    };
    if plan.is_empty() {
        keyboard.close_session(session)?;
        println!("the keyboard already holds this; nothing written");
        return Ok(());
    }
    if let Some(summary) = target.pack_summary() {
        print!("{}", summary.format());
    }
    describe(&plan);
    if matches!(target, Target::VendorBankB(_)) {
        println!(
            "warning: installing vendor firmware in bank B overwrites any Bank B Asset Partition (0x78000-0xED000)"
        );
    }
    if let Target::Restore(b) = target
        && write::boot_area_differs(&current, b)
    {
        println!("note: the backup's boot area (0x0-0x2000) differs from the keyboard's; it is not written");
    }
    if !args.yes && !confirm()? {
        keyboard.close_session(session)?;
        println!("nothing written");
        return Ok(());
    }
    if let Err(e) = write::execute(&mut session, &plan, &mut progress, &cancel) {
        eprintln!(
            "The write did not complete. The keyboard is still in the loader; run the command again, or restore the \
             backup with `ctrl87 restore {}`.",
            backup.display()
        );
        return Err(e.into());
    }
    keyboard.close_session(session)?;
    println!("written and verified; the keyboard restarts into its firmware");
    Ok(())
}

fn describe(plan: &WritePlan) {
    println!("will erase and program {:#x} bytes:", plan.bytes());
    for run in &plan.runs {
        println!("  {:#08x}..{:#08x}  {}", run.start, run.end, flashmap::region_name(run.start));
    }
    if let Some(banks) = &plan.boot.banks {
        for bank in banks {
            match &bank.image {
                Ok(h) => println!("afterwards bank {:?}: valid, boot_ver {:#x}", bank.bank, h.boot_ver),
                Err(e) => println!("afterwards bank {:?}: invalid ({e})", bank.bank),
            }
        }
    }
    if let Some(bank) = plan.boot.boots {
        println!("the keyboard will boot bank {bank:?}");
    }
}

fn confirm() -> CliResult<bool> {
    println!(
        "\nBefore writing: the USB cable is short and seated firmly, directly in the computer; the battery is charged; \
         do not touch the keyboard until it restarts."
    );
    print!("Type 'write' to erase and program these sectors: ");
    std::io::stdout().flush()?;
    let mut line = String::new();
    std::io::stdin().lock().read_line(&mut line)?;
    Ok(line.trim() == "write")
}

/// Progress as a percentage on one stderr line per phase.
struct CliProgress {
    label: &'static str,
    total: u64,
}

impl Progress for CliProgress {
    fn phase(&mut self, phase: Phase, total: u64) {
        self.label = match phase {
            Phase::Read => "reading",
            Phase::Verify => "verifying",
            Phase::Write => "writing",
            _ => "working",
        };
        self.total = total.max(1);
        self.advance(0);
    }

    fn advance(&mut self, done: u64) {
        eprint!("\r{:<10}{:>3}%", self.label, done * 100 / self.total);
        if done >= self.total {
            eprintln!();
        }
        let _ = std::io::stderr().flush();
    }
}

fn inspect(file: &Path) -> Result<(), Box<dyn std::error::Error>> {
    let data = std::fs::read(file).map_err(|e| format!("{}: {e}", file.display()))?;
    if data.len() == FLASH_SIZE as usize {
        inspect_dump(&data);
        return Ok(());
    }
    let header = abin::parse(&data).map_err(ctrl87_core::Error::from)?;
    println!("ABIN image, valid");
    print_header(&header, "  ");
    for (slot, name) in [(&BANK_A_IMAGE, "bank A"), (&BANK_B, "bank B")] {
        match flashmap::check_fits(&header, slot, name) {
            Ok(()) => println!("  fits {name}"),
            Err(e) => println!("  {e}"),
        }
    }
    Ok(())
}

fn inspect_dump(flash: &[u8]) {
    println!("flash dump ({FLASH_SIZE:#x} bytes)");
    let report = flashmap::boot_report(flash);
    let Some(banks) = report.banks else {
        println!("  BENV invalid: the bootloader hangs");
        return;
    };
    for bank in &banks {
        match &bank.image {
            Ok(header) => {
                println!("  bank {:?} at {:#x}: valid", bank.bank, bank.offset);
                print_header(header, "    ");
            }
            Err(e) => println!("  bank {:?} at {:#x}: invalid ({e})", bank.bank, bank.offset),
        }
    }
    match report.boots {
        Some(Bank::A) => println!("  boots bank A"),
        Some(Bank::B) => println!("  boots bank B"),
        None => println!("  no valid bank: the bootloader hangs"),
    }
}

fn print_header(h: &Header, indent: &str) {
    println!("{indent}length      {:#x} bytes", h.image_len());
    println!("{indent}boot_ver    {:#x}", h.boot_ver);
    println!("{indent}entry       {:#010x}", h.entry);
    println!("{indent}load        {:#010x}", h.load_addr);
    println!("{indent}build stamp {:#010x}", h.build_stamp);
}

fn github_source(repo: &str) -> GitHubReleases {
    let token = std::env::var("GITHUB_TOKEN").ok().filter(|t| !t.is_empty());
    GitHubReleases::new(repo).with_token(token)
}

fn list_releases(repo: &str, include_prereleases: bool) -> CliResult {
    let all = github_source(repo).list()?;
    let shown: Vec<_> = all.iter().filter(|r| include_prereleases || !r.prerelease).collect();
    if shown.is_empty() {
        println!("no firmware releases found in {repo}");
        return Ok(());
    }
    for r in shown {
        let date = r.published_at.as_deref().and_then(|s| s.get(..10)).unwrap_or("----------");
        let pre = if r.prerelease { " [prerelease]" } else { "" };
        println!("{:<14} {}  {} ({} bytes){pre}", r.tag, date, r.asset.name, r.asset.size);
    }
    Ok(())
}

fn download_release(repo: &str, selector: &str) -> CliResult<Vec<u8>> {
    let source = github_source(repo);
    let all = source.list()?;
    let rel = releases::find_release(&all, selector)?;
    eprintln!("downloading {} ({}, {} bytes) from {repo}…", rel.tag, rel.asset.name, rel.asset.size);
    let bytes = source.download(rel)?;
    eprintln!("verified {} (SHA-256 {})", rel.asset.name, stage::sha256_hex(&bytes));
    Ok(bytes)
}

fn extract_to_library(lib_dir: &Path, data: &[u8], registry: &ExtractorRegistry) -> CliResult {
    let backup_sha = (data.len() == FLASH_SIZE as usize).then(|| stage::sha256_hex(data));
    let (lib, status) = if lib_dir.join(MANIFEST_FILE).exists() {
        let mut existing = AssetLibrary::open(lib_dir)?;
        let status = existing.populate_from_stock_bytes(data, registry, backup_sha)?;
        (existing, status)
    } else {
        match AssetLibrary::extract_from_bytes(lib_dir, data, registry, backup_sha)? {
            ExtractResult::Extracted { library, status } => (library, status),
            ExtractResult::Unsupported { warning, .. } => return Err(warning.into()),
        }
    };
    match status {
        ExtractionStatus::Extracted {
            profile_id,
            firmware_version,
            slot_count,
            has_legacy_custom_picture,
            has_legacy_custom_gif,
            ..
        } => {
            println!(
                "extracted stock fw {firmware_version} ({profile_id}, {slot_count} stock/legacy slot(s), \
                 legacy picture: {}, legacy GIF: {}) into {}",
                if has_legacy_custom_picture { "yes" } else { "no" },
                if has_legacy_custom_gif { "yes" } else { "no" },
                lib_dir.display(),
            );
            let summary = PackSummary::from_library(&lib.budget());
            print!("{}", summary.format());
            Ok(())
        }
        ExtractionStatus::UnsupportedFirmware { warning, .. } => Err(warning.into()),
    }
}

fn extract(source: &Path, library: Option<&Path>, out: &Path, scale: u32, write_gif: bool, list: bool) -> CliResult {
    let data = read_file(source)?;
    let registry = ExtractorRegistry::builtin();

    if let Some(lib_dir) = library {
        return extract_to_library(lib_dir, &data, &registry);
    }

    let Some((_, detected)) = registry.detect(&data) else {
        let versions = registry.supported_versions().join(", ");
        return Err(
            format!("{}: unsupported firmware image (supported stock versions: {versions})", source.display()).into()
        );
    };

    if detected.profile_id == "fw-1.13" {
        let fw = Fw113Source::parse(&data)?;
        if list {
            println!(
                "fw {} ({}) at file offset {:#X}; pixel map = 89 + 16 r + c: {}",
                detected.firmware_version,
                detected.profile_id,
                fw.base_offset(),
                display::check_pixel_map(&fw)?
            );
            for group in display::extract_groups(&fw)? {
                let non_empty = group.frames.iter().filter(|f| f.lit_pixels() > 0).count();
                println!(
                    "{:<13} {:<6} {:>3} images, {:>3} with pixels  {}",
                    group.name,
                    group.format,
                    group.frames.len(),
                    non_empty,
                    group.location
                );
            }
            let light = lighting::extract_lighting(&fw)?;
            println!(
                "lighting      json   hue wheel ({}), breath ({}), colours ({}), saved settings: {}, custom profiles: {}",
                light.hue_wheel.len(),
                light.breath_curve.len(),
                light.colour_table.len(),
                if light.saved_settings.is_some() { "yes" } else { "no" },
                light.custom_profiles.as_ref().map_or(0, Vec::len),
            );
            return Ok(());
        }

        let display_dir = out.join("display");
        let report = display::write_display_assets(&fw, &display_dir, display::RenderOptions { scale, write_gif })?;
        let lighting_path = out.join("lighting.json");
        lighting::write_lighting_json(&fw, &lighting_path)?;
        println!(
            "extracted {} display files ({}) and {} to {}",
            report.files_written,
            report.groups.join(", "),
            lighting_path.display(),
            out.display()
        );
        return Ok(());
    }

    let Some(extracted) = registry.extract(&data)? else {
        return Err(format!("{}: extractor profile {} did not match", source.display(), detected.profile_id).into());
    };
    if list {
        println!(
            "fw {} ({}) at file offset {:#X}: {} Display Slot(s)",
            extracted.firmware_version,
            extracted.profile_id,
            detected.base_offset,
            extracted.display_slots.len(),
        );
        for slot in &extracted.display_slots {
            println!("  - {:<24} {} frame(s)", slot.id, slot.slot.frame_count);
        }
        return Ok(());
    }
    Err(format!("profile {} supports Asset Library extraction; pass `--library <DIR>`", extracted.profile_id).into())
}

fn import_media_cmd(library: &Path, file: &Path, name: Option<&str>, opts: MediaImportOptions) -> CliResult {
    let mut lib = if library.join(MANIFEST_FILE).exists() {
        AssetLibrary::open(library)?
    } else {
        let lib = AssetLibrary::init_custom_only(library)?;
        println!("initialized custom-only Asset Library at {}", library.display());
        lib
    };
    let entry = lib.import_media_file(file, name, opts)?;
    println!(
        "imported '{}' as slot '{}' ({} frame(s), {} bytes)",
        entry.name,
        entry.id,
        entry.frame_count,
        entry.packed_bytes(),
    );
    let summary = PackSummary::from_library(&lib.budget());
    print!("{}", summary.format());
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::*;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(prefix: &str) -> Self {
            static SEQ: AtomicU64 = AtomicU64::new(0);
            let n = SEQ.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!("ctrl87-cli-test-{prefix}-{}-{n}", std::process::id()));
            std::fs::create_dir_all(&dir).expect("create temp dir");
            Self(dir)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn cli_parses_pack_flash_assets_and_combined_flash() {
        let cli = Cli::try_parse_from(["ctrl87", "pack", "my-lib", "-o", "out.bin"]).expect("parse pack");
        assert!(matches!(
            cli.command,
            Command::Pack { library, output } if library == Path::new("my-lib") && output == Path::new("out.bin")
        ));

        let cli = Cli::try_parse_from(["ctrl87", "flash-assets", "out.bin", "--yes"]).expect("parse flash-assets");
        assert!(matches!(
            cli.command,
            Command::FlashAssets { source, write } if source == Path::new("out.bin") && write.yes
        ));

        let cli =
            Cli::try_parse_from(["ctrl87", "flash", "fw.bin", "--assets", "my-lib"]).expect("parse flash --assets");
        assert!(matches!(
            cli.command,
            Command::Flash { image: Some(img), release: None, assets: Some(assets), .. }
                if img == Path::new("fw.bin") && assets == Path::new("my-lib")
        ));

        let cli = Cli::try_parse_from(["ctrl87", "flash", "--release", "latest", "--assets", "pack.bin"])
            .expect("parse flash --release --assets");
        assert!(matches!(
            cli.command,
            Command::Flash { image: None, release: Some(tag), assets: Some(assets), .. }
                if tag == "latest" && assets == Path::new("pack.bin")
        ));
    }

    #[test]
    fn pack_cmd_and_load_asset_pack_round_trip_library_and_bin() {
        let tmp = TempDir::new("pack");
        let lib_dir = tmp.path().join("lib");
        let out_bin = tmp.path().join("packed").join("assets.bin");

        let mut lib = AssetLibrary::init_custom_only(&lib_dir).expect("init library");
        let frame = ctrl87_core::assets::encode::RasterImage { width: 16, height: 12, rgb: vec![0x80; 16 * 12 * 3] };
        let png = ctrl87_core::assets::encode::encode_png(&[&frame], None).expect("encode png");
        let png_path = tmp.path().join("logo.png");
        std::fs::write(&png_path, &png).expect("write png");
        lib.import_media_file(&png_path, Some("Logo"), ctrl87_core::assets::media::MediaImportOptions::default())
            .expect("import logo");

        pack_cmd(&lib_dir, &out_bin).expect("pack_cmd");
        assert!(out_bin.exists());

        let (from_dir, summary_dir) = load_asset_pack(&lib_dir).expect("load from dir");
        let (from_bin, summary_bin) = load_asset_pack(&out_bin).expect("load from bin");
        assert_eq!(from_dir, from_bin);
        assert_eq!(summary_dir.total_bytes, from_bin.len());
        assert_eq!(summary_bin.total_bytes, from_bin.len());
        assert_eq!(summary_dir.enabled_slots, 1);
        assert_eq!(summary_bin.enabled_slots, 1);

        let formatted = summary_dir.format();
        assert!(formatted.contains("/ 468 KiB"), "expected 468 KiB budget in:\n{formatted}");
        assert!(formatted.contains("custom-logo"), "expected slot id in:\n{formatted}");

        // Over-budget .bin is rejected.
        let over_bin = tmp.path().join("over.bin");
        let mut oversized = from_bin;
        oversized.resize(asset_partition::MAX_SIZE + 1, 0xFF);
        std::fs::write(&over_bin, &oversized).expect("write oversized");
        assert!(load_asset_pack(&over_bin).is_err());
    }

    #[test]
    fn load_asset_pack_reports_parsed_packed_size_for_ff_padded_bin() {
        let tmp = TempDir::new("padded-bin");
        let lib_dir = tmp.path().join("lib");
        let out_bin = tmp.path().join("assets.bin");
        let padded_bin = tmp.path().join("assets-padded.bin");

        let mut lib = AssetLibrary::init_custom_only(&lib_dir).expect("init library");
        let frame = ctrl87_core::assets::encode::RasterImage { width: 16, height: 12, rgb: vec![0x40; 16 * 12 * 3] };
        let png = ctrl87_core::assets::encode::encode_png(&[&frame], None).expect("encode png");
        let png_path = tmp.path().join("icon.png");
        std::fs::write(&png_path, &png).expect("write png");
        lib.import_media_file(&png_path, Some("Icon"), MediaImportOptions::default()).expect("import icon");

        pack_cmd(&lib_dir, &out_bin).expect("pack_cmd");
        let exact = std::fs::read(&out_bin).expect("read exact pack");

        let mut padded = exact.clone();
        padded.resize(asset_partition::MAX_SIZE, 0xFF);
        std::fs::write(&padded_bin, &padded).expect("write padded pack");

        let (_bytes, summary) = load_asset_pack(&padded_bin).expect("load padded bin");
        assert_eq!(summary.total_bytes, exact.len(), "must report parsed packed size, not 0xFF-padded file length");
        assert!(summary.total_bytes < padded.len());
    }

    #[test]
    fn cli_parses_extract_library_and_import_media_workflow() {
        let cli = Cli::try_parse_from(["ctrl87", "extract", "stock.bin", "--library", "my-lib"])
            .expect("parse extract --library");
        assert!(matches!(
            cli.command,
            Command::Extract { source, library: Some(lib), .. }
                if source == Path::new("stock.bin") && lib == Path::new("my-lib")
        ));

        let cli = Cli::try_parse_from([
            "ctrl87",
            "import-media",
            "my-lib",
            "anim.gif",
            "--name",
            "Wave",
            "--scale",
            "crop",
            "--filter",
            "nearest",
            "--encoding",
            "rgb888",
            "--max-frames",
            "12",
            "--reactive-speed",
        ])
        .expect("parse import-media");
        assert!(matches!(
            cli.command,
            Command::ImportMedia {
                library,
                file,
                name: Some(name),
                scale: CliScaleMode::Crop,
                filter: CliFilter::Nearest,
                encoding: CliEncoding::Rgb888,
                max_frames: Some(12),
                reactive_speed: true,
            } if library == Path::new("my-lib") && file == Path::new("anim.gif") && name == "Wave"
        ));
    }

    #[test]
    fn cli_import_media_and_extract_unsupported_behave_cleanly() {
        let tmp = TempDir::new("cli-library-workflow");
        let lib_dir = tmp.path().join("my-lib");
        let out_bin = tmp.path().join("assets.bin");

        let frame = ctrl87_core::assets::encode::RasterImage { width: 16, height: 12, rgb: vec![0x77; 16 * 12 * 3] };
        let png = ctrl87_core::assets::encode::encode_png(&[&frame], None).expect("encode png");
        let png_path = tmp.path().join("badge.png");
        std::fs::write(&png_path, &png).expect("write png");

        // Importing into a non-existent library initializes a custom-only Asset Library.
        import_media_cmd(&lib_dir, &png_path, Some("Badge"), MediaImportOptions::default())
            .expect("import into new library");
        // Importing a second image appends to the existing library.
        import_media_cmd(&lib_dir, &png_path, Some("Badge 2"), MediaImportOptions::default())
            .expect("import into existing library");

        let lib = AssetLibrary::open(&lib_dir).expect("open library");
        assert_eq!(lib.manifest().slots.len(), 2);

        pack_cmd(&lib_dir, &out_bin).expect("pack library");
        let (_bytes, summary) = load_asset_pack(&out_bin).expect("load packed bin");
        assert_eq!(summary.enabled_slots, 2);

        // Unsupported source fails cleanly with supported versions listed.
        let bad_fw = tmp.path().join("unknown.bin");
        std::fs::write(&bad_fw, vec![0xFFu8; 256]).expect("write unknown");
        let err = extract(&bad_fw, Some(&tmp.path().join("unused-lib")), tmp.path(), 24, true, false)
            .expect_err("unsupported firmware must error");
        assert!(err.to_string().contains("1.13"), "error should mention supported versions: {err}");
    }
}
