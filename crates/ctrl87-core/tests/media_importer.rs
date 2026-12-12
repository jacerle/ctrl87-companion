//! End-to-end tests for custom media importing, 16 × 12 scaling/cropping, frame reduction,
//! AssetLibrary slot management, and Asset Partition budget calculation.

use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use ctrl87_core::asset_library::{AssetLibrary, MEDIA_DIR};
use ctrl87_core::asset_partition::{
    AssetPartition, AssetPartitionError, MAX_SIZE, RGB565_FRAME_LEN, RGB888_FRAME_LEN, SlotEncoding,
};
use ctrl87_core::assets::extractor::SlotOrigin;

use ctrl87_core::assets::display::{decode_rgb565, decode_rgb888};
use ctrl87_core::assets::encode::{RasterImage, encode_gif, encode_png};
use ctrl87_core::assets::media::{DownscaleFilter, MediaFormat, MediaImportOptions, ScaleMode, import_media};
use image::{ImageFormat, Rgba, RgbaImage};

fn encode_rgba_png(img: &RgbaImage) -> Vec<u8> {
    let mut out = Cursor::new(Vec::new());
    img.write_to(&mut out, ImageFormat::Png).expect("encode png");
    out.into_inner()
}

fn encode_rgb_jpeg(width: u32, height: u32, pixel_fn: impl Fn(u32, u32) -> [u8; 3]) -> Vec<u8> {
    let mut img = image::RgbImage::new(width, height);
    for y in 0..height {
        for x in 0..width {
            img.put_pixel(x, y, image::Rgb(pixel_fn(x, y)));
        }
    }
    let mut out = Cursor::new(Vec::new());
    img.write_to(&mut out, ImageFormat::Jpeg).expect("encode jpeg");
    out.into_inner()
}

#[test]
fn static_png_composites_alpha_over_black_and_encodes_rgb565_and_rgb888() {
    // 16x12 RGBA PNG:
    // - (0, 0): fully opaque red
    // - (1, 0): 50% alpha white (128/255 over black -> ~128)
    // - (2, 0): 0% alpha white (transparent -> pure black, never white)
    let mut img = RgbaImage::from_pixel(16, 12, Rgba([0, 0, 0, 0]));
    img.put_pixel(0, 0, Rgba([255, 0, 0, 255]));
    img.put_pixel(1, 0, Rgba([255, 255, 255, 128]));
    img.put_pixel(2, 0, Rgba([255, 255, 255, 0]));
    let png = encode_rgba_png(&img);

    // Default options -> Rgb565.
    let imported_565 = import_media(&png, MediaImportOptions::default()).expect("import png rgb565");
    assert_eq!(imported_565.format, MediaFormat::Png);
    assert_eq!((imported_565.source_width, imported_565.source_height), (16, 12));
    assert_eq!(imported_565.source_frame_count, 1);
    assert_eq!(imported_565.slot.encoding, SlotEncoding::Rgb565);
    assert_eq!(imported_565.slot.frame_count, 1);
    assert_eq!(imported_565.slot.default_delay_ms, 0);
    assert_eq!(imported_565.slot.delays_ms, [] as [u16; 0]);
    assert_eq!(imported_565.slot.frame_data.len(), RGB565_FRAME_LEN);

    let frame_565 = decode_rgb565(&imported_565.slot.frame_data);
    assert_eq!(frame_565.pixels[0][0], [0xF8, 0x00, 0x00]);
    assert!(frame_565.pixels[0][1][0] >= 120 && frame_565.pixels[0][1][0] <= 136);
    assert_eq!(frame_565.pixels[0][2], [0, 0, 0]);

    // Optional Rgb888 encoding.
    let imported_888 =
        import_media(&png, MediaImportOptions { encoding: SlotEncoding::Rgb888, ..MediaImportOptions::default() })
            .expect("import png rgb888");
    assert_eq!(imported_888.slot.encoding, SlotEncoding::Rgb888);
    assert_eq!(imported_888.slot.frame_data.len(), RGB888_FRAME_LEN);
    let frame_888 = decode_rgb888(&imported_888.slot.frame_data);
    assert_eq!(frame_888.pixels[0][0], [255, 0, 0]);
    assert_eq!(frame_888.pixels[0][1], [128, 128, 128]);
    assert_eq!(frame_888.pixels[0][2], [0, 0, 0]);
}

#[test]
fn static_jpeg_supports_fit_letterboxing_and_center_crop() {
    // Wide 64x24 (8:3) image: left 16 px red, center 32 px green, right 16 px blue.
    // - Fit into 16x12 scales to 16x6 centered vertically (rows 0..3 and 9..12 are black letterbox bars).
    // - CenterCrop crops to 32x24 (4:3) centered -> pure green filling all 16x12 pixels.
    let jpeg = encode_rgb_jpeg(64, 24, |x, _| {
        if x < 16 {
            [255, 0, 0]
        } else if x < 48 {
            [0, 255, 0]
        } else {
            [0, 0, 255]
        }
    });

    let fit = import_media(
        &jpeg,
        MediaImportOptions {
            scale_mode: ScaleMode::Fit,
            filter: DownscaleFilter::Nearest,
            encoding: SlotEncoding::Rgb888,
            max_frames: None,
            reactive_speed: false,
        },
    )
    .expect("import jpeg fit");
    assert_eq!(fit.format, MediaFormat::Jpeg);
    assert_eq!(fit.slot.frame_count, 1);
    let fit_frame = decode_rgb888(&fit.slot.frame_data);
    // Top and bottom letterbox rows are pure black.
    assert_eq!(fit_frame.pixels[0][8], [0, 0, 0]);
    assert_eq!(fit_frame.pixels[11][8], [0, 0, 0]);
    // Middle row has red on left, green in center, blue on right.
    assert!(fit_frame.pixels[6][1][0] > 200);
    assert!(fit_frame.pixels[6][8][1] > 200);
    assert!(fit_frame.pixels[6][14][2] > 200);

    let crop = import_media(
        &jpeg,
        MediaImportOptions {
            scale_mode: ScaleMode::CenterCrop,
            filter: DownscaleFilter::Nearest,
            encoding: SlotEncoding::Rgb888,
            max_frames: None,
            reactive_speed: false,
        },
    )
    .expect("import jpeg center crop");
    let crop_frame = decode_rgb888(&crop.slot.frame_data);
    // All corners and center are green (red/blue sides cropped out, no black bars).
    for (r, c) in [(0, 0), (0, 15), (6, 8), (11, 0), (11, 15)] {
        assert!(
            crop_frame.pixels[r][c][1] > 200 && crop_frame.pixels[r][c][0] < 40 && crop_frame.pixels[r][c][2] < 40,
            "expected green at ({r}, {c}), got {:?}",
            crop_frame.pixels[r][c]
        );
    }
}

#[test]
fn nearest_and_smooth_downscale_filters_produce_distinct_results() {
    // 32x24 checkerboard of pure black and pure white.
    let mut img = RgbaImage::new(32, 24);
    for y in 0..24 {
        for x in 0..32 {
            let v = if (x + y) % 2 == 0 { 255 } else { 0 };
            img.put_pixel(x, y, Rgba([v, v, v, 255]));
        }
    }
    let png = encode_rgba_png(&img);

    let nearest = import_media(
        &png,
        MediaImportOptions {
            scale_mode: ScaleMode::Fit,
            filter: DownscaleFilter::Nearest,
            encoding: SlotEncoding::Rgb888,
            max_frames: None,
            reactive_speed: false,
        },
    )
    .expect("nearest");
    let nearest_frame = decode_rgb888(&nearest.slot.frame_data);
    assert!(
        nearest_frame.pixels.iter().flatten().all(|&p| p == [0, 0, 0] || p == [255, 255, 255]),
        "nearest-neighbor must preserve pure black/white pixels"
    );

    let smooth = import_media(
        &png,
        MediaImportOptions {
            scale_mode: ScaleMode::Fit,
            filter: DownscaleFilter::Smooth,
            encoding: SlotEncoding::Rgb888,
            max_frames: None,
            reactive_speed: false,
        },
    )
    .expect("smooth");
    let smooth_frame = decode_rgb888(&smooth.slot.frame_data);
    // Smooth filter averages the 2x2 black+white blocks into intermediate grays.
    assert!(
        smooth_frame.pixels.iter().flatten().any(|&p| p[0] > 40 && p[0] < 215),
        "smooth filter should blend checkerboard into mid-tone gray"
    );
}

#[test]
fn animated_gif_and_apng_decode_and_reduce_frames_preserving_total_duration() {
    // Build a 10-frame animated GIF with distinct solid colors and varying delays (in 10 ms GIF units).
    let source_delays: Vec<u16> = vec![50, 100, 50, 80, 120, 60, 40, 100, 70, 90]; // total = 760 ms
    let rasters: Vec<RasterImage> =
        (0u8..10).map(|i| RasterImage::filled(32, 24, [i * 25, 255 - i * 25, 40])).collect();
    let refs: Vec<&RasterImage> = rasters.iter().collect();

    let gif_bytes = encode_gif(&refs, &source_delays).expect("encode gif");
    let apng_bytes = encode_png(&refs, Some(&source_delays)).expect("encode apng");

    // Full import of GIF preserves all 10 frames and total duration.
    let gif_full = import_media(
        &gif_bytes,
        MediaImportOptions { encoding: SlotEncoding::Rgb888, ..MediaImportOptions::default() },
    )
    .expect("import full gif");
    assert_eq!(gif_full.format, MediaFormat::Gif);
    assert_eq!(gif_full.source_frame_count, 10);
    assert_eq!(gif_full.slot.frame_count, 10);
    assert_eq!(gif_full.slot.delays_ms, source_delays);

    // Full import of APNG preserves all 10 frames and total duration.
    let apng_full = import_media(
        &apng_bytes,
        MediaImportOptions { encoding: SlotEncoding::Rgb888, ..MediaImportOptions::default() },
    )
    .expect("import full apng");
    assert_eq!(apng_full.format, MediaFormat::Apng);
    assert_eq!(apng_full.source_frame_count, 10);
    assert_eq!(apng_full.slot.frame_count, 10);
    assert_eq!(apng_full.slot.delays_ms, source_delays);

    // Frame reduction: 10 -> 3 frames evenly sampled (indices 0, 3, 6) with exact accumulated duration (760 ms).
    // Buckets: [0..3] = 50+100+50 = 200 ms; [3..6] = 80+120+60 = 260 ms; [6..10] = 40+100+70+90 = 300 ms.
    let reduced_gif = import_media(
        &gif_bytes,
        MediaImportOptions { encoding: SlotEncoding::Rgb888, max_frames: Some(3), ..MediaImportOptions::default() },
    )
    .expect("reduce gif");
    assert_eq!(reduced_gif.source_frame_count, 10);
    assert_eq!(reduced_gif.slot.frame_count, 3);
    assert_eq!(reduced_gif.slot.delays_ms, vec![200, 260, 300]);
    let total_reduced: u32 = reduced_gif.slot.delays_ms.iter().map(|&d| u32::from(d)).sum();
    let total_source: u32 = source_delays.iter().map(|&d| u32::from(d)).sum();
    assert_eq!(total_reduced, total_source);

    // Frame reduction on APNG to 1 frame yields a static single-frame slot (default_delay_ms == 0).
    let reduced_to_one =
        import_media(&apng_bytes, MediaImportOptions { max_frames: Some(1), ..MediaImportOptions::default() })
            .expect("reduce apng to 1");
    assert_eq!(reduced_to_one.slot.frame_count, 1);
    assert_eq!(reduced_to_one.slot.default_delay_ms, 0);
    assert_eq!(reduced_to_one.slot.delays_ms, [] as [u16; 0]);

    // Uniform delays collapse into default_delay_ms with empty delays_ms to save bytes.
    let uniform_delays = vec![80u16; 6];
    let uniform_apng = encode_png(&refs[..6], Some(&uniform_delays)).expect("uniform apng");
    let uniform_reduced =
        import_media(&uniform_apng, MediaImportOptions { max_frames: Some(3), ..MediaImportOptions::default() })
            .expect("reduce uniform apng");
    assert_eq!(uniform_reduced.slot.frame_count, 3);
    assert_eq!(uniform_reduced.slot.default_delay_ms, 160);
    assert_eq!(uniform_reduced.slot.delays_ms, [] as [u16; 0]);

    // max_frames == Some(0) is rejected cleanly.
    let err = import_media(&apng_bytes, MediaImportOptions { max_frames: Some(0), ..MediaImportOptions::default() })
        .expect_err("max_frames=0 must fail");
    assert!(err.to_string().contains("max_frames"));
}

struct TempDir(PathBuf);

impl TempDir {
    fn new(prefix: &str) -> Self {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("ctrl87-media-test-{prefix}-{}-{n}", std::process::id()));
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
fn asset_library_imports_reimports_toggles_reorders_and_removes_custom_slots() {
    let tmp = TempDir::new("slot-mgmt");
    let lib_dir = tmp.path().join("library");
    let mut lib = AssetLibrary::init_custom_only(&lib_dir).expect("init library");

    // Import a 6-frame APNG from disk.
    let rasters: Vec<RasterImage> = (0u8..6).map(|i| RasterImage::filled(16, 12, [i * 40, 20, 200])).collect();
    let refs: Vec<&RasterImage> = rasters.iter().collect();
    let apng_bytes = encode_png(&refs, Some(&[50; 6])).expect("encode apng");
    let apng_path = tmp.path().join("Cool Wave!.png");
    std::fs::write(&apng_path, &apng_bytes).expect("write apng");

    let slot_a = lib.import_media_file(&apng_path, None, MediaImportOptions::default()).expect("import apng file");
    assert_eq!(slot_a.origin, SlotOrigin::Custom);
    assert!(slot_a.enabled);
    assert_eq!(slot_a.name, "Cool Wave!");
    assert_eq!(slot_a.frame_count, 6);
    assert_eq!(slot_a.encoding, SlotEncoding::Rgb565);
    let import_meta = slot_a.import.as_ref().expect("custom import metadata stored");
    assert!(import_meta.source_file.starts_with(&format!("{MEDIA_DIR}/")));
    assert!(lib_dir.join(&import_meta.source_file).exists());

    // Import a static PNG from bytes with the same display name -> gets a distinct unique slug ID.
    let png_bytes = encode_rgba_png(&RgbaImage::from_pixel(16, 12, Rgba([0, 255, 0, 255])));
    let slot_b =
        lib.import_media_bytes(&png_bytes, "Cool Wave!", MediaImportOptions::default()).expect("import png bytes");
    assert_ne!(slot_a.id, slot_b.id);

    // Import a 3rd slot (JPEG).
    let jpeg_bytes = encode_rgb_jpeg(32, 24, |_, _| [0, 0, 255]);
    let slot_c =
        lib.import_media_bytes(&jpeg_bytes, "Blue Box", MediaImportOptions::default()).expect("import jpeg bytes");

    // Update slot_a import options: switch to Rgb888 and reduce 6 -> 3 frames from preserved source media.
    let updated_a = lib
        .update_slot_import_options(
            &slot_a.id,
            MediaImportOptions { encoding: SlotEncoding::Rgb888, max_frames: Some(3), ..MediaImportOptions::default() },
        )
        .expect("update import options");
    assert_eq!(updated_a.frame_count, 3);
    assert_eq!(updated_a.encoding, SlotEncoding::Rgb888);
    assert_eq!(updated_a.default_delay_ms, 100);
    assert_eq!(updated_a.import.as_ref().unwrap().options.max_frames, Some(3));

    // Reorder: move slot_c to index 0, then verify reorder_slots.
    lib.move_slot(&slot_c.id, 0).expect("move slot_c to 0");
    let ids: Vec<&str> = lib.manifest().slots.iter().map(|s| s.id.as_str()).collect();
    assert_eq!(ids, vec![slot_c.id.as_str(), slot_a.id.as_str(), slot_b.id.as_str()]);

    lib.reorder_slots(&[slot_b.id.as_str(), slot_c.id.as_str(), slot_a.id.as_str()]).expect("reorder slots");
    let ids: Vec<&str> = lib.manifest().slots.iter().map(|s| s.id.as_str()).collect();
    assert_eq!(ids, vec![slot_b.id.as_str(), slot_c.id.as_str(), slot_a.id.as_str()]);

    // Disable slot_c -> excluded from packed AssetPartition, order of remaining enabled slots preserved.
    lib.set_slot_enabled(&slot_c.id, false).expect("disable slot_c");
    let partition = lib.to_asset_partition().expect("to_asset_partition");
    assert_eq!(partition.display_slots.len(), 2);
    // First enabled is slot_b (1 frame Rgb565), second enabled is slot_a (3 frames Rgb888).
    assert_eq!(partition.display_slots[0].frame_count, 1);
    assert_eq!(partition.display_slots[0].encoding, SlotEncoding::Rgb565);
    assert_eq!(partition.display_slots[1].frame_count, 3);
    assert_eq!(partition.display_slots[1].encoding, SlotEncoding::Rgb888);

    // Re-open from disk -> everything persists cleanly.
    let mut reopened = AssetLibrary::open(&lib_dir).expect("reopen library");
    assert_eq!(reopened.manifest().slots.len(), 3);

    // Remove slot_a -> cleans up both slots/<id>.bin and media/<id>.png.
    let data_path_a = lib_dir.join(&updated_a.data_file);
    let source_path_a = lib_dir.join(&updated_a.import.as_ref().unwrap().source_file);
    assert!(data_path_a.exists());
    assert!(source_path_a.exists());
    reopened.remove_slot(&slot_a.id).expect("remove slot_a");
    assert!(!data_path_a.exists());
    assert!(!source_path_a.exists());
    assert_eq!(reopened.manifest().slots.len(), 2);

    // Pack & parse round-trip still succeeds.
    let packed = reopened.pack_asset_partition().expect("pack after remove");
    let parsed = AssetPartition::parse(&packed).expect("parse packed");
    assert_eq!(parsed.display_slots.len(), 1); // only slot_b is enabled
}

#[test]
fn budget_matches_exact_packed_size_and_rejects_over_budget_library() {
    let tmp = TempDir::new("budget");
    let lib_dir = tmp.path().join("library");
    let mut lib = AssetLibrary::init_custom_only(&lib_dir).expect("init library");

    // Empty library: only 64-byte header.
    let empty_budget = lib.budget();
    assert_eq!(empty_budget.header_bytes, 64);
    assert_eq!(empty_budget.slot_table_header_bytes, 0);
    assert_eq!(empty_budget.total_bytes, 64);
    assert_eq!(empty_budget.max_bytes, MAX_SIZE);
    assert!(empty_budget.fits);
    assert_eq!(lib.pack_asset_partition().expect("pack empty").len(), empty_budget.total_bytes);

    // Import two slots: one 10-frame RGB565 APNG (varying delays) and one 1-frame PNG.
    let rasters_10: Vec<RasterImage> = (0u8..10).map(|i| RasterImage::filled(16, 12, [i * 20, 10, 10])).collect();
    let refs_10: Vec<&RasterImage> = rasters_10.iter().collect();
    let delays_10 = vec![40, 60, 40, 60, 40, 60, 40, 60, 40, 60];
    let apng_10 = encode_png(&refs_10, Some(&delays_10)).expect("encode 10-frame apng");
    let slot_10 = lib.import_media_bytes(&apng_10, "Anim 10", MediaImportOptions::default()).expect("import 10-frame");

    let static_png = encode_rgba_png(&RgbaImage::from_pixel(16, 12, Rgba([255, 255, 0, 255])));
    let slot_static =
        lib.import_media_bytes(&static_png, "Static", MediaImportOptions::default()).expect("import static");

    let b1 = lib.budget();
    assert!(b1.fits);
    assert_eq!(b1.enabled_slot_count, 2);
    assert_eq!(b1.slot_table_header_bytes, 4);
    assert_eq!(b1.slots.len(), 2);
    // Slot 0: 24 B descriptor + 10 * 384 B frames + 10 * 2 B delays = 3884 B.
    assert_eq!(b1.slots[0].id, slot_10.id);
    assert_eq!(b1.slots[0].frame_count, 10);
    assert_eq!(b1.slots[0].packed_bytes, 24 + 10 * RGB565_FRAME_LEN + 10 * 2);
    // Slot 1: 24 B descriptor + 1 * 384 B frame = 408 B.
    assert_eq!(b1.slots[1].id, slot_static.id);
    assert_eq!(b1.slots[1].frame_count, 1);
    assert_eq!(b1.slots[1].packed_bytes, 24 + RGB565_FRAME_LEN);
    assert_eq!(lib.pack_asset_partition().expect("pack 2 slots").len(), b1.total_bytes);

    // Disabling slot_10 drops it from total_bytes while keeping it listed in budget().slots.
    lib.set_slot_enabled(&slot_10.id, false).expect("disable slot_10");
    let b2 = lib.budget();
    assert_eq!(b2.enabled_slot_count, 1);
    assert!(!b2.slots[0].enabled);
    assert_eq!(b2.total_bytes, 64 + 4 + b2.slots[1].packed_bytes);
    assert_eq!(lib.pack_asset_partition().expect("pack 1 slot").len(), b2.total_bytes);

    // Push library over 468 KiB (479,232 bytes): 840 frames of RGB888 = 483,840 bytes > 479,232 bytes.
    let one_frame = RasterImage::filled(16, 12, [10, 20, 30]);
    let refs_840: Vec<&RasterImage> = vec![&one_frame; 840];
    let delays_840 = vec![50u16; 840];
    let huge_apng = encode_png(&refs_840, Some(&delays_840)).expect("encode 840-frame apng");
    let huge_slot = lib
        .import_media_bytes(
            &huge_apng,
            "Huge",
            MediaImportOptions { encoding: SlotEncoding::Rgb888, ..MediaImportOptions::default() },
        )
        .expect("import huge apng");

    let over = lib.budget();
    assert!(!over.fits);
    assert!(over.total_bytes > MAX_SIZE);

    let err = lib.pack_asset_partition().expect_err("over-budget pack must fail");
    match err {
        ctrl87_core::Error::AssetPartition(AssetPartitionError::TooLarge { len, max }) => {
            assert_eq!(len, over.total_bytes);
            assert_eq!(max, MAX_SIZE);
        }
        other => panic!("expected AssetPartitionError::TooLarge, got {other:?}"),
    }

    // Reducing max_frames on the huge slot brings the library cleanly under budget and packs!
    lib.update_slot_import_options(
        &huge_slot.id,
        MediaImportOptions { encoding: SlotEncoding::Rgb565, max_frames: Some(60), ..MediaImportOptions::default() },
    )
    .expect("reduce huge slot");
    let after = lib.budget();
    assert!(after.fits);
    assert_eq!(lib.pack_asset_partition().expect("pack after reduction").len(), after.total_bytes);
}

#[test]
fn portrait_geometry_and_slot_management_error_paths() {
    // Tall 12x48 portrait PNG: top 16 px red, middle 16 px green, bottom 16 px blue.
    // - Fit scales to 3x12 centered horizontally -> black pillarbox columns at x=0 and x=15.
    // - CenterCrop crops to 12x9 centered vertically (all green) -> fills all 16x12 pixels with green.
    let mut img = RgbaImage::new(12, 48);
    for y in 0..48 {
        let c = if y < 16 {
            Rgba([255, 0, 0, 255])
        } else if y < 32 {
            Rgba([0, 255, 0, 255])
        } else {
            Rgba([0, 0, 255, 255])
        };
        for x in 0..12 {
            img.put_pixel(x, y, c);
        }
    }
    let png = encode_rgba_png(&img);

    let fit = import_media(
        &png,
        MediaImportOptions {
            scale_mode: ScaleMode::Fit,
            filter: DownscaleFilter::Nearest,
            encoding: SlotEncoding::Rgb888,
            max_frames: None,
            reactive_speed: false,
        },
    )
    .expect("portrait fit");
    let fit_frame = decode_rgb888(&fit.slot.frame_data);
    assert_eq!(fit_frame.pixels[6][0], [0, 0, 0]);
    assert_eq!(fit_frame.pixels[6][15], [0, 0, 0]);
    assert_eq!(fit_frame.pixels[6][8], [0, 255, 0]);

    let crop = import_media(
        &png,
        MediaImportOptions {
            scale_mode: ScaleMode::CenterCrop,
            filter: DownscaleFilter::Nearest,
            encoding: SlotEncoding::Rgb888,
            max_frames: None,
            reactive_speed: false,
        },
    )
    .expect("portrait crop");
    let crop_frame = decode_rgb888(&crop.slot.frame_data);
    assert!(crop_frame.pixels.iter().flatten().all(|&p| p == [0, 255, 0]));

    // Slot management error paths.
    let tmp = TempDir::new("errors");
    let mut lib = AssetLibrary::init_custom_only(&tmp.path().join("lib")).expect("init");
    let s1 = lib.import_media_bytes(&png, "One", MediaImportOptions::default()).expect("import 1");
    let s2 = lib.import_media_bytes(&png, "Two", MediaImportOptions::default()).expect("import 2");

    assert!(lib.set_slot_enabled("missing", false).is_err());
    assert!(lib.remove_slot("missing").is_err());
    assert!(lib.move_slot(&s1.id, 2).is_err());
    assert!(lib.reorder_slots(&[s1.id.as_str(), s1.id.as_str()]).is_err());
    assert!(lib.reorder_slots(&[s1.id.as_str()]).is_err());
    assert!(lib.update_slot_import_options("missing", MediaImportOptions::default()).is_err());
    assert_eq!(lib.manifest().slots.len(), 2);
    assert_eq!(lib.manifest().slots[1].id, s2.id);
    assert!(lib.set_slot_reactive_speed(&s1.id, true).is_err(), "static slots reject reactive speed");
}

#[test]
fn reactive_speed_flag_applies_to_animations_only_and_persists_in_library() {
    use ctrl87_core::asset_partition::FLAG_REACTIVE_SPEED;

    let mut static_img = RgbaImage::new(16, 12);
    static_img.put_pixel(0, 0, Rgba([255, 0, 0, 255]));
    let static_png = encode_rgba_png(&static_img);

    let imported_static = import_media(&static_png, MediaImportOptions { reactive_speed: true, ..Default::default() })
        .expect("import static with reactive_speed");
    assert_eq!(imported_static.slot.flags & FLAG_REACTIVE_SPEED, 0, "static images must not set FLAG_REACTIVE_SPEED");

    let f1 = RasterImage::filled(16, 12, [255, 0, 0]);
    let f2 = RasterImage::filled(16, 12, [180, 0, 0]);
    let anim_gif = encode_gif(&[&f1, &f2], &[140, 140]).expect("encode gif");

    let imported_anim = import_media(&anim_gif, MediaImportOptions { reactive_speed: true, ..Default::default() })
        .expect("import anim with reactive_speed");
    assert_eq!(imported_anim.slot.flags & FLAG_REACTIVE_SPEED, FLAG_REACTIVE_SPEED);

    let tmp = TempDir::new("reactive-speed");
    let mut lib = AssetLibrary::init_custom_only(&tmp.path().join("lib")).expect("init");
    let slot = lib.import_media_bytes(&anim_gif, "Blood Drops", MediaImportOptions::default()).expect("import");
    assert!(!slot.is_reactive_speed());
    assert!(slot.is_animated());

    let updated = lib.set_slot_reactive_speed(&slot.id, true).expect("enable reactive speed");
    assert!(updated.is_reactive_speed());
    assert!(updated.import.as_ref().expect("import meta").options.reactive_speed);

    let reopened = AssetLibrary::open(lib.dir()).expect("reopen");
    assert!(reopened.manifest().slots[0].is_reactive_speed());

    let disabled = lib.set_slot_reactive_speed(&slot.id, false).expect("disable reactive speed");
    assert!(!disabled.is_reactive_speed());
    assert!(!disabled.import.as_ref().expect("import meta").options.reactive_speed);
}

#[test]
fn color_override_is_non_destructive_and_resets_losslessly() {
    use ctrl87_core::assets::recolor::{ColorOverride, RecolorMode};

    let f1 = RasterImage::filled(16, 12, [220, 20, 20]);
    let f2 = RasterImage::filled(16, 12, [140, 10, 10]);
    let anim_gif = encode_gif(&[&f1, &f2], &[140, 140]).expect("encode gif");

    let tmp = TempDir::new("color-override");
    let mut lib = AssetLibrary::init_custom_only(&tmp.path().join("lib")).expect("init");
    let slot = lib
        .import_media_bytes(
            &anim_gif,
            "Blood Drops",
            MediaImportOptions { encoding: SlotEncoding::Rgb888, ..Default::default() },
        )
        .expect("import");

    let original_loaded = lib.load_slot(&slot).expect("load original");
    let cyan_override = ColorOverride { target_rgb: [0, 220, 230], mode: RecolorMode::HueShift };
    let updated = lib.set_slot_color_override(&slot.id, Some(cyan_override)).expect("set override");
    assert_eq!(updated.color_override, Some(cyan_override));

    let recolored_loaded = lib.load_slot(&updated).expect("load recolored");
    assert_ne!(recolored_loaded.frame_data, original_loaded.frame_data);
    let px = decode_rgb888(&recolored_loaded.frame_data[..576]).pixels[0][0];
    assert!(px[1] > 150 && px[2] > 150 && px[0] < 60, "expected cyan pixel, got {px:?}");

    // Persists across reopen and resets losslessly to exact original bytes.
    let mut reopened = AssetLibrary::open(lib.dir()).expect("reopen");
    assert_eq!(reopened.manifest().slots[0].color_override, Some(cyan_override));
    let reset = reopened.set_slot_color_override(&slot.id, None).expect("reset override");
    assert_eq!(reset.color_override, None);
    let restored = reopened.load_slot(&reset).expect("load restored");
    assert_eq!(restored.frame_data, original_loaded.frame_data);
}
