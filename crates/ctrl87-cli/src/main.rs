//! `ctrl87`: the command-line frontend for `ctrl87-core`.

use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use ctrl87_core::abin::{self, Header};
use ctrl87_core::api::{CancelToken, KeyboardProfile, Phase, Progress};
use ctrl87_core::asset_library::{AssetLibrary, BudgetSummary};
use ctrl87_core::asset_partition::{self, AssetPartition, SlotEncoding};
use ctrl87_core::assets::{Fw113Source, display, lighting};
use ctrl87_core::flashmap::{self, ASSET_PARTITION, BANK_A_IMAGE, BANK_B, Bank, FLASH_SIZE, LOADER_EXIT_SECTOR};
use ctrl87_core::profile::Ctrl87;
use ctrl87_core::releases::{self, DEFAULT_REPO, GitHubReleases, ReleaseSource};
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
    /// Only changed 4 KiB sectors within 0x78000-0xED000 are written; Bank A and the loader exit sector (0xED000)
    /// are never touched. The whole flash is saved first (--backup-to).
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
    /// Extract display pictures/animations (PNG, APNG, GIF) and lighting tables/settings (JSON) from vendor fw 1.13.
    ///
    /// SOURCE is either a 1 MiB flash dump (which also extracts the user's custom display picture, GIF frames, saved
    /// lighting settings, and custom key-lighting profiles) or the vendor update file (`0113.bin`).
    Extract {
        /// A 1 MiB flash dump or vendor fw 1.13 update file (`0113.bin`).
        source: PathBuf,
        /// Directory to write extracted assets into (`display/` and `lighting.json`).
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
        Command::Extract { source, out, scale, no_gif, list } => extract(&source, &out, scale, !no_gif, list),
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
            capacity: ASSET_PARTITION.end - ASSET_PARTITION.start,
        }
        .into());
    }
    let partition = AssetPartition::parse(&data).map_err(|e| format!("{}: {e}", source.display()))?;
    let summary = PackSummary::from_partition(&partition, data.len());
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
        println!("  {:#08x}..{:#08x}  {}", run.start, run.end, region_name(run.start));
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

fn region_name(offset: u32) -> &'static str {
    use flashmap::{BANK_A, BANK_A_STORAGE, CUSTOM_PICTURE, GIF_FRAMES, KV_STORE, SETTINGS};
    [
        (BANK_A_STORAGE, "bank A, Ctrl87 firmware storage"),
        (BANK_A, "bank A"),
        (ASSET_PARTITION, "Asset Partition"),
        (LOADER_EXIT_SECTOR, "Loader exit scratch"),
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

fn extract(source: &Path, out: &Path, scale: u32, write_gif: bool, list: bool) -> CliResult {
    let data = read_file(source)?;
    let fw = Fw113Source::parse(&data)?;
    if list {
        println!(
            "fw 1.13 at file offset {:#X}; pixel map = 89 + 16 r + c: {}",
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
    fn region_name_maps_asset_partition_and_loader_exit_sector() {
        assert_eq!(region_name(0x02000), "bank A");
        assert_eq!(region_name(0x70000), "bank A, Ctrl87 firmware storage");
        assert_eq!(region_name(0x78000), "Asset Partition");
        assert_eq!(region_name(0xEC000), "Asset Partition");
        assert_eq!(region_name(0xED000), "Loader exit scratch");
        assert_eq!(region_name(0xEE000), "vendor key-value store (BLE pairing)");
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
}
