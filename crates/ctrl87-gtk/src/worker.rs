//! Background worker threads bridging blocking `ctrl87-core` operations to the GTK main loop.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Sender, SyncSender};

use ctrl87_core::api::{CancelToken, KeyboardProfile, Phase, Progress};
use ctrl87_core::asset_library::{self, AssetLibrary, BackupAndExtractReport, ExtractResult, StockBackupInfo};
use ctrl87_core::assets::extractor::ExtractorRegistry;
use ctrl87_core::config::{
    self, BatteryStatus, CrashLogStatus, DeepSleep, DisplayConfig, FirmwareInfo, KeyboardConfig, LightingIdleConfig,
    LogoConfig, LogoMode, PerKeyColors, SlowSleepMode, WirelessOutput, WirelessStatus, ZoneColour,
};
use ctrl87_core::device::{self, DeviceState};
use ctrl87_core::flashmap::FLASH_SIZE;
use ctrl87_core::profile::Ctrl87;
use ctrl87_core::releases::{DEFAULT_REPO, GitHubReleases, Release, ReleaseSource};
use ctrl87_core::stage::{self, Cache, Container, NationalChipDownload, StageSource};
use ctrl87_core::write;
use ctrl87_core::{Error, Result, ops};

use crate::logic;

/// What a write operation will program.
#[derive(Debug, Clone)]
pub enum WriteTarget {
    /// Flash a Ctrl87 ABIN image into bank A.
    BankA(Vec<u8>),
    /// Flash a GitHub release (downloaded and verified before entering the loader) into bank A.
    BankARelease(Box<Release>),
    /// Flash a packed `C87A` **Asset Partition** into bank B (`0x78000`–`0xED000`) only.
    AssetPartition(Vec<u8>),
    /// Flash a local Ctrl87 ABIN image into bank A and a packed **Asset Partition** into bank B together.
    BankAAndAssets {
        /// Ctrl87 ABIN firmware bytes for Bank A.
        image: Vec<u8>,
        /// Validated `C87A` Asset Partition bytes for Bank B.
        pack: Vec<u8>,
    },
    /// Flash a GitHub release into bank A and a packed **Asset Partition** into bank B together.
    BankAReleaseAndAssets {
        /// Selected GitHub release for Bank A.
        release: Box<Release>,
        /// Validated `C87A` Asset Partition bytes for Bank B.
        pack: Vec<u8>,
    },
    /// Install vendor firmware (`0113.bin`) into bank B (overwrites any Bank B Asset Partition).
    VendorBankB(Vec<u8>),
    /// Restore a 1 MiB backup (excluding the boot area `0x0..0x2000`).
    Restore(Vec<u8>),
}

/// Outcome of a flash write operation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WriteOutcome {
    /// Write completed (or the device already matched the requested image).
    Completed(String),
    /// User cancelled before any sector was erased.
    Cancelled(String),
}
/// Events sent from worker threads to the GTK UI thread.
pub enum UiEvent {
    /// Device detection completed.
    Detected(Result<DeviceState>),
    /// Live keyboard configuration read completed.
    ConfigLoaded(Result<KeyboardConfig>),
    /// Firmware & Diagnostics info query completed.
    FirmwareInfoLoaded(Result<FirmwareInfo>),
    /// Display key labels update completed.
    DisplayLabelsSaved(Result<bool>),
    /// Full 16 × 12 display setting update completed.
    DisplaySaved(Result<DisplayConfig>),
    /// Esc logo LED setting update completed.
    LogoSaved(Result<LogoConfig>),
    /// Automatic deep sleep update completed.
    DeepSleepSaved(Result<DeepSleep>),
    /// Idle clock scaling update completed.
    SlowSleepSaved(Result<SlowSleepMode>),
    /// Lighting idle dim/off update completed.
    LightingIdleSaved(Result<LightingIdleConfig>),
    /// Battery telemetry refresh completed.
    BatteryLoaded(Result<BatteryStatus>),
    /// Wireless output switch completed.
    WirelessSaved(Result<WirelessStatus>),
    /// Wireless pairing command completed.
    WirelessPairDone(Result<String>),
    /// Crash log read or clear completed.
    CrashLogUpdated(Result<CrashLogStatus>),
    /// Keymap & Vial reset completed (keyboard rebooting).
    KeymapResetDone(Result<()>),
    /// Per-key static RGB colour map read completed.
    PerKeyLoaded(Result<PerKeyColors>),
    /// Per-key static RGB colour map write completed.
    PerKeySaved(Result<()>),
    /// Status message / phase update while busy.
    Status(String),
    /// Progress update (`phase_label`, `fraction 0.0..=1.0`).
    Progress(String, f64),
    /// A write operation computed its sector plan and needs explicit user confirmation.
    ConfirmWrite {
        /// Human-readable description of the backup, budget, and write plan.
        summary: String,
        /// Send `true` to erase and program, or `false` to cancel cleanly.
        reply: SyncSender<bool>,
    },
    /// A simple action finished (`Ok(toast_message)` or `Err(error)`).
    Finished(Result<String>),
    /// GitHub releases list loaded.
    ReleasesLoaded(Result<Vec<Release>>),
    /// Guided setup Step 1 (Stock Backup + automatic extraction) finished.
    GuidedBackupDone(Result<(BackupAndExtractReport, PathBuf)>),
    /// Guided setup Step 2a (extract from user-chosen 1.13 firmware file) finished.
    GuidedFileExtractDone(Result<ExtractResult>),
    /// Guided setup Step 2b (custom-only library initialization) finished.
    GuidedCustomInitDone(Result<AssetLibrary>),
    /// Guided setup Step 3 (combined Bank A + Bank B flash) finished.
    GuidedFlashDone(Result<WriteOutcome>),
}

/// Forwards `ctrl87-core` [`Progress`] callbacks as [`UiEvent::Progress`] messages.
struct ChannelProgress {
    tx: Sender<UiEvent>,
    label: &'static str,
    total: u64,
}

impl ChannelProgress {
    fn new(tx: Sender<UiEvent>) -> Self {
        Self { tx, label: "Working", total: 1 }
    }
}

impl Progress for ChannelProgress {
    fn phase(&mut self, phase: Phase, total: u64) {
        self.label = match phase {
            Phase::Read => "Reading flash",
            Phase::Write => "Erasing and programming",
            Phase::Verify => "Verifying read-back",
            _ => "Working",
        };
        self.total = total.max(1);
        let _ = self.tx.send(UiEvent::Progress(format!("{}… 0%", self.label), 0.0));
    }

    fn advance(&mut self, done: u64) {
        let clamped = done.min(self.total);
        let pct = clamped * 100 / self.total;
        #[allow(clippy::cast_precision_loss)]
        let frac = (clamped as f64) / (self.total as f64);
        let _ = self.tx.send(UiEvent::Progress(format!("{}… {pct}%", self.label), frac));
    }
}

/// Loads the NationalChip stage loader from cache or downloads it once.
fn load_stage(tx: &Sender<UiEvent>) -> Result<Container> {
    let cache = Cache::default_location()
        .ok_or_else(|| Error::StageLoader("no per-user data directory (HOME is not set)".into()))?;
    if cache.load().is_none() {
        let _ = tx.send(UiEvent::Status("Downloading NationalChip's stage loader (once)…".into()));
    }
    NationalChipDownload { cache }.load()
}

fn github_source() -> GitHubReleases {
    let token = std::env::var("GITHUB_TOKEN").ok().filter(|t| !t.is_empty());
    GitHubReleases::new(DEFAULT_REPO).with_token(token)
}

/// Runs `device::detect` on a background thread.
pub fn spawn_detect(tx: Sender<UiEvent>) {
    std::thread::spawn(move || {
        let _ = tx.send(UiEvent::Detected(device::detect()));
    });
}

/// Reads live keyboard configuration over the Ctrl87 CDC-ACM console on a background thread.
pub fn spawn_read_config(tx: Sender<UiEvent>) {
    std::thread::spawn(move || {
        let _ = tx.send(UiEvent::ConfigLoaded(config::read_config()));
    });
}

/// Updates display key label visibility on the keyboard over the CDC-ACM console.
pub fn spawn_set_display_labels(tx: Sender<UiEvent>, enabled: bool) {
    std::thread::spawn(move || {
        let _ = tx.send(UiEvent::DisplayLabelsSaved(config::set_display_key_labels(enabled)));
    });
}

/// Reads firmware build and compile-time diagnostics (`info`) on a background thread.
pub fn spawn_read_firmware_info(tx: Sender<UiEvent>) {
    std::thread::spawn(move || {
        let _ = tx.send(UiEvent::FirmwareInfoLoaded(config::read_firmware_info()));
    });
}

/// Updates 16 × 12 display power (`display on|off`).
pub fn spawn_set_display_on(tx: Sender<UiEvent>, on: bool) {
    std::thread::spawn(move || {
        let _ = tx.send(UiEvent::DisplaySaved(config::set_display_on(on)));
    });
}

/// Updates 16 × 12 display animation slot (`display slot N`).
pub fn spawn_set_display_slot(tx: Sender<UiEvent>, slot: u8) {
    std::thread::spawn(move || {
        let _ = tx.send(UiEvent::DisplaySaved(config::set_display_slot(slot)));
    });
}

/// Updates 16 × 12 display brightness (`display level 0..=4`).
pub fn spawn_set_display_level(tx: Sender<UiEvent>, level: u8) {
    std::thread::spawn(move || {
        let _ = tx.send(UiEvent::DisplaySaved(config::set_display_level(level)));
    });
}

/// Updates 16 × 12 display animation speed (`display speed 0..=4`).
pub fn spawn_set_display_speed(tx: Sender<UiEvent>, speed: u8) {
    std::thread::spawn(move || {
        let _ = tx.send(UiEvent::DisplaySaved(config::set_display_speed(speed)));
    });
}

/// Updates 16 × 12 display colour (`display colour rainbow|0..=7`).
pub fn spawn_set_display_colour(tx: Sender<UiEvent>, colour: ZoneColour) {
    std::thread::spawn(move || {
        let _ = tx.send(UiEvent::DisplaySaved(config::set_display_colour(colour)));
    });
}

/// Updates Esc logo power (`logo on|off`).
pub fn spawn_set_logo_on(tx: Sender<UiEvent>, on: bool) {
    std::thread::spawn(move || {
        let _ = tx.send(UiEvent::LogoSaved(config::set_logo_on(on)));
    });
}

/// Updates Esc logo effect mode (`logo mode 0..=5`).
pub fn spawn_set_logo_mode(tx: Sender<UiEvent>, mode: LogoMode) {
    std::thread::spawn(move || {
        let _ = tx.send(UiEvent::LogoSaved(config::set_logo_mode(mode)));
    });
}

/// Updates Esc logo brightness (`logo level 0..=5`).
pub fn spawn_set_logo_level(tx: Sender<UiEvent>, level: u8) {
    std::thread::spawn(move || {
        let _ = tx.send(UiEvent::LogoSaved(config::set_logo_level(level)));
    });
}

/// Updates Esc logo animation speed (`logo speed 0..=4`).
pub fn spawn_set_logo_speed(tx: Sender<UiEvent>, speed: u8) {
    std::thread::spawn(move || {
        let _ = tx.send(UiEvent::LogoSaved(config::set_logo_speed(speed)));
    });
}

/// Updates Esc logo colour (`logo colour rainbow|0..=7`).
pub fn spawn_set_logo_colour(tx: Sender<UiEvent>, colour: ZoneColour) {
    std::thread::spawn(move || {
        let _ = tx.send(UiEvent::LogoSaved(config::set_logo_colour(colour)));
    });
}

/// Updates automatic deep sleep configuration on the keyboard over the CDC-ACM console.
pub fn spawn_set_deep_sleep(tx: Sender<UiEvent>, setting: DeepSleep) {
    std::thread::spawn(move || {
        let _ = tx.send(UiEvent::DeepSleepSaved(config::set_deep_sleep(setting)));
    });
}

/// Updates idle clock scaling mode (`power slow off|pll|idle`).
pub fn spawn_set_slow_sleep(tx: Sender<UiEvent>, mode: SlowSleepMode) {
    std::thread::spawn(move || {
        let _ = tx.send(UiEvent::SlowSleepSaved(config::set_slow_sleep(mode)));
    });
}

/// Updates lighting & display idle dim timeout.
pub fn spawn_set_lighting_idle_dim(tx: Sender<UiEvent>, secs: Option<u16>) {
    std::thread::spawn(move || {
        let _ = tx.send(UiEvent::LightingIdleSaved(config::set_lighting_idle_dim(secs)));
    });
}

/// Updates lighting & display idle shutoff timeout.
pub fn spawn_set_lighting_idle_off(tx: Sender<UiEvent>, secs: Option<u16>) {
    std::thread::spawn(move || {
        let _ = tx.send(UiEvent::LightingIdleSaved(config::set_lighting_idle_off(secs)));
    });
}

/// Updates lighting & display dimmed brightness percentage.
pub fn spawn_set_lighting_idle_percent(tx: Sender<UiEvent>, pct: u8) {
    std::thread::spawn(move || {
        let _ = tx.send(UiEvent::LightingIdleSaved(config::set_lighting_idle_percent(pct)));
    });
}

/// Refreshes battery status (`battery`).
pub fn spawn_read_battery(tx: Sender<UiEvent>) {
    std::thread::spawn(move || {
        let _ = tx.send(UiEvent::BatteryLoaded(config::read_battery()));
    });
}

/// Switches active wireless output (`USB`, `2.4 GHz`, or `BT1`–`BT3`).
pub fn spawn_set_wireless_output(tx: Sender<UiEvent>, output: WirelessOutput) {
    std::thread::spawn(move || {
        let _ = tx.send(UiEvent::WirelessSaved(config::set_wireless_output(output)));
    });
}

/// Starts 2.4 GHz dongle pairing (`radio pair`).
pub fn spawn_pair_radio(tx: Sender<UiEvent>) {
    std::thread::spawn(move || {
        let _ = tx.send(UiEvent::WirelessPairDone(config::pair_radio()));
    });
}

/// Clears bond and starts Bluetooth pairing on `slot` (`1..=3`).
pub fn spawn_pair_ble(tx: Sender<UiEvent>, slot: u8) {
    std::thread::spawn(move || {
        let _ = tx.send(UiEvent::WirelessPairDone(config::pair_ble(slot)));
    });
}

/// Clears the keyboard crash log alert (`crash clear`).
pub fn spawn_clear_crash_log(tx: Sender<UiEvent>) {
    std::thread::spawn(move || {
        let _ = tx.send(UiEvent::CrashLogUpdated(config::clear_crash_log()));
    });
}

/// Erases RMK keymap & Vial settings (`keymap reset`) and re-detects after reboot.
pub fn spawn_reset_keymap(tx: Sender<UiEvent>) {
    std::thread::spawn(move || {
        let res = config::reset_keymap();
        let ok = res.is_ok();
        let _ = tx.send(UiEvent::KeymapResetDone(res));
        if ok {
            // Give the keyboard time to reboot and re-enumerate USB CDC-ACM.
            std::thread::sleep(std::time::Duration::from_millis(1800));
            let _ = tx.send(UiEvent::Detected(device::detect()));
        }
    });
}

/// Reads the 84-key static RGB colour map from the keyboard (`backlight custom get`).
pub fn spawn_read_per_key_colors(tx: Sender<UiEvent>) {
    std::thread::spawn(move || {
        let _ = tx.send(UiEvent::PerKeyLoaded(config::read_per_key_colors()));
    });
}

/// Writes all 84 static RGB key colours to the keyboard and activates custom mode.
pub fn spawn_write_per_key_colors(tx: Sender<UiEvent>, colors: PerKeyColors) {
    std::thread::spawn(move || {
        let _ = tx.send(UiEvent::PerKeySaved(config::write_per_key_colors(&colors, true)));
    });
}

/// Sends a best-effort live preview update for a single key to the keyboard.
pub fn spawn_preview_per_key(idx: u8, rgb: [u8; 3]) {
    std::thread::spawn(move || {
        let _ = config::write_per_key_range(idx, &[rgb]);
    });
}

/// Sends a best-effort live preview fill for all 84 keys to the keyboard.
pub fn spawn_preview_fill(rgb: [u8; 3]) {
    std::thread::spawn(move || {
        let _ = config::fill_per_key_colors(rgb);
    });
}

/// Leaves the ROM loader on a background thread.
pub fn spawn_leave_loader(tx: Sender<UiEvent>) {
    std::thread::spawn(move || {
        let res = (|| -> Result<String> {
            let stage = load_stage(&tx)?;
            let _ = tx.send(UiEvent::Status("Leaving ROM loader…".into()));
            let keyboard = Ctrl87::new(stage);
            let session = keyboard.open_session()?;
            keyboard.close_session(session)?;
            Ok("Left loader mode; keyboard is restarting".into())
        })();
        let _ = tx.send(UiEvent::Finished(res));
        std::thread::sleep(std::time::Duration::from_millis(800));
        let _ = tx.send(UiEvent::Detected(device::detect()));
    });
}

/// Performs a full 1 MiB flash dump (read twice + verified) and saves it with a `.sha256` sidecar.
pub fn spawn_dump(tx: Sender<UiEvent>, output: PathBuf, cancel: CancelToken) {
    std::thread::spawn(move || {
        let res = (|| -> Result<String> {
            let stage = load_stage(&tx)?;
            let keyboard = Ctrl87::new(stage);
            let _ = tx.send(UiEvent::Status("Connecting to keyboard…".into()));
            let found = keyboard.detect()?;
            keyboard.enter_loader(&found)?;
            let mut session = keyboard.open_session()?;
            let mut progress = ChannelProgress::new(tx.clone());
            let data = ops::full_dump(&mut session, &mut progress, &cancel);
            let close_res = keyboard.close_session(session);
            let data = data?;
            close_res?;
            let sha = save_dump_with_sidecar(&output, &data)?;
            Ok(format!("Saved {} (SHA-256 {}…)", output.display(), &sha[..12]))
        })();
        let _ = tx.send(UiEvent::Finished(res));
        std::thread::sleep(std::time::Duration::from_millis(800));
        let _ = tx.send(UiEvent::Detected(device::detect()));
    });
}

/// Guided setup Step 1: takes a verified double-read **Stock Backup** (refusing to overwrite an existing file),
/// immediately writes its `.sha256` sidecar, attempts automatic extraction into `library_dir` (preserving the saved
/// Stock Backup even if extraction fails), and ALWAYS closes the loader session.
pub fn spawn_guided_backup_and_extract(
    tx: Sender<UiEvent>,
    backup_path: PathBuf,
    library_dir: PathBuf,
    cancel: CancelToken,
) {
    std::thread::spawn(move || {
        let res = (|| -> Result<(BackupAndExtractReport, PathBuf)> {
            let stage = load_stage(&tx)?;
            let keyboard = Ctrl87::new(stage);
            let _ = tx.send(UiEvent::Status("Connecting to keyboard…".into()));
            let found = keyboard.detect()?;
            keyboard.enter_loader(&found)?;
            let mut session = keyboard.open_session()?;
            let mut progress = ChannelProgress::new(tx.clone());

            let backup_res = asset_library::backup_from_device(&mut session, &backup_path, &mut progress, &cancel);
            // `backup_from_device` does NOT close the loader session — always leave cleanly.
            let close_res = keyboard.close_session(session);
            let (flash, backup) = backup_res?;
            close_res?;

            // Write the `.sha256` sidecar immediately after `save_stock_backup` succeeds.
            write_sha256_sidecar(&backup.path, &backup.sha256)?;

            let registry = ExtractorRegistry::builtin();
            let report =
                match AssetLibrary::extract_from_bytes(&library_dir, &flash, &registry, Some(backup.sha256.clone())) {
                    Ok(ExtractResult::Extracted { library, status }) => {
                        BackupAndExtractReport { backup, extraction: status, library: Some(library) }
                    }
                    Ok(ExtractResult::Unsupported { warning, supported_versions }) => BackupAndExtractReport {
                        backup,
                        extraction: asset_library::ExtractionStatus::UnsupportedFirmware {
                            warning,
                            supported_versions,
                        },
                        library: None,
                    },
                    Err(err) => BackupAndExtractReport {
                        backup,
                        extraction: asset_library::ExtractionStatus::UnsupportedFirmware {
                            warning: format!(
                                "Your Stock Backup was saved untouched, but automatic asset extraction failed: {err}.\n\
                             You can choose a supported firmware file or initialize a custom-only Asset Library."
                            ),
                            supported_versions: registry.supported_versions().into_iter().map(str::to_owned).collect(),
                        },
                        library: None,
                    },
                };
            Ok((report, library_dir))
        })();
        let _ = tx.send(UiEvent::GuidedBackupDone(res));
        std::thread::sleep(std::time::Duration::from_millis(800));
        let _ = tx.send(UiEvent::Detected(device::detect()));
    });
}

/// Guided setup Step 2a: extracts stock assets from a user-selected 1.13 firmware file or Stock Backup.
pub fn spawn_guided_extract_file(tx: Sender<UiEvent>, library_dir: PathBuf, source_path: PathBuf) {
    std::thread::spawn(move || {
        let _ = tx.send(UiEvent::Status("Extracting stock assets from firmware file…".into()));
        let registry = ExtractorRegistry::builtin();
        let res = AssetLibrary::extract_from_file(&library_dir, &source_path, &registry);
        let _ = tx.send(UiEvent::GuidedFileExtractDone(res));
    });
}

/// Guided setup Step 2b: initializes a custom-only **Asset Library**.
pub fn spawn_guided_init_custom(tx: Sender<UiEvent>, library_dir: PathBuf) {
    std::thread::spawn(move || {
        let _ = tx.send(UiEvent::Status("Initializing custom-only Asset Library…".into()));
        let res = AssetLibrary::init_custom_only(&library_dir);
        let _ = tx.send(UiEvent::GuidedCustomInitDone(res));
    });
}

/// Executes the safe write flow, optionally saving a verified double-read pre-write backup first.
pub fn spawn_write(tx: Sender<UiEvent>, target: WriteTarget, backup_path: Option<PathBuf>, cancel: CancelToken) {
    std::thread::spawn(move || {
        let res = run_write(&tx, target, backup_path.as_deref(), &cancel).map(|outcome| match outcome {
            WriteOutcome::Completed(msg) | WriteOutcome::Cancelled(msg) => msg,
        });
        let _ = tx.send(UiEvent::Finished(res));
        std::thread::sleep(std::time::Duration::from_millis(800));
        let _ = tx.send(UiEvent::Detected(device::detect()));
    });
}

/// Executes the guided setup Step 3 combined Bank A + Bank B write, taking a fresh pre-write backup to a separate
/// timestamped path in the same directory so the untouched Step 1 **Stock Backup** is never modified.
pub fn spawn_guided_flash(
    tx: Sender<UiEvent>,
    target: WriteTarget,
    existing_backup: StockBackupInfo,
    cancel: CancelToken,
) {
    std::thread::spawn(move || {
        let pre_write_path = logic::pre_write_backup_path(&existing_backup.path);
        let res = run_write(&tx, target, Some(&pre_write_path), &cancel);
        let _ = tx.send(UiEvent::GuidedFlashDone(res));
        std::thread::sleep(std::time::Duration::from_millis(800));
        let _ = tx.send(UiEvent::Detected(device::detect()));
    });
}

fn run_write(
    tx: &Sender<UiEvent>,
    target: WriteTarget,
    backup_path: Option<&Path>,
    cancel: &CancelToken,
) -> Result<WriteOutcome> {
    let resolved = match target {
        WriteTarget::BankARelease(rel) => {
            let _ = tx.send(UiEvent::Status(format!("Downloading {} ({})…", rel.tag, rel.asset.name)));
            let bytes = github_source().download(&rel)?;
            WriteTarget::BankA(bytes)
        }
        WriteTarget::BankAReleaseAndAssets { release, pack } => {
            let _ = tx.send(UiEvent::Status(format!("Downloading {} ({})…", release.tag, release.asset.name)));
            let bytes = github_source().download(&release)?;
            WriteTarget::BankAAndAssets { image: bytes, pack }
        }
        other => other,
    };

    let stage = load_stage(tx)?;
    let keyboard = Ctrl87::new(stage);
    let _ = tx.send(UiEvent::Status("Restarting keyboard into loader…".into()));
    let found = keyboard.detect()?;
    keyboard.enter_loader(&found)?;
    let mut session = keyboard.open_session()?;
    let mut progress = ChannelProgress::new(tx.clone());

    let read_res = if backup_path.is_some() {
        ops::full_dump(&mut session, &mut progress, cancel)
    } else {
        ops::read(&mut session, 0..FLASH_SIZE, Phase::Read, &mut progress, cancel)
    };
    let current = match read_res {
        Ok(data) => data,
        Err(e) => {
            let _ = keyboard.close_session(session);
            return Err(e);
        }
    };

    let backup_sha = match backup_path {
        Some(path) => match save_dump_with_sidecar(path, &current) {
            Ok(sha) => Some(sha),
            Err(e) => {
                let _ = keyboard.close_session(session);
                return Err(e);
            }
        },
        None => None,
    };

    let plan_res = match &resolved {
        WriteTarget::BankA(img) => write::plan_bank_a(&current, img),
        WriteTarget::AssetPartition(pack) => write::plan_asset_partition(&current, pack),
        WriteTarget::BankAAndAssets { image, pack } => write::plan_bank_a_and_assets(&current, image, pack),
        WriteTarget::VendorBankB(img) => write::plan_vendor_bank_b(&current, img),
        WriteTarget::Restore(bak) => write::plan_restore(&current, bak),
        WriteTarget::BankARelease(_) | WriteTarget::BankAReleaseAndAssets { .. } => unreachable!(),
    };
    let plan = match plan_res {
        Ok(plan) => plan,
        Err(e) => {
            let _ = keyboard.close_session(session);
            return Err(e);
        }
    };
    if plan.is_empty() {
        keyboard.close_session(session)?;
        return Ok(WriteOutcome::Completed("The keyboard already holds this; nothing written".into()));
    }

    let boot_differs = matches!(&resolved, WriteTarget::Restore(b) if write::boot_area_differs(&current, b));
    let asset_pack_bytes = match &resolved {
        WriteTarget::AssetPartition(pack) | WriteTarget::BankAAndAssets { pack, .. } => Some(pack.len()),
        _ => None,
    };
    let vendor_warning = matches!(&resolved, WriteTarget::VendorBankB(_));
    let backup_info = backup_path.zip(backup_sha.as_deref());
    let summary = logic::format_plan(backup_info, boot_differs, asset_pack_bytes, vendor_warning);

    let (reply_tx, reply_rx) = mpsc::sync_channel(1);
    let _ = tx.send(UiEvent::ConfirmWrite { summary, reply: reply_tx });
    let approved = reply_rx.recv().unwrap_or(false);
    if !approved {
        keyboard.close_session(session)?;
        return Ok(WriteOutcome::Cancelled("Cancelled; nothing written".into()));
    }

    if let Err(e) = write::execute(&mut session, &plan, &mut progress, cancel) {
        let recovery = match backup_path {
            Some(path) => format!("retry or restore {}", path.display()),
            None => String::from("retry or restore a saved backup"),
        };
        return Err(Error::Protocol(format!("{e}. The keyboard is still in loader mode; {recovery}")));
    }
    keyboard.close_session(session)?;
    Ok(WriteOutcome::Completed(format!("Written and verified ({:#x} bytes); keyboard is restarting", plan.bytes())))
}

/// Fetches the list of Ctrl87 releases from GitHub on a background thread.
pub fn spawn_list_releases(tx: Sender<UiEvent>) {
    std::thread::spawn(move || {
        let _ = tx.send(UiEvent::Status(format!("Checking releases in {DEFAULT_REPO}…")));
        let _ = tx.send(UiEvent::ReleasesLoaded(github_source().list()));
    });
}

/// Saves a 1 MiB flash dump and its `.sha256` sidecar file, returning the hex SHA-256.
pub fn save_dump_with_sidecar(output: &Path, data: &[u8]) -> Result<String> {
    if data.len() != FLASH_SIZE as usize {
        return Err(Error::FlashSize { len: data.len(), expected: FLASH_SIZE });
    }
    let sha = stage::sha256_hex(data);
    std::fs::write(output, data)
        .map_err(|source| Error::Io { context: format!("writing {}", output.display()), source })?;
    write_sha256_sidecar(output, &sha)?;
    Ok(sha)
}

fn write_sha256_sidecar(output: &Path, sha: &str) -> Result<()> {
    let name = output.file_name().map_or_else(|| output.display().to_string(), |n| n.to_string_lossy().into_owned());
    let sidecar = PathBuf::from(format!("{}.sha256", output.display()));
    std::fs::write(&sidecar, format!("{sha}  {name}\n"))
        .map_err(|source| Error::Io { context: format!("writing {}", sidecar.display()), source })
}
