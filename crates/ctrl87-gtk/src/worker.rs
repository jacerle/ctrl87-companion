//! Background worker threads bridging blocking `ctrl87-core` operations to the GTK main loop.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Sender, SyncSender};

use ctrl87_core::api::{CancelToken, KeyboardProfile, Phase, Progress};
use ctrl87_core::assets::{Fw113Source, display, lighting};
use ctrl87_core::device::{self, DeviceState};
use ctrl87_core::flashmap::{
    BANK_A, BANK_A_STORAGE, BANK_B, CUSTOM_PICTURE, FLASH_SIZE, GIF_FRAMES, KV_STORE, SETTINGS,
};
use ctrl87_core::profile::Ctrl87;
use ctrl87_core::releases::{DEFAULT_REPO, GitHubReleases, Release, ReleaseSource};
use ctrl87_core::stage::{self, Cache, Container, NationalChipDownload, StageSource};
use ctrl87_core::write::{self, WritePlan};
use ctrl87_core::{Error, Result, ops};

/// What a write operation will program.
#[derive(Debug, Clone)]
pub enum WriteTarget {
    /// Flash a Ctrl87 ABIN image into bank A.
    BankA(Vec<u8>),
    /// Flash a GitHub release (downloaded & verified before entering the loader) into bank A.
    BankARelease(Box<Release>),
    /// Install vendor firmware (`0113.bin`) into bank B.
    VendorBankB(Vec<u8>),
    /// Restore a 1 MiB backup (excluding the boot area `0x0..0x2000`).
    Restore(Vec<u8>),
}

/// Summary of an opened fw 1.13 source for the Assets page.
#[derive(Debug, Clone)]
pub struct LoadedAssets {
    /// Path that was opened.
    pub source_path: PathBuf,
    /// Raw file bytes (kept in memory for fast export).
    pub source_bytes: Vec<u8>,
    /// Extracted display picture groups.
    pub groups: Vec<display::Group>,
    /// Short human-readable summary of lighting data.
    pub lighting_summary: String,
}

/// Events sent from worker threads to the GTK UI thread.
pub enum UiEvent {
    /// Device detection completed.
    Detected(Result<DeviceState>),
    /// Status message / phase update while busy.
    Status(String),
    /// Progress update (`phase_label`, `fraction 0.0..=1.0`).
    Progress(String, f64),
    /// A write operation saved its pre-write backup and needs explicit user confirmation.
    ConfirmWrite {
        /// Human-readable description of the backup and write plan.
        summary: String,
        /// Send `true` to erase and program, or `false` to cancel cleanly.
        reply: SyncSender<bool>,
    },
    /// A simple action finished (`Ok(toast_message)` or `Err(error)`).
    Finished(Result<String>),
    /// GitHub releases list loaded.
    ReleasesLoaded(Result<Vec<Release>>),
    /// Display & lighting assets loaded from a dump or `0113.bin`.
    AssetsLoaded(Result<LoadedAssets>),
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

/// Enters the ROM loader on a background thread.
pub fn spawn_enter_loader(tx: Sender<UiEvent>) {
    std::thread::spawn(move || {
        let res = (|| -> Result<String> {
            let _ = tx.send(UiEvent::Status("Entering ROM loader…".into()));
            let state = device::detect()?;
            device::enter_loader(&state)?;
            Ok("Keyboard is now in loader mode".into())
        })();
        let _ = tx.send(UiEvent::Finished(res));
        let _ = tx.send(UiEvent::Detected(device::detect()));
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

/// Executes the full safe write flow:
/// 1. Download/validate image (if from GitHub) before touching the keyboard.
/// 2. Enter loader, dump & verify full 1 MiB backup, save backup + `.sha256`.
/// 3. Compute `WritePlan`; if empty, leave loader cleanly.
/// 4. Ask the UI thread to confirm the plan; if confirmed, run `write::execute` + verify + leave loader.
pub fn spawn_write(tx: Sender<UiEvent>, target: WriteTarget, backup_path: PathBuf, cancel: CancelToken) {
    std::thread::spawn(move || {
        let res = run_write(&tx, target, &backup_path, &cancel);
        let _ = tx.send(UiEvent::Finished(res));
        std::thread::sleep(std::time::Duration::from_millis(800));
        let _ = tx.send(UiEvent::Detected(device::detect()));
    });
}

fn run_write(tx: &Sender<UiEvent>, target: WriteTarget, backup_path: &Path, cancel: &CancelToken) -> Result<String> {
    let resolved = match target {
        WriteTarget::BankARelease(rel) => {
            let _ = tx.send(UiEvent::Status(format!("Downloading {} ({})…", rel.tag, rel.asset.name)));
            let bytes = github_source().download(&rel)?;
            WriteTarget::BankA(bytes)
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

    let current = match ops::full_dump(&mut session, &mut progress, cancel) {
        Ok(data) => data,
        Err(e) => {
            let _ = keyboard.close_session(session);
            return Err(e);
        }
    };
    let backup_sha = match save_dump_with_sidecar(backup_path, &current) {
        Ok(sha) => sha,
        Err(e) => {
            let _ = keyboard.close_session(session);
            return Err(e);
        }
    };

    let plan_res = match &resolved {
        WriteTarget::BankA(img) => write::plan_bank_a(&current, img),
        WriteTarget::VendorBankB(img) => write::plan_vendor_bank_b(&current, img),
        WriteTarget::Restore(bak) => write::plan_restore(&current, bak),
        WriteTarget::BankARelease(_) => unreachable!(),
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
        return Ok("The keyboard already holds this; nothing written".into());
    }

    let boot_differs = matches!(&resolved, WriteTarget::Restore(b) if write::boot_area_differs(&current, b));
    let summary = format_plan(backup_path, &backup_sha, &plan, boot_differs);

    let (reply_tx, reply_rx) = mpsc::sync_channel(1);
    let _ = tx.send(UiEvent::ConfirmWrite { summary, reply: reply_tx });
    let approved = reply_rx.recv().unwrap_or(false);
    if !approved {
        keyboard.close_session(session)?;
        return Ok("Cancelled; nothing written".into());
    }

    if let Err(e) = write::execute(&mut session, &plan, &mut progress, cancel) {
        return Err(Error::Protocol(format!(
            "{e}. The keyboard is still in loader mode; retry or restore {}",
            backup_path.display()
        )));
    }
    keyboard.close_session(session)?;
    Ok(format!("Written and verified ({:#x} bytes); keyboard is restarting", plan.bytes()))
}

/// Fetches the list of Ctrl87 releases from GitHub on a background thread.
pub fn spawn_list_releases(tx: Sender<UiEvent>) {
    std::thread::spawn(move || {
        let _ = tx.send(UiEvent::Status(format!("Checking releases in {DEFAULT_REPO}…")));
        let _ = tx.send(UiEvent::ReleasesLoaded(github_source().list()));
    });
}

/// Opens and decodes a flash dump or `0113.bin` for the Assets tab.
pub fn spawn_load_assets(tx: Sender<UiEvent>, path: PathBuf) {
    std::thread::spawn(move || {
        let res = (|| -> Result<LoadedAssets> {
            let bytes = std::fs::read(&path)
                .map_err(|source| Error::Io { context: format!("reading {}", path.display()), source })?;
            let fw = Fw113Source::parse(&bytes)?;
            let groups = display::extract_groups(&fw)?;
            let light = lighting::extract_lighting(&fw)?;
            let lighting_summary = format!(
                "Hue wheel ({}), breath curve ({}), {} colours, saved settings: {}, custom profiles: {}",
                light.hue_wheel.len(),
                light.breath_curve.len(),
                light.colour_table.len(),
                if light.saved_settings.is_some() { "yes" } else { "no" },
                light.custom_profiles.as_ref().map_or(0, Vec::len),
            );
            Ok(LoadedAssets { source_path: path, source_bytes: bytes, groups, lighting_summary })
        })();
        let _ = tx.send(UiEvent::AssetsLoaded(res));
    });
}

/// Exports all display PNGs/APNGs/GIFs and `lighting.json` into `out_dir`.
pub fn spawn_export_assets(tx: Sender<UiEvent>, source_bytes: Vec<u8>, out_dir: PathBuf) {
    std::thread::spawn(move || {
        let res = (|| -> Result<String> {
            let _ = tx.send(UiEvent::Status(format!("Exporting assets to {}…", out_dir.display())));
            let fw = Fw113Source::parse(&source_bytes)?;
            let report =
                display::write_display_assets(&fw, &out_dir.join("display"), display::RenderOptions::default())?;
            lighting::write_lighting_json(&fw, &out_dir.join("lighting.json"))?;
            Ok(format!("Exported {} display files and lighting.json to {}", report.files_written, out_dir.display()))
        })();
        let _ = tx.send(UiEvent::Finished(res));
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
    let name = output.file_name().map_or_else(|| output.display().to_string(), |n| n.to_string_lossy().into_owned());
    let sidecar = PathBuf::from(format!("{}.sha256", output.display()));
    std::fs::write(&sidecar, format!("{sha}  {name}\n"))
        .map_err(|source| Error::Io { context: format!("writing {}", sidecar.display()), source })?;
    Ok(sha)
}

fn format_plan(backup_path: &Path, backup_sha: &str, plan: &WritePlan, boot_area_differs: bool) -> String {
    let mut s = String::new();
    let _ = writeln!(s, "Backup saved: {} (SHA-256 {}…)", backup_path.display(), &backup_sha[..12]);
    let _ = writeln!(s, "\nWill erase and program {:#x} bytes ({} run(s)):", plan.bytes(), plan.runs.len());
    for run in &plan.runs {
        let _ = writeln!(s, "  {:#08x}..{:#08x}  {}", run.start, run.end, region_name(run.start));
    }
    if let Some(bank) = plan.boot.boots {
        let _ = writeln!(s, "\nAfterwards the keyboard will boot bank {bank:?}.");
    }
    if boot_area_differs {
        let _ = writeln!(s, "Note: the backup's boot area (0x0–0x2000) differs and will not be written.");
    }
    let _ = write!(
        s,
        "\nBefore writing: ensure the USB cable is seated firmly directly in the computer, the battery is charged, \
         and do not touch the keyboard until it restarts."
    );
    s
}

fn region_name(offset: u32) -> &'static str {
    [
        (BANK_A_STORAGE, "bank A, Ctrl87 firmware storage"),
        (BANK_A, "bank A"),
        (BANK_B, "bank B"),
        (KV_STORE, "vendor key-value store (BLE pairing)"),
        (SETTINGS, "vendor settings"),
        (CUSTOM_PICTURE, "custom display picture"),
        (GIF_FRAMES, "display GIF frames"),
    ]
    .into_iter()
    .find(|(range, _)| range.contains(&offset))
    .map_or("", |(_, name)| name)
}
