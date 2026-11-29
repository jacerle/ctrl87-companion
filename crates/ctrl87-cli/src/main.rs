//! `ctrl87`: the command-line frontend for `ctrl87-core`.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use ctrl87_core::abin::{self, Header};
use ctrl87_core::api::{CancelToken, Phase, Progress};
use ctrl87_core::flashmap::{self, BANK_A_IMAGE, BANK_B, Bank, FLASH_SIZE};
use ctrl87_core::stage::{self, BootxZip, Cache, NationalChipDownload, StageSource};
use ctrl87_core::xloader::{UsbPipe, XLoader};
use ctrl87_core::{ops, stage::Container};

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
    /// Save the whole 1 MiB flash, read twice and compared, with a `.sha256` file next to it.
    ///
    /// The keyboard must already be in loader mode (a700:0002): hold Esc while plugging it in (Ctrl87 firmware), or
    /// use the JP1 BOOT pad. The dump holds your BLE pairing keys; do not share it.
    Dump {
        /// Where to save the dump.
        #[arg(short, long, default_value = "ctrl87-flash.bin")]
        output: PathBuf,
        /// Overwrite an existing file.
        #[arg(long)]
        force: bool,
        /// Extract the stage loader from this `bootx_v1.13.9.zip` instead of downloading it from NationalChip.
        #[arg(long, value_name = "ZIP")]
        bootx_zip: Option<PathBuf>,
    },
}

fn main() -> ExitCode {
    let result = match Cli::parse().command {
        Command::Inspect { file } => inspect(&file),
        Command::Dump { output, force, bootx_zip } => dump(&output, force, bootx_zip.as_deref()),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

/// The stage loader: from `zip` if given, else from the cache or NationalChip.
fn stage_loader(zip: Option<&Path>) -> Result<Container, Box<dyn std::error::Error>> {
    let cache = Cache::default_location().ok_or("no per-user data directory (HOME is not set)")?;
    if let Some(path) = zip {
        return Ok(BootxZip::new(path, cache).load()?);
    }
    if cache.load().is_none() {
        eprintln!("Downloading NationalChip's flash tool to extract the stage loader (once)…");
    }
    Ok(NationalChipDownload { cache }.load()?)
}

fn dump(output: &Path, force: bool, bootx_zip: Option<&Path>) -> Result<(), Box<dyn std::error::Error>> {
    if output.exists() && !force {
        return Err(format!("{} exists; pass --force to overwrite it", output.display()).into());
    }
    let loader = stage_loader(bootx_zip)?;
    let mut session = XLoader::start(UsbPipe::open()?, &loader)?;
    let mut progress = CliProgress { label: "", total: 0 };
    let data = ops::full_dump(&mut session, &mut progress, &CancelToken::new())?;
    let sha = stage::sha256_hex(&data);
    std::fs::write(output, &data).map_err(|e| format!("{}: {e}", output.display()))?;
    let name = output.file_name().map_or_else(|| output.display().to_string(), |n| n.to_string_lossy().into_owned());
    let sidecar = PathBuf::from(format!("{}.sha256", output.display()));
    std::fs::write(&sidecar, format!("{sha}  {name}\n")).map_err(|e| format!("{}: {e}", sidecar.display()))?;
    println!("saved {} (SHA-256 {sha})", output.display());
    println!(
        "The keyboard is still in the loader. Nothing was written, so if you entered it with Esc or the vendor \
         command, a reset returns to the loader until the keyboard loses power: unplug it and switch it off."
    );
    Ok(())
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
