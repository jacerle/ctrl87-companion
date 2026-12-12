//! Non-destructive base-colour recolouring and Material-style wallpaper accent extraction for `16 × 12` RGB slots.

use std::f32::consts::TAU;
use std::path::Path;

use image::imageops::FilterType;
use serde::{Deserialize, Serialize};

use crate::asset_partition::SlotEncoding;
use crate::{Error, Result};

/// Strategy used to remap a **Display Slot**'s colours toward a target base colour.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecolorMode {
    /// Rotates every pixel's hue so the animation's dominant hue aligns with `target_rgb`,
    /// preserving multi-colour harmony, saturation, luminance, and pure `#000000` LED-off pixels.
    #[default]
    HueShift,
    /// Remaps all non-black pixels to `target_rgb`'s hue while preserving luminance and bright highlights —
    /// ideal for single-hue effects or applying a uniform colour theme.
    Tint,
}

/// Non-destructive colour override applied when loading/packing a `Rgb565` or `Rgb888` **Display Slot**.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ColorOverride {
    /// Target base colour as `[R, G, B]`.
    pub target_rgb: [u8; 3],
    /// Recolouring strategy (`HueShift` or `Tint`).
    #[serde(default)]
    pub mode: RecolorMode,
}

impl ColorOverride {
    /// Formats `target_rgb` as an uppercase `#RRGGBB` hex string.
    #[must_use]
    pub fn hex(self) -> String {
        format!("#{:02X}{:02X}{:02X}", self.target_rgb[0], self.target_rgb[1], self.target_rgb[2])
    }
}

/// Recolours raw packed frame bytes for `encoding` according to `cfg`.
///
/// `Mono` frames are returned unchanged because monochrome slots are tinted live by the keyboard firmware.
#[must_use]
pub fn recolor_slot_frame_data(encoding: SlotEncoding, raw: &[u8], cfg: ColorOverride) -> Vec<u8> {
    match encoding {
        SlotEncoding::Mono => raw.to_vec(),
        SlotEncoding::Rgb888 => recolor_rgb888(raw, cfg),
        SlotEncoding::Rgb565 => recolor_rgb565(raw, cfg),
    }
}

/// Estimates the dominant chromatic base colour `[R, G, B]` of a slot's raw pixel frames (if any chromatic pixels exist).
#[must_use]
pub fn dominant_color_of_slot_data(encoding: SlotEncoding, raw: &[u8]) -> Option<[u8; 3]> {
    let pixels: Vec<[u8; 3]> = match encoding {
        SlotEncoding::Mono => return None,
        SlotEncoding::Rgb888 => raw.as_chunks::<3>().0.to_vec(),
        SlotEncoding::Rgb565 => {
            raw.as_chunks::<2>().0.iter().map(|&b| rgb565_to_rgb888(u16::from_le_bytes(b))).collect()
        }
    };
    let (hue, sat, light) = dominant_hsl(&pixels)?;
    Some(hsl_to_rgb(hue, sat.clamp(0.45, 1.0), light.clamp(0.35, 0.60)))
}

/// Extracts a vibrant Material-style accent colour `[R, G, B]` from a wallpaper image file (`PNG`, `JPEG`, `GIF`).
pub fn extract_wallpaper_accent_file(path: &Path) -> Result<[u8; 3]> {
    let bytes =
        std::fs::read(path).map_err(|source| Error::Io { context: format!("reading {}", path.display()), source })?;
    extract_wallpaper_accent(&bytes)
}

/// Extracts a vibrant Material-style accent colour `[R, G, B]` from encoded wallpaper bytes (`PNG`, `JPEG`, `GIF`).
pub fn extract_wallpaper_accent(bytes: &[u8]) -> Result<[u8; 3]> {
    let palette = extract_wallpaper_palette(bytes, 1)?;
    palette.into_iter().next().ok_or_else(|| Error::Asset("wallpaper image contains no pixels".into()))
}

/// Extracts up to `max_colors` well-separated vibrant accent colours from a wallpaper image.
///
/// Mirrors the core scoring approach of Material Color Utilities: downscales the image, groups chromatic pixels into
/// 10° hue buckets, filters out near-neutral/near-black/near-white noise, and scores buckets by a blend of
/// population share and chroma so prominent, vivid wallpaper hues win over dull backgrounds.
pub fn extract_wallpaper_palette(bytes: &[u8], max_colors: usize) -> Result<Vec<[u8; 3]>> {
    const BUCKETS: usize = 36;
    const MIN_CHROMA: f32 = 0.14;
    const MIN_LIGHT: f32 = 0.12;
    const MAX_LIGHT: f32 = 0.88;

    if max_colors == 0 {
        return Ok(Vec::new());
    }
    let img = image::load_from_memory(bytes)
        .map_err(|e| Error::Asset(format!("decoding wallpaper image (supported: PNG, JPEG, GIF): {e}")))?;
    let thumb = img.resize(128, 128, FilterType::Triangle).to_rgb8();
    let total_pixels = usize::try_from(thumb.width()).unwrap_or(0) * usize::try_from(thumb.height()).unwrap_or(0);
    if total_pixels == 0 {
        return Err(Error::Asset("wallpaper image has zero width or height".into()));
    }

    let mut bucket_weight = [0.0f32; BUCKETS];
    let mut bucket_count = [0u32; BUCKETS];
    let mut bucket_r = [0.0f64; BUCKETS];
    let mut bucket_g = [0.0f64; BUCKETS];
    let mut bucket_b = [0.0f64; BUCKETS];
    let mut chromatic_total = 0u32;

    let mut fallback_r = 0.0f64;
    let mut fallback_g = 0.0f64;
    let mut fallback_b = 0.0f64;

    for px in thumb.pixels() {
        let rgb = px.0;
        fallback_r += f64::from(rgb[0]);
        fallback_g += f64::from(rgb[1]);
        fallback_b += f64::from(rgb[2]);

        let (h, s, l) = rgb_to_hsl(rgb);
        let chroma = s * (1.0 - (2.0 * l - 1.0).abs());
        if chroma < MIN_CHROMA || !(MIN_LIGHT..=MAX_LIGHT).contains(&l) {
            continue;
        }
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let idx = ((h / 10.0).floor() as usize) % BUCKETS;
        let w = chroma * chroma;
        bucket_weight[idx] += w;
        bucket_count[idx] += 1;
        bucket_r[idx] += f64::from(rgb[0]) * f64::from(w);
        bucket_g[idx] += f64::from(rgb[1]) * f64::from(w);
        bucket_b[idx] += f64::from(rgb[2]) * f64::from(w);
        chromatic_total += 1;
    }

    if chromatic_total == 0 {
        // Pure grayscale wallpaper: return its average tone.
        #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let avg = [
            (fallback_r / total_pixels as f64).round().clamp(0.0, 255.0) as u8,
            (fallback_g / total_pixels as f64).round().clamp(0.0, 255.0) as u8,
            (fallback_b / total_pixels as f64).round().clamp(0.0, 255.0) as u8,
        ];
        return Ok(vec![avg]);
    }

    // Score each hue bucket using smoothed neighbor population (30° window, like Material Score) + chroma vibrancy.
    #[allow(clippy::cast_precision_loss)]
    let denom = chromatic_total as f32;
    let mut scored: Vec<(usize, f32)> = Vec::with_capacity(BUCKETS);
    for i in 0..BUCKETS {
        if bucket_count[i] == 0 {
            continue;
        }
        let prev = (i + BUCKETS - 1) % BUCKETS;
        let next = (i + 1) % BUCKETS;
        #[allow(clippy::cast_precision_loss)]
        let prop = (bucket_count[prev] + bucket_count[i] + bucket_count[next]) as f32 / denom;
        #[allow(clippy::cast_precision_loss)]
        let avg_chroma_sq = bucket_weight[i] / bucket_count[i] as f32;
        // Blend population prominence (70%) and vibrancy (30%).
        let score = prop * 0.70 + avg_chroma_sq.sqrt() * 0.30;
        scored.push((i, score));
    }
    scored.sort_by(|a, b| b.1.total_cmp(&a.1));

    let mut chosen_buckets: Vec<usize> = Vec::with_capacity(max_colors);
    for (idx, _) in scored {
        let too_close = chosen_buckets.iter().any(|&other| {
            let diff = idx.abs_diff(other);
            diff.min(BUCKETS - diff) < 3 // >= 30 degrees apart
        });
        if too_close {
            continue;
        }
        chosen_buckets.push(idx);
        if chosen_buckets.len() >= max_colors {
            break;
        }
    }

    let mut out = Vec::with_capacity(chosen_buckets.len());
    for idx in chosen_buckets {
        let w = f64::from(bucket_weight[idx]).max(1e-6);
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let raw_rgb = [
            (bucket_r[idx] / w).round().clamp(0.0, 255.0) as u8,
            (bucket_g[idx] / w).round().clamp(0.0, 255.0) as u8,
            (bucket_b[idx] / w).round().clamp(0.0, 255.0) as u8,
        ];
        // Normalize lightness/saturation slightly so extracted accents look vivid on an LED matrix.
        let (h, s, l) = rgb_to_hsl(raw_rgb);
        out.push(hsl_to_rgb(h, s.clamp(0.55, 1.0), l.clamp(0.40, 0.62)));
    }

    Ok(out)
}

fn recolor_rgb888(raw: &[u8], cfg: ColorOverride) -> Vec<u8> {
    let pixels = raw.as_chunks::<3>().0;
    let base_hue = dominant_hsl(pixels).map_or(0.0, |(h, _, _)| h);
    let target_hsl = rgb_to_hsl(cfg.target_rgb);

    let mut out = Vec::with_capacity(raw.len());
    for &px in pixels {
        let mapped = recolor_pixel(px, base_hue, target_hsl, cfg.mode);
        out.extend_from_slice(&mapped);
    }
    out
}

fn recolor_rgb565(raw: &[u8], cfg: ColorOverride) -> Vec<u8> {
    let pixels: Vec<[u8; 3]> =
        raw.as_chunks::<2>().0.iter().map(|&b| rgb565_to_rgb888(u16::from_le_bytes(b))).collect();
    let base_hue = dominant_hsl(&pixels).map_or(0.0, |(h, _, _)| h);
    let target_hsl = rgb_to_hsl(cfg.target_rgb);

    let mut out = Vec::with_capacity(raw.len());
    for px in pixels {
        let mapped = recolor_pixel(px, base_hue, target_hsl, cfg.mode);
        out.extend_from_slice(&rgb888_to_rgb565(mapped).to_le_bytes());
    }
    out
}

fn recolor_pixel(px: [u8; 3], base_hue: f32, target_hsl: (f32, f32, f32), mode: RecolorMode) -> [u8; 3] {
    if px == [0, 0, 0] {
        return [0, 0, 0];
    }
    let (h, s, l) = rgb_to_hsl(px);
    let (th, ts, _) = target_hsl;

    match mode {
        RecolorMode::HueShift => {
            if ts < 0.08 {
                // Target is achromatic (white/gray): desaturate while preserving brightness.
                hsl_to_rgb(h, s * ts, l)
            } else {
                let shifted_h = (h + (th - base_hue)).rem_euclid(360.0);
                hsl_to_rgb(shifted_h, s, l)
            }
        }
        RecolorMode::Tint => {
            // Preserve glossy highlights (high lightness) while tinting midtones/shadows cleanly.
            let new_s = if ts < 0.08 { 0.0 } else { (s * 0.35 + ts * 0.65).clamp(0.0, 1.0) };
            hsl_to_rgb(th, new_s, l)
        }
    }
}

/// Computes circular chroma-weighted mean `(hue_deg, avg_sat, avg_light)` of a slice of RGB pixels.
fn dominant_hsl(pixels: &[[u8; 3]]) -> Option<(f32, f32, f32)> {
    let mut sin_sum = 0.0f32;
    let mut cos_sum = 0.0f32;
    let mut sat_sum = 0.0f32;
    let mut light_sum = 0.0f32;
    let mut weight_sum = 0.0f32;

    for &px in pixels {
        if px == [0, 0, 0] {
            continue;
        }
        let (h, s, l) = rgb_to_hsl(px);
        let chroma = s * (1.0 - (2.0 * l - 1.0).abs());
        if chroma < 0.05 {
            continue;
        }
        let rad = h * (TAU / 360.0);
        sin_sum += rad.sin() * chroma;
        cos_sum += rad.cos() * chroma;
        sat_sum += s * chroma;
        light_sum += l * chroma;
        weight_sum += chroma;
    }

    if weight_sum <= 1e-5 {
        return None;
    }
    let hue = sin_sum.atan2(cos_sum).to_degrees().rem_euclid(360.0);
    Some((hue, sat_sum / weight_sum, light_sum / weight_sum))
}

/// Converts `[R, G, B]` (`0..=255`) to `(H in 0..360, S in 0..=1, L in 0..=1)`.
#[must_use]
pub fn rgb_to_hsl([red, green, blue]: [u8; 3]) -> (f32, f32, f32) {
    let rf = f32::from(red) / 255.0;
    let gf = f32::from(green) / 255.0;
    let bf = f32::from(blue) / 255.0;

    let max = rf.max(gf).max(bf);
    let min = rf.min(gf).min(bf);
    let delta = max - min;
    let light = f32::midpoint(max, min);

    if delta <= 1e-6 {
        return (0.0, 0.0, light);
    }

    let sat = delta / (1.0 - (2.0 * light - 1.0).abs()).max(1e-6);
    let h_raw = if (max - rf).abs() <= 1e-6 {
        ((gf - bf) / delta).rem_euclid(6.0)
    } else if (max - gf).abs() <= 1e-6 {
        (bf - rf) / delta + 2.0
    } else {
        (rf - gf) / delta + 4.0
    };
    let hue = (h_raw * 60.0).rem_euclid(360.0);
    (hue, sat.clamp(0.0, 1.0), light.clamp(0.0, 1.0))
}

/// Converts `(H in 0..360, S in 0..=1, L in 0..=1)` to `[R, G, B]` (`0..=255`).
#[must_use]
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
pub fn hsl_to_rgb(hue: f32, sat: f32, light: f32) -> [u8; 3] {
    let hue = hue.rem_euclid(360.0);
    let sat = sat.clamp(0.0, 1.0);
    let light = light.clamp(0.0, 1.0);

    let chroma = (1.0 - (2.0 * light - 1.0).abs()) * sat;
    let mid = chroma * (1.0 - ((hue / 60.0) % 2.0 - 1.0).abs());
    let base = light - chroma / 2.0;

    let (r1, g1, b1) = match hue {
        h if h < 60.0 => (chroma, mid, 0.0),
        h if h < 120.0 => (mid, chroma, 0.0),
        h if h < 180.0 => (0.0, chroma, mid),
        h if h < 240.0 => (0.0, mid, chroma),
        h if h < 300.0 => (mid, 0.0, chroma),
        _ => (chroma, 0.0, mid),
    };

    [
        ((r1 + base) * 255.0).round().clamp(0.0, 255.0) as u8,
        ((g1 + base) * 255.0).round().clamp(0.0, 255.0) as u8,
        ((b1 + base) * 255.0).round().clamp(0.0, 255.0) as u8,
    ]
}

fn rgb565_to_rgb888(v: u16) -> [u8; 3] {
    let r = (((v >> 11) & 0x1F) as u8) << 3;
    let g = (((v >> 5) & 0x3F) as u8) << 2;
    let b = ((v & 0x1F) as u8) << 3;
    [r | (r >> 5), g | (g >> 6), b | (b >> 5)]
}

fn rgb888_to_rgb565([r, g, b]: [u8; 3]) -> u16 {
    (u16::from(r >> 3) << 11) | (u16::from(g >> 2) << 5) | u16::from(b >> 3)
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use image::{ImageFormat, Rgb, RgbImage};

    use super::*;

    #[test]
    fn hsl_round_trip_preserves_primary_and_midtone_colours() {
        for rgb in [[255, 0, 0], [0, 255, 0], [0, 0, 255], [220, 40, 120], [40, 180, 210], [0, 0, 0], [255, 255, 255]] {
            let (h, s, l) = rgb_to_hsl(rgb);
            let back = hsl_to_rgb(h, s, l);
            for i in 0..3 {
                assert!(rgb[i].abs_diff(back[i]) <= 1, "mismatch for {rgb:?}: got {back:?}");
            }
        }
    }

    #[test]
    fn hue_shift_turns_crimson_drops_into_cyan_while_keeping_black_off() {
        // 3 pixels: pure black, deep crimson, bright crimson
        let raw = [0u8, 0, 0, 140, 10, 10, 240, 30, 30];
        let recolored = recolor_slot_frame_data(
            SlotEncoding::Rgb888,
            &raw,
            ColorOverride { target_rgb: [0, 210, 230], mode: RecolorMode::HueShift },
        );
        assert_eq!(&recolored[0..3], &[0, 0, 0], "pure black LED-off pixels must stay pure black");
        // Both crimson pixels should now be strongly cyan (low red, high green+blue) and keep relative brightness.
        assert!(recolored[3] < 40 && recolored[4] > 100 && recolored[5] > 100, "got {:?}", &recolored[3..6]);
        assert!(recolored[6] < 50 && recolored[7] > 200 && recolored[8] > 200, "got {:?}", &recolored[6..9]);
        assert!(recolored[7] > recolored[4], "bright pixel should remain brighter than dark trail pixel");
    }

    #[test]
    fn rgb565_recolor_preserves_frame_length_and_black_pixels() {
        let black = rgb888_to_rgb565([0, 0, 0]).to_le_bytes();
        let red = rgb888_to_rgb565([240, 16, 16]).to_le_bytes();
        let raw = [black[0], black[1], red[0], red[1]];
        let recolored = recolor_slot_frame_data(
            SlotEncoding::Rgb565,
            &raw,
            ColorOverride { target_rgb: [40, 220, 60], mode: RecolorMode::Tint },
        );
        assert_eq!(recolored.len(), raw.len());
        assert_eq!(&recolored[0..2], &black);
        let green_px = rgb565_to_rgb888(u16::from_le_bytes([recolored[2], recolored[3]]));
        assert!(green_px[1] > 180 && green_px[0] < 90, "expected green, got {green_px:?}");
    }

    #[test]
    fn wallpaper_extractor_picks_vibrant_accent_over_dark_gray_background() {
        let mut img = RgbImage::from_pixel(64, 64, Rgb([24, 24, 28]));
        for y in 16..48 {
            for x in 16..48 {
                img.put_pixel(x, y, Rgb([30, 140, 240]));
            }
        }
        let mut buf = Cursor::new(Vec::new());
        img.write_to(&mut buf, ImageFormat::Png).expect("encode wallpaper png");

        let accent = extract_wallpaper_accent(buf.get_ref()).expect("extract accent");
        assert!(accent[2] > 180 && accent[0] < 100, "expected vibrant blue accent, got {accent:?}");
    }
}
