//! `ctrl87`: the command-line frontend for `ctrl87-core`.

use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use ctrl87_core::abin::{self, Header};
use ctrl87_core::api::{CancelToken, KeyboardProfile, Phase, Progress};
use ctrl87_core::assets::{Fw113Source, display, lighting};
use ctrl87_core::flashmap::{self, BANK_A_IMAGE, BANK_B, Bank, FLASH_SIZE};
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
    /// If nothing was written since the loader was entered, this first rewrites the erased flash sector 0xD0000 with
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
    /// Only the sectors that change are written; RMK's storage (keymap, settings) and bank B are kept. The whole flash
    /// is saved first (--backup-to).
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
    /// Ctrl87 firmware reads its lighting tables and display images from vendor 1.13 in bank B. Bank A keeps booting.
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

/// What a write command writes.
enum Target {
    BankA(Vec<u8>),
    VendorBankB(Vec<u8>),
    Restore(Vec<u8>),
}

impl Target {
    fn plan(&self, current: &[u8]) -> ctrl87_core::Result<WritePlan> {
        match self {
            Self::BankA(image) => write::plan_bank_a(current, image),
            Self::VendorBankB(file) => write::plan_vendor_bank_b(current, file),
            Self::Restore(backup) => write::plan_restore(current, backup),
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
        Command::Flash { image, release, repo, write } => {
            let data = match (image, release) {
                (Some(path), None) => read_abin(&path),
                (None, Some(tag)) => download_release(&repo, &tag),
                _ => unreachable!("clap enforces exactly one of image or --release"),
            };
            data.and_then(|d| write_cmd(&Target::BankA(d), &write))
        }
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
    eprintln!("leaving the loader (rewrites the erased sector 0xD0000 with 0xFF to clear the boot mode)");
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
    describe(&plan);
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
