//! End-to-end tests for versioned stock extractor profiles, untouched **Stock Backup**, and portable **Asset Library**.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use ctrl87_core::api::{CancelToken, NoProgress};
use ctrl87_core::asset_library::{
    AssetLibrary, ExtractResult, ExtractionStatus, KEY_LABELS_FILE, LIGHTING_TABLES_FILE, LibrarySource, MANIFEST_FILE,
    backup_and_extract_from_device, save_stock_backup,
};
use ctrl87_core::asset_partition::{
    AssetPartition, DisplaySlot, FLAG_MONO_GRADIENT, FLAG_REACTIVE_SPEED, KEY_LABELS_LEN, KeyLabelsData,
    LIGHTING_TABLES_LEN, LightingTablesData, SlotEncoding,
};
use ctrl87_core::assets::extractor::{
    DetectedFirmware, ExtractedDisplaySlot, ExtractedStockAssets, ExtractorRegistry, SlotOrigin, StockExtractorProfile,
};
use ctrl87_core::assets::{FW113_HEADER, LINK_BASE};
use ctrl87_core::flashmap::{BANK_B, FLASH_SIZE};
use ctrl87_core::mock::MockLoader;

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
///
/// Uses standard GF(2) CRC-32 reverse-shifting (polynomial `0xEDB88320`, inverse polynomial `0xDB710641`).
fn forge_crc32(payload: &mut [u8], patch_off: usize, target_crc: u32) {
    const POLY: u32 = 0xEDB8_8320;
    const INV_POLY: u32 = 0xDB71_0641;

    payload[patch_off..patch_off + 4].fill(0);

    // 1. Standard forward CRC-32 state right before `patch_off`.
    let mut fwd = 0xFFFF_FFFFu32;
    for &b in &payload[..patch_off] {
        fwd ^= u32::from(b);
        for _ in 0..8 {
            fwd = if fwd & 1 != 0 { (fwd >> 1) ^ POLY } else { fwd >> 1 };
        }
    }

    // 2. Invert CRC-32 from the end of `payload` back to `patch_off + 4`.
    let mut rev = !target_crc;
    for &b in payload[patch_off + 4..].iter().rev() {
        for _ in 0..8 {
            rev = if rev & 0x8000_0000 != 0 { ((rev ^ POLY) << 1) | 1 } else { rev << 1 };
        }
        rev ^= u32::from(b);
    }
    // Undo the 4 zero-byte steps at `patch_off..patch_off + 4` to find the exact 4 bytes needed.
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

/// Builds a synthetic standalone fw 1.13 update image (`ABIN` header + `0x51964` payload matching CRC `0x31E4E3F1`)
/// with distinct, verifiable data in every lighting table, key label, and stock display animation.
fn synthetic_fw113_update() -> Vec<u8> {
    let mut image = vec![0u8; ABIN_HEADER_LEN + FW113_PAYLOAD_LEN];
    image[..FW113_HEADER.len()].copy_from_slice(&FW113_HEADER);

    // Lighting tables.
    let wheel: Vec<u8> = (0u16..256).flat_map(|i| [(i & 0xFF) as u8, ((i * 3) & 0xFF) as u8, 0x5A]).collect();
    write_at_linked(&mut image, 0x1304_8420, &wheel);
    let breath: Vec<u8> = (0u8..128).map(|i| i.wrapping_mul(2)).collect();
    write_at_linked(&mut image, 0x1304_8964, &breath);
    write_at_linked(&mut image, 0x1304_8720, &[0x11; 102]); // grid
    write_at_linked(&mut image, 0x1304_8884, &[0x22; 102]); // snake
    write_at_linked(&mut image, 0x1304_89E4, &[0x33; 102]); // snake_up
    write_at_linked(&mut image, 0x1304_8CB8, &[0x44; 102]); // order
    write_at_linked(&mut image, 0x1304_8B80, &[0x55; 108]); // rings
    write_at_linked(&mut image, 0x1304_8BEC, &[0x66; 204]); // spokes
    write_at_linked(&mut image, 0x1304_8D20, &[0x77; 140]); // fountains

    // Key labels (96 × 24 = 2,304 bytes).
    let mut key_labels = vec![0u8; KEY_LABELS_LEN];
    for (idx, chunk) in key_labels.as_chunks_mut::<24>().0.iter_mut().enumerate() {
        chunk[0] = u8::try_from(idx).expect("fits u8");
        chunk[23] = 0xA5;
    }
    write_at_linked(&mut image, 0x1305_0BA8, &key_labels);

    // Mode 1: Blinking eyes (13-step order referencing 7 frames 0..=6).
    let eyes_seq: [u8; 13] = [0, 1, 2, 3, 4, 5, 6, 5, 4, 3, 2, 1, 0];
    write_at_linked(&mut image, 0x1304_52C4, &eyes_seq);
    for frame in 0u8..7 {
        let addr = 0x1304_8E3C + u32::from(frame) * 24;
        write_at_linked(&mut image, addr, &[frame + 1; 24]);
    }

    // Mode 2: Dinosaur (24 BGR frames; place frame buffers at unused space 0x1301_0000..).
    let mut dino_ptrs = Vec::with_capacity(24 * 4);
    for frame in 0u32..24 {
        let frame_addr = 0x1301_0000 + frame * 576;
        dino_ptrs.extend_from_slice(&frame_addr.to_le_bytes());
        let mut bgr = vec![0u8; 576];
        // Pixel 0: [B=0x10, G=0x20, R=0x30 + frame] -> RGB [0x30 + frame, 0x20, 0x10].
        bgr[0] = 0x10;
        bgr[1] = 0x20;
        bgr[2] = u8::try_from(0x30 + frame).expect("fits u8");
        write_at_linked(&mut image, frame_addr, &bgr);
    }
    write_at_linked(&mut image, 0x1304_8EE4, &dino_ptrs);

    // Mode 3: Code rain (30 BGR frames; place frame buffers at 0x1302_0000..).
    let mut rain_ptrs = Vec::with_capacity(30 * 4);
    for frame in 0u32..30 {
        let frame_addr = 0x1302_0000 + frame * 576;
        rain_ptrs.extend_from_slice(&frame_addr.to_le_bytes());
        let mut bgr = vec![0u8; 576];
        // Pixel 0: [B=0x01, G=0x80 + frame, R=0x02] -> RGB [0x02, 0x80 + frame, 0x01].
        bgr[0] = 0x01;
        bgr[1] = u8::try_from(0x80 + frame).expect("fits u8");
        bgr[2] = 0x02;
        write_at_linked(&mut image, frame_addr, &bgr);
    }
    write_at_linked(&mut image, 0x1304_8F44, &rain_ptrs);

    // Patch 4 unused bytes at payload offset 0x100 (linked 0x1300_2140) to hit exact fw 1.13 payload CRC-32.
    forge_crc32(&mut image[ABIN_HEADER_LEN..], 0x100, FW113_PAYLOAD_CRC);
    image
}

/// Builds a synthetic 1 MiB flash dump with fw 1.13 in Bank B and optional legacy custom picture + GIF.
fn synthetic_fw113_flash(with_legacy_custom: bool) -> Vec<u8> {
    let mut flash = vec![0xFFu8; FLASH_SIZE as usize];
    let fw = synthetic_fw113_update();
    let bank_b = BANK_B.start as usize;
    flash[bank_b..bank_b + fw.len()].copy_from_slice(&fw);

    if with_legacy_custom {
        // Two append-log records in 0xFC000 (384 bytes each); extractor must pick the second (latest).
        flash[0xFC000..0xFC180].fill(0x11);
        let mut latest_pic = vec![0u8; 384];
        for (i, chunk) in latest_pic.as_chunks_mut::<2>().0.iter_mut().enumerate() {
            let v = u16::try_from(0xF800 + (i & 0x1F)).expect("fits u16");
            chunk.copy_from_slice(&v.to_le_bytes());
        }
        flash[0xFC180..0xFC300].copy_from_slice(&latest_pic);

        // Settings record at 0xF0000 indicating 3 legacy GIF frames at 0xFD000.
        flash[0xF0000..0xF0040].fill(0x00);
        flash[0xF0000 + 59] = 3;
        for f in 0usize..3 {
            let start = 0xFD000 + f * 384;
            flash[start..start + 384].fill(u8::try_from(0xA0 + f).expect("fits u8"));
        }
    }

    flash
}

fn copy_dir_recursive(src: &Path, dst: &Path) {
    std::fs::create_dir_all(dst).expect("mkdir");
    for entry in std::fs::read_dir(src).expect("read_dir") {
        let entry = entry.expect("dir entry");
        let ty = entry.file_type().expect("file_type");
        let target = dst.join(entry.file_name());
        if ty.is_dir() {
            copy_dir_recursive(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), target).expect("copy file");
        }
    }
}

#[test]
fn backup_and_extract_fw113_flash_end_to_end() {
    let tmp = TempDir::new("fw113-e2e");
    let flash = synthetic_fw113_flash(true);
    let mut loader = MockLoader::new(flash.clone()).expect("mock loader");

    let backup_path = tmp.path().join("backups/stock-backup.bin");
    let lib_dir = tmp.path().join("asset-library");
    let registry = ExtractorRegistry::builtin();
    let cancel = CancelToken::new();

    let report =
        backup_and_extract_from_device(&mut loader, &backup_path, &lib_dir, &registry, &mut NoProgress, &cancel)
            .expect("backup and extract");

    // 1. Untouched Stock Backup matches device flash byte-for-byte.
    assert_eq!(report.backup.size, FLASH_SIZE as usize);
    let saved_backup = std::fs::read(&backup_path).expect("read backup");
    assert_eq!(saved_backup, flash);
    assert!(loader.downloads().is_empty(), "backup must be read-only");

    // 2. Extraction summary matches fw 1.13 + legacy custom picture + legacy custom GIF.
    assert_eq!(
        report.extraction,
        ExtractionStatus::Extracted {
            profile_id: "fw-1.13".into(),
            firmware_version: "1.13".into(),
            from_flash_dump: true,
            slot_count: 5,
            has_legacy_custom_picture: true,
            has_legacy_custom_gif: true,
        }
    );

    let lib = report.library.expect("library created");
    assert!(lib_dir.join(MANIFEST_FILE).is_file());
    assert!(lib_dir.join(LIGHTING_TABLES_FILE).is_file());
    assert!(lib_dir.join(KEY_LABELS_FILE).is_file());
    assert_eq!(lib.manifest().slots.len(), 5);

    // 3. Portability: copy the Asset Library to a completely new path, open it, and pack a valid C87A v1 partition.
    let relocated = tmp.path().join("relocated-library");
    copy_dir_recursive(&lib_dir, &relocated);
    let reopened = AssetLibrary::open(&relocated).expect("open relocated library");
    let partition = reopened.to_asset_partition().expect("build partition");
    let packed = partition.pack().expect("pack C87A v1");
    let parsed = AssetPartition::parse(&packed).expect("parse packed C87A v1");

    assert_eq!(parsed, partition);
    assert_eq!(parsed.lighting_tables.as_ref().expect("lighting").breath[1], 2);
    assert_eq!(parsed.key_labels.as_ref().expect("key labels").glyphs[95][0], 95);
    assert_eq!(parsed.display_slots.len(), 5);

    // Slot 0: Blinking eyes (Mono + MONO_GRADIENT + 13-step order).
    let eyes = &parsed.display_slots[0];
    assert_eq!(eyes.encoding, SlotEncoding::Mono);
    assert_eq!(eyes.flags, FLAG_MONO_GRADIENT);
    assert_eq!(eyes.frame_count, 7);
    assert_eq!(eyes.default_delay_ms, 120);
    assert_eq!(eyes.frame_order, vec![0, 1, 2, 3, 4, 5, 6, 5, 4, 3, 2, 1, 0]);

    // Slot 1: Dinosaur (Rgb888, BGR -> RGB verified).
    let dino = &parsed.display_slots[1];
    assert_eq!(dino.encoding, SlotEncoding::Rgb888);
    assert_eq!(dino.flags, 0);
    assert_eq!(dino.frame_count, 24);
    assert_eq!(dino.default_delay_ms, 60);
    assert_eq!(&dino.frame_data[0..3], &[0x30, 0x20, 0x10]);

    // Slot 2: Code rain (Rgb888 + REACTIVE_SPEED, BGR -> RGB verified).
    let rain = &parsed.display_slots[2];
    assert_eq!(rain.encoding, SlotEncoding::Rgb888);
    assert_eq!(rain.flags, FLAG_REACTIVE_SPEED);
    assert_eq!(rain.frame_count, 30);
    assert_eq!(rain.default_delay_ms, 140);
    assert_eq!(&rain.frame_data[0..3], &[0x02, 0x80, 0x01]);

    // Slot 3: Legacy custom picture (latest record from 0xFC000).
    let pic = &parsed.display_slots[3];
    assert_eq!(pic.encoding, SlotEncoding::Rgb565);
    assert_eq!(pic.frame_count, 1);
    assert_eq!(pic.default_delay_ms, 0);
    assert_eq!(&pic.frame_data[0..2], &0xF800u16.to_le_bytes());

    // Slot 4: Legacy custom GIF (3 frames from 0xFD000).
    let gif = &parsed.display_slots[4];
    assert_eq!(gif.encoding, SlotEncoding::Rgb565);
    assert_eq!(gif.frame_count, 3);
    assert_eq!(gif.default_delay_ms, 60);
    assert_eq!(gif.frame_data[0], 0xA0);
    assert_eq!(gif.frame_data[384], 0xA1);
    assert_eq!(gif.frame_data[768], 0xA2);
}

#[test]
fn extract_from_standalone_fw113_update_file() {
    let tmp = TempDir::new("fw113-update");
    let update = synthetic_fw113_update();
    let update_path = tmp.path().join("c87_keyboard_0113.bin");
    std::fs::write(&update_path, &update).expect("write update");

    let lib_dir = tmp.path().join("library");
    let registry = ExtractorRegistry::builtin();
    let ExtractResult::Extracted { library, status } =
        AssetLibrary::extract_from_file(&lib_dir, &update_path, &registry).expect("extract")
    else {
        panic!("expected fw 1.13 extraction to succeed");
    };

    assert_eq!(
        status,
        ExtractionStatus::Extracted {
            profile_id: "fw-1.13".into(),
            firmware_version: "1.13".into(),
            from_flash_dump: false,
            slot_count: 3,
            has_legacy_custom_picture: false,
            has_legacy_custom_gif: false,
        }
    );
    assert_eq!(library.manifest().slots.len(), 3);
    assert_eq!(std::fs::read(&update_path).expect("read update"), update);
}

#[test]
fn non_113_dump_completes_backup_warns_and_allows_fallback_paths() {
    let tmp = TempDir::new("non-113");
    let mut non_113_flash = vec![0xFFu8; FLASH_SIZE as usize];
    // Put a different ABIN header in Bank B (simulating an unknown stock version like 1.14).
    non_113_flash[BANK_B.start as usize..BANK_B.start as usize + 8]
        .copy_from_slice(&[b'A', b'B', b'I', b'N', 0x01, 0x00, 0x00, 0x00]);

    let mut loader = MockLoader::new(non_113_flash.clone()).expect("mock loader");
    let backup_path = tmp.path().join("stock-backup-other.bin");
    let lib_dir = tmp.path().join("library");
    let registry = ExtractorRegistry::builtin();
    let cancel = CancelToken::new();

    let report =
        backup_and_extract_from_device(&mut loader, &backup_path, &lib_dir, &registry, &mut NoProgress, &cancel)
            .expect("backup must succeed even for non-1.13");

    // Stock Backup is saved untouched.
    assert_eq!(std::fs::read(&backup_path).expect("read backup"), non_113_flash);
    assert!(report.library.is_none());
    match &report.extraction {
        ExtractionStatus::UnsupportedFirmware { warning, supported_versions } => {
            assert_eq!(supported_versions, &vec!["1.13".to_owned()]);
            assert!(warning.contains("1.13"), "warning should name 1.13: {warning}");
        }
        ExtractionStatus::Extracted { .. } => panic!("non-1.13 dump should not match fw 1.13"),
    }

    // Fallback path 1: initialize a custom-only Asset Library.
    let mut custom_lib = AssetLibrary::init_custom_only(&lib_dir).expect("init custom-only");
    assert_eq!(custom_lib.manifest().source, LibrarySource::CustomOnly);
    assert!(custom_lib.manifest().lighting_tables.is_none());
    assert!(custom_lib.manifest().key_labels.is_none());
    assert_eq!(custom_lib.manifest().slots, []);

    let reopened = AssetLibrary::open(&lib_dir).expect("reopen custom-only");
    let packed = reopened.to_asset_partition().expect("partition").pack().expect("pack empty partition");
    let parsed = AssetPartition::parse(&packed).expect("parse empty partition");
    assert!(parsed.lighting_tables.is_none());
    assert!(parsed.key_labels.is_none());
    assert_eq!(parsed.display_slots, []);

    // Fallback path 2: supply a stock 1.13 firmware file to populate the library.
    let fw113_path = tmp.path().join("fw113.bin");
    std::fs::write(&fw113_path, synthetic_fw113_update()).expect("write 1.13 file");
    let status = custom_lib.populate_from_stock_file(&fw113_path, &registry).expect("populate from 1.13");
    assert!(
        matches!(status, ExtractionStatus::Extracted { ref firmware_version, slot_count: 3, .. } if firmware_version == "1.13")
    );
    assert!(custom_lib.load_lighting_tables().expect("load lighting").is_some());
    assert!(custom_lib.load_key_labels().expect("load labels").is_some());
    assert_eq!(custom_lib.manifest().slots.len(), 3);
}

#[test]
fn registry_dispatches_to_custom_contributed_profile() {
    struct MockFw120Profile;

    impl StockExtractorProfile for MockFw120Profile {
        fn id(&self) -> &'static str {
            "fw-1.20-mock"
        }

        fn version(&self) -> &'static str {
            "1.20"
        }

        fn description(&self) -> &'static str {
            "Mock community-contributed profile for fw 1.20"
        }

        fn detect(&self, data: &[u8]) -> Option<DetectedFirmware> {
            data.starts_with(b"MOCK120").then_some(DetectedFirmware {
                profile_id: self.id(),
                firmware_version: self.version(),
                base_offset: 0,
                is_flash_dump: false,
            })
        }

        fn extract(&self, _data: &[u8], detected: &DetectedFirmware) -> ctrl87_core::Result<ExtractedStockAssets> {
            Ok(ExtractedStockAssets {
                profile_id: detected.profile_id.to_owned(),
                firmware_version: detected.firmware_version.to_owned(),
                from_flash_dump: false,
                lighting_tables: LightingTablesData::from_bytes(&vec![0u8; LIGHTING_TABLES_LEN])?,
                key_labels: KeyLabelsData::from_bytes(&vec![0u8; KEY_LABELS_LEN])?,
                display_slots: vec![ExtractedDisplaySlot {
                    id: "stock-mock".into(),
                    name: "Mock Slot".into(),
                    origin: SlotOrigin::Stock,
                    slot: DisplaySlot {
                        encoding: SlotEncoding::Mono,
                        flags: 0,
                        frame_count: 1,
                        default_delay_ms: 0,
                        frame_data: vec![0xFF; 24],
                        frame_order: Vec::new(),
                        delays_ms: Vec::new(),
                    },
                }],
            })
        }
    }

    let tmp = TempDir::new("custom-profile");
    let mut registry = ExtractorRegistry::builtin();
    registry.register(Box::new(MockFw120Profile));
    assert_eq!(registry.supported_versions(), vec!["1.13", "1.20"]);

    let ExtractResult::Extracted { library, status } =
        AssetLibrary::extract_from_bytes(tmp.path(), b"MOCK120-payload", &registry, None).expect("extract")
    else {
        panic!("expected custom profile to match");
    };

    assert!(
        matches!(status, ExtractionStatus::Extracted { ref profile_id, ref firmware_version, slot_count: 1, .. } if profile_id == "fw-1.20-mock" && firmware_version == "1.20")
    );
    assert_eq!(library.manifest().slots[0].id, "stock-mock");
}

#[test]
fn corrupted_fw113_payload_returns_error_not_unsupported() {
    let tmp = TempDir::new("corrupt-fw113");
    let mut bad = synthetic_fw113_update();
    bad[ABIN_HEADER_LEN + 0x200] ^= 0xFF; // break payload CRC-32

    let registry = ExtractorRegistry::builtin();
    let err = AssetLibrary::extract_from_bytes(tmp.path(), &bad, &registry, None)
        .expect_err("corrupted 1.13 must error instead of reporting unsupported");
    assert!(err.to_string().contains("CRC"), "unexpected error: {err}");
}

#[test]
fn open_rejects_path_traversal_in_manifest() {
    let tmp = TempDir::new("traversal");
    let bad_manifest = serde_json::json!({
        "format_version": 1,
        "source": { "kind": "custom_only" },
        "lighting_tables": "../outside.bin",
        "slots": []
    });
    std::fs::write(tmp.path().join(MANIFEST_FILE), bad_manifest.to_string()).expect("write manifest");

    let err = AssetLibrary::open(tmp.path()).expect_err("path traversal must be rejected");
    assert!(err.to_string().contains("escapes"), "unexpected error: {err}");
}

#[test]
fn save_stock_backup_refuses_to_overwrite_existing_file() {
    let tmp = TempDir::new("backup-no-overwrite");
    let backup_path = tmp.path().join("stock-backup.bin");
    let original = vec![0xAAu8; FLASH_SIZE as usize];
    let replacement = vec![0x55u8; FLASH_SIZE as usize];

    save_stock_backup(&backup_path, &original).expect("initial backup should succeed");

    let err = save_stock_backup(&backup_path, &replacement)
        .expect_err("second backup to the same path must refuse to overwrite");
    let msg = err.to_string().to_lowercase();
    assert!(msg.contains("already exists"), "error should clearly state backup already exists: {err}");
    assert_eq!(std::fs::read(&backup_path).expect("read original backup"), original);
}

#[test]
fn backup_and_extract_from_device_refuses_to_overwrite_existing_backup() {
    let tmp = TempDir::new("backup-extract-no-overwrite");
    let backup_path = tmp.path().join("stock-backup.bin");
    let library_dir = tmp.path().join("asset-library");
    let original = vec![0xAAu8; FLASH_SIZE as usize];

    save_stock_backup(&backup_path, &original).expect("initial backup should succeed");

    let mut loader = MockLoader::new(synthetic_fw113_flash(false)).expect("mock loader");
    let registry = ExtractorRegistry::builtin();
    let mut progress = NoProgress;
    let cancel = CancelToken::new();

    let err =
        backup_and_extract_from_device(&mut loader, &backup_path, &library_dir, &registry, &mut progress, &cancel)
            .expect_err("must refuse to overwrite existing stock backup");
    let msg = err.to_string().to_lowercase();
    assert!(msg.contains("already exists"), "error should clearly state backup already exists: {err}");
    assert_eq!(std::fs::read(&backup_path).expect("read original backup"), original);
    assert!(!library_dir.exists(), "library directory must not be created when backup fails");
}

#[test]
fn init_custom_only_and_from_extracted_refuse_to_overwrite_existing_library() {
    let tmp = TempDir::new("no-overwrite-lib");
    let lib_dir = tmp.path().join("asset-library");
    let registry = ExtractorRegistry::builtin();
    let update = synthetic_fw113_update();

    let mut lib = AssetLibrary::init_custom_only(&lib_dir).expect("initial init_custom_only");
    let frame = ctrl87_core::assets::encode::RasterImage { width: 16, height: 12, rgb: vec![0x42; 16 * 12 * 3] };
    let png = ctrl87_core::assets::encode::encode_png(&[&frame], None).expect("encode png");
    lib.import_media_bytes(&png, "My Logo", ctrl87_core::assets::media::MediaImportOptions::default())
        .expect("import custom slot");

    // init_custom_only must refuse to overwrite an existing manifest.json.
    let err = AssetLibrary::init_custom_only(&lib_dir).expect_err("must refuse to overwrite existing library");
    assert!(err.to_string().contains("already exists"), "unexpected error: {err}");

    // from_extracted (via extract_from_bytes) must also refuse to overwrite an existing manifest.json.
    let err = AssetLibrary::extract_from_bytes(&lib_dir, &update, &registry, None)
        .expect_err("extract_from_bytes must refuse to overwrite existing library");
    assert!(err.to_string().contains("already exists"), "unexpected error: {err}");

    // Original custom slot must still be intact.
    let reopened = AssetLibrary::open(&lib_dir).expect("reopen untouched library");
    assert_eq!(reopened.manifest().slots.len(), 1);
    assert_eq!(reopened.manifest().slots[0].id, "custom-my-logo");
}

#[test]
fn populate_from_stock_bytes_preserves_slot_order_and_enabled_state() {
    let tmp = TempDir::new("reextract-preserve");
    let lib_dir = tmp.path().join("asset-library");
    let registry = ExtractorRegistry::builtin();
    let flash = synthetic_fw113_flash(true);

    let ExtractResult::Extracted { mut library, .. } =
        AssetLibrary::extract_from_bytes(&lib_dir, &flash, &registry, None).expect("initial extract")
    else {
        panic!("expected fw 1.13 extraction");
    };

    // Import a custom slot, disable two stock/legacy slots, and customize the order.
    let frame = ctrl87_core::assets::encode::RasterImage { width: 16, height: 12, rgb: vec![0x99; 16 * 12 * 3] };
    let png = ctrl87_core::assets::encode::encode_png(&[&frame], None).expect("encode png");
    let custom = library
        .import_media_bytes(&png, "Banner", ctrl87_core::assets::media::MediaImportOptions::default())
        .expect("import custom");
    library.set_slot_enabled("stock-dino", false).expect("disable stock-dino");
    library.set_slot_enabled("legacy-custom-picture", false).expect("disable legacy-custom-picture");
    library
        .reorder_slots(&[
            "stock-rain",
            custom.id.as_str(),
            "stock-dino",
            "legacy-custom-picture",
            "stock-eyes",
            "legacy-custom-gif",
        ])
        .expect("reorder slots");

    // Re-extract from the same Stock Backup; user's order and enabled flags must be preserved.
    let status = library.populate_from_stock_bytes(&flash, &registry, None).expect("re-extract");
    assert!(matches!(status, ExtractionStatus::Extracted { slot_count: 5, .. }));

    let ids: Vec<&str> = library.manifest().slots.iter().map(|s| s.id.as_str()).collect();
    assert_eq!(
        ids,
        vec!["stock-rain", "custom-banner", "stock-dino", "legacy-custom-picture", "stock-eyes", "legacy-custom-gif"]
    );
    let enabled_flags: Vec<(&str, bool)> =
        library.manifest().slots.iter().map(|s| (s.id.as_str(), s.enabled)).collect();
    assert_eq!(
        enabled_flags,
        vec![
            ("stock-rain", true),
            ("custom-banner", true),
            ("stock-dino", false),
            ("legacy-custom-picture", false),
            ("stock-eyes", true),
            ("legacy-custom-gif", true),
        ]
    );
}

#[test]
fn slot_speed_percent_scales_delays_non_destructively_and_persists() {
    let tmp = TempDir::new("slot-speed");
    let lib_dir = tmp.path().join("asset-library");
    let registry = ExtractorRegistry::builtin();
    let flash = synthetic_fw113_flash(false);

    let ExtractResult::Extracted { mut library, .. } =
        AssetLibrary::extract_from_bytes(&lib_dir, &flash, &registry, None).expect("extract")
    else {
        panic!("expected fw 1.13 extraction");
    };

    // Baseline stock-dino has uniform delay 120 ms (from fw 1.13 extractor).
    let baseline_entry = library.manifest().slots.iter().find(|s| s.id == "stock-dino").expect("stock-dino").clone();
    assert_eq!(baseline_entry.speed_percent, None);
    let orig_default_delay = baseline_entry.default_delay_ms;
    assert!(orig_default_delay > 0);

    // Set 200% (2.0x) speed: loaded slot & packed partition should halve delays, while manifest keeps original delays.
    let updated = library.set_slot_speed_percent("stock-dino", Some(200)).expect("set 200% speed");
    assert_eq!(updated.speed_percent, Some(200));
    assert_eq!(updated.default_delay_ms, orig_default_delay, "manifest base delay must remain untouched");

    let loaded = library.load_slot(&updated).expect("load scaled slot");
    let expected_half = u16::try_from(((u64::from(orig_default_delay) * 100 + 100) / 200).max(16)).expect("fits u16");
    assert_eq!(loaded.default_delay_ms, expected_half);

    // Packed C87A partition must contain the scaled delay.
    let packed = library.pack_asset_partition().expect("pack");
    let parsed = ctrl87_core::asset_partition::AssetPartition::parse(&packed).expect("parse packed");
    let dino_idx = library.manifest().slots.iter().position(|s| s.id == "stock-dino").expect("dino idx");
    assert_eq!(parsed.display_slots[dino_idx].default_delay_ms, expected_half);

    // Reopening from disk preserves speed_percent.
    let mut reopened = AssetLibrary::open(&lib_dir).expect("reopen");
    let reopened_dino = reopened.manifest().slots.iter().find(|s| s.id == "stock-dino").expect("dino");
    assert_eq!(reopened_dino.speed_percent, Some(200));

    // Setting 100% (default) normalizes to None and restores original delay.
    let reset = reopened.set_slot_speed_percent("stock-dino", Some(100)).expect("reset to 100%");
    assert_eq!(reset.speed_percent, None);
    let restored = reopened.load_slot(&reset).expect("load restored slot");
    assert_eq!(restored.default_delay_ms, orig_default_delay);
}

#[test]
fn slot_speed_percent_scales_per_step_delays_clamps_validates_and_survives_refresh() {
    let tmp = TempDir::new("slot-speed-edges");
    let lib_dir = tmp.path().join("asset-library");
    let registry = ExtractorRegistry::builtin();
    let flash = synthetic_fw113_flash(true);

    let ExtractResult::Extracted { mut library, .. } =
        AssetLibrary::extract_from_bytes(&lib_dir, &flash, &registry, None).expect("extract")
    else {
        panic!("expected fw 1.13 extraction");
    };

    // Static slot rejects non-default speed.
    let err = library.set_slot_speed_percent("legacy-custom-picture", Some(120)).expect_err("static slot must fail");
    assert!(err.to_string().contains("static"), "unexpected error: {err}");

    // Out-of-range speeds rejected.
    assert!(library.set_slot_speed_percent("stock-dino", Some(10)).is_err());
    assert!(library.set_slot_speed_percent("stock-dino", Some(500)).is_err());

    // Custom APNG with per-step delays [120, 60, 20]: at 120% -> [100, 50, 17]; at 400% -> [30, 16, 16].
    let f1 = ctrl87_core::assets::encode::RasterImage { width: 16, height: 12, rgb: vec![0x10; 16 * 12 * 3] };
    let f2 = ctrl87_core::assets::encode::RasterImage { width: 16, height: 12, rgb: vec![0x80; 16 * 12 * 3] };
    let f3 = ctrl87_core::assets::encode::RasterImage { width: 16, height: 12, rgb: vec![0xF0; 16 * 12 * 3] };
    let apng = ctrl87_core::assets::encode::encode_png(&[&f1, &f2, &f3], Some(&[120, 60, 20])).expect("apng");
    let custom = library
        .import_media_bytes(&apng, "Var Delay", ctrl87_core::assets::media::MediaImportOptions::default())
        .expect("import apng");

    let s120 = library.set_slot_speed_percent(&custom.id, Some(120)).expect("set 120%");
    let loaded_120 = library.load_slot(&s120).expect("load 120%");
    assert_eq!(loaded_120.delays_ms, vec![100, 50, 17]);

    let s400 = library.set_slot_speed_percent(&custom.id, Some(400)).expect("set 400%");
    let loaded_400 = library.load_slot(&s400).expect("load 400%");
    assert_eq!(loaded_400.delays_ms, vec![30, 16, 16]);

    // Stock refresh preserves stock slot speed_percent.
    library.set_slot_speed_percent("stock-rain", Some(150)).expect("set stock-rain 150%");
    library.populate_from_stock_bytes(&flash, &registry, None).expect("refresh stock");
    let rain = library.manifest().slots.iter().find(|s| s.id == "stock-rain").expect("stock-rain");
    assert_eq!(rain.speed_percent, Some(150));
}
