//! End-to-end `MockLoader` lifecycle test for Bank B **Asset Partition** flashing (Issue #15):
//!
//! **Stock Backup** → extract into local **Asset Library** → import & frame-reduce custom animated GIF
//! → pack **Asset Partition** → plan & flash Bank B → read-only dump & exit loader at `0xED000`
//! (asset sectors untouched) → restore **Stock Backup** byte-identically.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use ctrl87_core::abin;
use ctrl87_core::api::{CancelToken, NoProgress};
use ctrl87_core::asset_library::{ExtractionStatus, backup_and_extract_from_device};
use ctrl87_core::asset_partition::{AssetPartition, KEY_LABELS_LEN, MAX_SIZE, SlotEncoding};
use ctrl87_core::assets::encode::{RasterImage, encode_gif};
use ctrl87_core::assets::extractor::ExtractorRegistry;
use ctrl87_core::assets::media::{DownscaleFilter, MediaImportOptions, ScaleMode};
use ctrl87_core::assets::{FW113_HEADER, LINK_BASE};
use ctrl87_core::flashmap::{
    ASSET_PARTITION, BANK_A, BANK_A_IMAGE, BANK_B, BENV, Bank, FLASH_SIZE, KV_STORE, LOADER_EXIT_SECTOR, SECTOR,
};
use ctrl87_core::mock::MockLoader;
use ctrl87_core::{Error, ops, write};

const FW113_PAYLOAD_LEN: usize = 0x51964;
const FW113_PAYLOAD_CRC: u32 = 0x31E4_E3F1;
const ABIN_HEADER_LEN: usize = 0x40;

struct TempDir(PathBuf);

impl TempDir {
    fn new(prefix: &str) -> Self {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("ctrl87-test-{prefix}-{}-{n}", std::process::id()));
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

/// Patches 4 bytes at `payload[patch_off..patch_off + 4]` so `crc32fast::hash(payload) == target_crc`.
fn forge_crc32(payload: &mut [u8], patch_off: usize, target_crc: u32) {
    const POLY: u32 = 0xEDB8_8320;
    const INV_POLY: u32 = 0xDB71_0641;

    payload[patch_off..patch_off + 4].fill(0);

    let mut fwd = 0xFFFF_FFFFu32;
    for &b in &payload[..patch_off] {
        fwd ^= u32::from(b);
        for _ in 0..8 {
            fwd = if fwd & 1 != 0 { (fwd >> 1) ^ POLY } else { fwd >> 1 };
        }
    }

    let mut rev = !target_crc;
    for &b in payload[patch_off + 4..].iter().rev() {
        for _ in 0..8 {
            rev = if rev & 0x8000_0000 != 0 { ((rev ^ POLY) << 1) | 1 } else { rev << 1 };
        }
        rev ^= u32::from(b);
    }
    for _ in 0..32 {
        rev = if rev & 0x8000_0000 != 0 { (rev << 1) ^ INV_POLY } else { rev << 1 };
    }

    let patch = (fwd ^ rev).to_le_bytes();
    payload[patch_off..patch_off + 4].copy_from_slice(&patch);
    assert_eq!(crc32fast::hash(payload), target_crc);
}

fn write_at_linked(image: &mut [u8], addr: u32, data: &[u8]) {
    let off = (addr - LINK_BASE) as usize;
    image[off..off + data.len()].copy_from_slice(data);
}

fn synthetic_abin(payload_len: usize, boot_ver: u32) -> Vec<u8> {
    let mut image = vec![0u8; abin::HEADER_LEN + payload_len];
    image[..4].copy_from_slice(b"ABIN");
    image[0x04..0x08].copy_from_slice(&1u32.to_le_bytes());
    image[0x0C..0x10].copy_from_slice(&u32::try_from(payload_len).expect("fits u32").to_le_bytes());
    image[0x14..0x18].copy_from_slice(&0x1000_2180u32.to_le_bytes());
    image[0x20..0x24].copy_from_slice(&0x1000_2000u32.to_le_bytes());
    image[0x24..0x28].copy_from_slice(&boot_ver.to_le_bytes());
    for (i, b) in image[abin::HEADER_LEN..].iter_mut().enumerate() {
        *b = u8::try_from((i * 17 + 3) % 251).expect("fits u8");
    }
    abin::seal(&mut image);
    image
}

fn synthetic_fw113_update() -> Vec<u8> {
    let mut image = vec![0u8; ABIN_HEADER_LEN + FW113_PAYLOAD_LEN];
    image[..FW113_HEADER.len()].copy_from_slice(&FW113_HEADER);

    let wheel: Vec<u8> = (0u16..256).flat_map(|i| [(i & 0xFF) as u8, ((i * 3) & 0xFF) as u8, 0x5A]).collect();
    write_at_linked(&mut image, 0x1304_8420, &wheel);
    let breath: Vec<u8> = (0u8..128).map(|i| i.wrapping_mul(2)).collect();
    write_at_linked(&mut image, 0x1304_8964, &breath);
    write_at_linked(&mut image, 0x1304_8720, &[0x11; 102]);
    write_at_linked(&mut image, 0x1304_8884, &[0x22; 102]);
    write_at_linked(&mut image, 0x1304_89E4, &[0x33; 102]);
    write_at_linked(&mut image, 0x1304_8CB8, &[0x44; 102]);
    write_at_linked(&mut image, 0x1304_8B80, &[0x55; 108]);
    write_at_linked(&mut image, 0x1304_8BEC, &[0x66; 204]);
    write_at_linked(&mut image, 0x1304_8D20, &[0x77; 140]);

    let mut key_labels = vec![0u8; KEY_LABELS_LEN];
    for (idx, chunk) in key_labels.as_chunks_mut::<24>().0.iter_mut().enumerate() {
        chunk[0] = u8::try_from(idx).expect("fits u8");
        chunk[23] = 0xA5;
    }
    write_at_linked(&mut image, 0x1305_0BA8, &key_labels);

    let eyes_seq: [u8; 13] = [0, 1, 2, 3, 4, 5, 6, 5, 4, 3, 2, 1, 0];
    write_at_linked(&mut image, 0x1304_52C4, &eyes_seq);
    for frame in 0u8..7 {
        let addr = 0x1304_8E3C + u32::from(frame) * 24;
        write_at_linked(&mut image, addr, &[frame + 1; 24]);
    }

    let mut dino_ptrs = Vec::with_capacity(24 * 4);
    for frame in 0u32..24 {
        let frame_addr = 0x1301_0000 + frame * 576;
        dino_ptrs.extend_from_slice(&frame_addr.to_le_bytes());
        let mut bgr = vec![0u8; 576];
        bgr[0] = 0x10;
        bgr[1] = 0x20;
        bgr[2] = u8::try_from(0x30 + frame).expect("fits u8");
        write_at_linked(&mut image, frame_addr, &bgr);
    }
    write_at_linked(&mut image, 0x1304_8EE4, &dino_ptrs);

    let mut rain_ptrs = Vec::with_capacity(30 * 4);
    for frame in 0u32..30 {
        let frame_addr = 0x1302_0000 + frame * 576;
        rain_ptrs.extend_from_slice(&frame_addr.to_le_bytes());
        let mut bgr = vec![0u8; 576];
        bgr[0] = 0x01;
        bgr[1] = u8::try_from(0x80 + frame).expect("fits u8");
        bgr[2] = 0x02;
        write_at_linked(&mut image, frame_addr, &bgr);
    }
    write_at_linked(&mut image, 0x1304_8F44, &rain_ptrs);

    forge_crc32(&mut image[ABIN_HEADER_LEN..], 0x100, FW113_PAYLOAD_CRC);
    image
}

/// Builds a 1 MiB flash image with valid `BENV`, bootable Bank A firmware, fw 1.13 in Bank B,
/// erased `0xED000..0xEE000` loader exit sector, and sentinel data in RMK storage + KV store.
fn stock_flash_with_bootable_bank_a() -> Vec<u8> {
    let mut flash = vec![0xFF; FLASH_SIZE as usize];

    // Valid BENV at 0x1000 pointing to Bank A (0x2000) and Bank B (0x78000).
    let benv = &mut flash[BENV.start as usize..BENV.end as usize];
    benv.fill(0);
    benv[..4].copy_from_slice(b"BENV");
    benv[4..8].copy_from_slice(&1u32.to_le_bytes());
    benv[8..12].copy_from_slice(&BANK_A.start.to_le_bytes());
    benv[12..16].copy_from_slice(&BANK_B.start.to_le_bytes());
    let crc = crc32fast::hash(&benv[..0xFFC]);
    benv[0xFFC..0x1000].copy_from_slice(&crc.to_le_bytes());

    // Bootable Ctrl87 firmware in Bank A (boot_ver = 2).
    let bank_a_fw = synthetic_abin(0x8000, 2);
    flash[BANK_A.start as usize..BANK_A.start as usize + bank_a_fw.len()].copy_from_slice(&bank_a_fw);

    // Vendor fw 1.13 in Bank B (boot_ver = 1).
    let mut vendor_fw = synthetic_fw113_update();
    abin::set_boot_ver(&mut vendor_fw, 1);
    flash[BANK_B.start as usize..BANK_B.start as usize + vendor_fw.len()].copy_from_slice(&vendor_fw);

    // Sentinel bytes in RMK storage (0x70000) and vendor BLE KV store (0xEE000).
    flash[0x70000..0x70020].copy_from_slice(&[0x42; 32]);
    flash[KV_STORE.start as usize..KV_STORE.start as usize + 32].copy_from_slice(&[0x99; 32]);

    // Loader exit scratch sector (0xED000..0xEE000) stays erased (0xFF).
    flash[LOADER_EXIT_SECTOR.start as usize..LOADER_EXIT_SECTOR.end as usize].fill(0xFF);
    flash
}

fn synthetic_animated_gif(frame_count: usize, delay_ms: u16) -> Vec<u8> {
    let frames: Vec<RasterImage> = (0..frame_count)
        .map(|i| {
            let r = u8::try_from((i * 20 + 15) % 256).expect("fits u8");
            let g = u8::try_from((i * 40 + 30) % 256).expect("fits u8");
            let b = u8::try_from((i * 60 + 45) % 256).expect("fits u8");
            let mut rgb = Vec::with_capacity(32 * 24 * 3);
            for _ in 0..(32 * 24) {
                rgb.extend_from_slice(&[r, g, b]);
            }
            RasterImage { width: 32, height: 24, rgb }
        })
        .collect();
    let refs: Vec<&RasterImage> = frames.iter().collect();
    let delays = vec![delay_ms; frame_count];
    encode_gif(&refs, &delays).expect("encode animated gif")
}

#[test]
fn full_lifecycle_stock_backup_extract_import_pack_flash_exit_and_restore() {
    let tmp = TempDir::new("lifecycle");
    let backup_path = tmp.path().join("stock-backup.bin");
    let library_dir = tmp.path().join("asset-library");
    let gif_path = tmp.path().join("nyan-custom.gif");

    let original_flash = stock_flash_with_bootable_bank_a();
    let mut dev = MockLoader::new(original_flash.clone()).expect("mock loader");
    let cancel = CancelToken::new();

    // 1. Stock Backup + extract into local Asset Library (read-only: zero downloads).
    let report = backup_and_extract_from_device(
        &mut dev,
        &backup_path,
        &library_dir,
        &ExtractorRegistry::builtin(),
        &mut NoProgress,
        &cancel,
    )
    .expect("backup and extract");
    assert!(dev.downloads().is_empty(), "backup + extract must be read-only");
    assert_eq!(std::fs::read(&backup_path).expect("read backup"), original_flash);
    assert!(matches!(report.extraction, ExtractionStatus::Extracted { .. }));
    let mut library = report.library.expect("extracted library");

    // 2. Import and frame-reduce a 12-frame custom animated GIF (12 x 50 ms = 600 ms -> 4 frames).
    let gif_bytes = synthetic_animated_gif(12, 50);
    std::fs::write(&gif_path, &gif_bytes).expect("write gif");
    let custom_slot = library
        .import_media_file(
            &gif_path,
            Some("Custom GIF"),
            MediaImportOptions {
                scale_mode: ScaleMode::CenterCrop,
                filter: DownscaleFilter::Smooth,
                max_frames: Some(4),
                encoding: SlotEncoding::Rgb565,
                reactive_speed: false,
            },
        )
        .expect("import custom gif");
    assert_eq!(custom_slot.frame_count, 4);
    assert_eq!(custom_slot.default_delay_ms, 150, "4 reduced frames preserve 600 ms total duration");

    // 3. Pack Asset Partition and verify budget fits within 468 KiB.
    let budget = library.budget();
    assert!(budget.fits);
    assert!(budget.total_bytes <= MAX_SIZE);
    let partition = library.to_asset_partition().expect("to asset partition");
    let pack = partition.pack().expect("pack asset partition");
    assert_eq!(pack.len(), budget.total_bytes);

    // 4. Plan & flash Bank B Asset Partition via MockLoader.
    let current = ops::full_dump(&mut dev, &mut NoProgress, &cancel).expect("dump before flash");
    let plan = write::plan_asset_partition(&current, &pack).expect("plan asset partition");
    assert_eq!(plan.boot.boots, Some(Bank::A));
    assert!(!plan.is_empty());
    assert!(
        plan.runs.iter().all(|r| r.start >= ASSET_PARTITION.start && r.end <= ASSET_PARTITION.end),
        "writes must stay strictly inside 0x78000..0xED000, got {:#x?}",
        plan.runs
    );

    write::execute(&mut dev, &plan, &mut NoProgress, &cancel).expect("execute asset partition write");
    assert_eq!(dev.flash(), plan.after);
    // Every recorded download must be inside 0x78000..0xED000.
    assert!(
        dev.downloads().iter().all(|r| r.start >= ASSET_PARTITION.start && r.end <= ASSET_PARTITION.end),
        "downloads escaped Asset Partition: {:#x?}",
        dev.downloads()
    );
    // Re-planning against the flashed device produces 0 changed sectors.
    assert!(write::plan_asset_partition(dev.flash(), &pack).expect("re-plan").is_empty());

    let flashed_assets = dev.flash()[ASSET_PARTITION.start as usize..ASSET_PARTITION.end as usize].to_vec();
    let parsed_back = AssetPartition::parse(&flashed_assets).expect("parse flashed asset partition");
    assert_eq!(parsed_back, partition);

    // 5. Read-only dump + exit loader at 0xED000: Asset Partition must remain byte-identical.
    let downloads_before_exit = dev.downloads().len();
    let _post_flash_dump = ops::full_dump(&mut dev, &mut NoProgress, &cancel).expect("read-only dump");
    ops::clear_boot_mode(&mut dev).expect("exit loader at 0xED000");
    assert_eq!(
        &dev.downloads()[downloads_before_exit..],
        &[LOADER_EXIT_SECTOR],
        "loader exit must touch only 0xED000..0xEE000"
    );
    assert_eq!(
        &dev.flash()[ASSET_PARTITION.start as usize..ASSET_PARTITION.end as usize],
        flashed_assets.as_slice(),
        "Asset Partition bytes changed during read-only dump + loader exit"
    );
    assert_eq!(&dev.flash()[0x70000..0x70020], &[0x42; 32], "RMK storage untouched");
    assert_eq!(&dev.flash()[KV_STORE.start as usize..KV_STORE.start as usize + 32], &[0x99; 32], "KV store untouched");

    // 6. Restore untouched Stock Backup via MockLoader: entire 1 MiB flash is byte-identical to stock!
    let stock_backup = std::fs::read(&backup_path).expect("read stock backup");
    let restore_plan = write::plan_restore(dev.flash(), &stock_backup).expect("plan restore");
    write::execute(&mut dev, &restore_plan, &mut NoProgress, &cancel).expect("execute restore");
    assert_eq!(dev.flash(), original_flash.as_slice(), "restored flash must be byte-identical to original stock image");
}

#[test]
fn combined_bank_a_and_assets_and_safety_guards() {
    let original = stock_flash_with_bootable_bank_a();
    let new_firmware = synthetic_abin(0x6000, 3);
    let pack = AssetPartition::default().pack().expect("pack empty partition");

    // Combined Bank A + Asset Partition plan in one loader session.
    let plan = write::plan_bank_a_and_assets(&original, &new_firmware, &pack).expect("plan combined");
    assert_eq!(plan.boot.boots, Some(Bank::A));
    assert!(plan.runs.iter().all(|r| {
        (r.start >= BANK_A_IMAGE.start && r.end <= BANK_A_IMAGE.end)
            || (r.start >= ASSET_PARTITION.start && r.end <= ASSET_PARTITION.end)
    }));

    let mut dev = MockLoader::new(original.clone()).expect("mock loader");
    write::execute(&mut dev, &plan, &mut NoProgress, &CancelToken::new()).expect("execute combined");
    assert_eq!(dev.flash(), plan.after);
    assert_eq!(dev.flash()[0x70000..0x70020], [0x42; 32]);
    assert!(dev.flash()[LOADER_EXIT_SECTOR.start as usize..LOADER_EXIT_SECTOR.end as usize].iter().all(|&b| b == 0xFF));

    // Over-budget (>468 KiB) pack is rejected.
    let mut over_budget = pack.clone();
    over_budget.resize(MAX_SIZE + usize::try_from(SECTOR).expect("fits usize"), 0xFF);
    assert!(matches!(write::plan_asset_partition(&original, &over_budget), Err(Error::DoesNotFit { .. })));
    assert!(matches!(
        write::plan_bank_a_and_assets(&original, &new_firmware, &over_budget),
        Err(Error::DoesNotFit { .. })
    ));

    // Unbootable Bank A is rejected by plan_asset_partition.
    let mut no_bank_a = original;
    no_bank_a[BANK_A.start as usize..BANK_A.start as usize + 0x100].fill(0xFF);
    assert!(matches!(write::plan_asset_partition(&no_bank_a, &pack), Err(Error::WouldNotBoot(_))));
}
