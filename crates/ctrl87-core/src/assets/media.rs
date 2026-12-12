//! Custom media importer (`PNG`, `GIF`, `APNG`, `JPEG`) for `16 × 12` **Display Slots**.
//!
//! Decodes arbitrary-resolution images and animations, composites transparency over black (`#000000`),
//! scales/crops every frame to `16 × 12`, optionally reduces frame count while preserving animation duration,
//! and encodes frames into [`SlotEncoding::Rgb565`] (default), [`SlotEncoding::Rgb888`], or [`SlotEncoding::Mono`].

use std::cmp::Ordering;
use std::io::Cursor;
use std::path::Path;

use image::codecs::gif::GifDecoder;
use image::codecs::png::PngDecoder;
use image::imageops::{self, FilterType};
use image::{AnimationDecoder, DynamicImage, ImageFormat, Rgb, RgbImage, RgbaImage};
use serde::{Deserialize, Serialize};

use crate::asset_partition::{DisplaySlot, FLAG_REACTIVE_SPEED, SlotEncoding};
use crate::assets::display::{COLS, ROWS};
use crate::{Error, Result};

/// Target display width in pixels.
const TARGET_W: u32 = 16;
/// Target display height in pixels.
const TARGET_H: u32 = 12;
const _: () = assert!(TARGET_W as usize == COLS && TARGET_H as usize == ROWS);
/// Fallback frame delay in milliseconds when an animated GIF/APNG frame specifies 0 ms.
pub const DEFAULT_ANIMATION_DELAY_MS: u16 = 100;

/// How non-4:3 source media is mapped onto the `16 × 12` display.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScaleMode {
    /// Preserve aspect ratio and center on a black (`#000000`) `16 × 12` canvas (letterboxed/pillarboxed).
    #[default]
    Fit,
    /// Crop centered overflow to a `4:3` aspect ratio and fill all `16 × 12` pixels.
    CenterCrop,
}

/// Resampling filter used when scaling frames to `16 × 12`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DownscaleFilter {
    /// Nearest-neighbor sampling (preserves crisp pixel art).
    Nearest,
    /// Smooth bilinear/tent resampling (blends high-resolution photos and animations cleanly).
    #[default]
    Smooth,
}

/// Detected source media format.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MediaFormat {
    /// Static PNG image.
    Png,
    /// Animated PNG (APNG).
    Apng,
    /// Static or animated GIF.
    Gif,
    /// Static JPEG image.
    Jpeg,
}

impl MediaFormat {
    /// Canonical lowercase filename extension for persisting the original source file.
    #[must_use]
    pub const fn extension(self) -> &'static str {
        match self {
            Self::Png | Self::Apng => "png",
            Self::Gif => "gif",
            Self::Jpeg => "jpg",
        }
    }
}

const fn default_encoding() -> SlotEncoding {
    SlotEncoding::Rgb565
}

/// Configurable options for importing custom media into a `16 × 12` **Display Slot**.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaImportOptions {
    /// Geometry mapping onto `16 × 12` (`Fit` or `CenterCrop`).
    #[serde(default)]
    pub scale_mode: ScaleMode,
    /// Downscale resampling filter (`Nearest` or `Smooth`).
    #[serde(default)]
    pub filter: DownscaleFilter,
    /// Target pixel encoding (`Rgb565` by default).
    #[serde(default = "default_encoding")]
    pub encoding: SlotEncoding,
    /// Optional maximum number of frames to keep via even sampling (`None` = keep all frames).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_frames: Option<u16>,
    /// Enable typing-reactive speedup (`FLAG_REACTIVE_SPEED`, animations only).
    #[serde(default)]
    pub reactive_speed: bool,
}

impl Default for MediaImportOptions {
    fn default() -> Self {
        Self {
            scale_mode: ScaleMode::Fit,
            filter: DownscaleFilter::Smooth,
            encoding: SlotEncoding::Rgb565,
            max_frames: None,
            reactive_speed: false,
        }
    }
}

/// Result of importing custom media into an encoded [`DisplaySlot`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportedMedia {
    /// Detected source media container format.
    pub format: MediaFormat,
    /// Original source width in pixels.
    pub source_width: u32,
    /// Original source height in pixels.
    pub source_height: u32,
    /// Total number of frames decoded from the source before any frame-count reduction.
    pub source_frame_count: usize,
    /// Encoded `16 × 12` **Display Slot** ready for an **Asset Library** or **Asset Partition**.
    pub slot: DisplaySlot,
}

struct DecodedFrame {
    rgba: RgbaImage,
    delay_ms: u16,
}

/// Decodes custom media from `path`, scales/crops to `16 × 12`, and encodes a [`DisplaySlot`].
pub fn import_media_file(path: &Path, options: MediaImportOptions) -> Result<ImportedMedia> {
    let bytes =
        std::fs::read(path).map_err(|source| Error::Io { context: format!("reading {}", path.display()), source })?;
    import_media(&bytes, options)
}

/// Decodes custom media (`PNG`, `GIF`, `APNG`, `JPEG`) from `bytes`, scales/crops every frame to `16 × 12`,
/// optionally reduces frame count while preserving timing, and encodes a [`DisplaySlot`].
pub fn import_media(bytes: &[u8], options: MediaImportOptions) -> Result<ImportedMedia> {
    if options.max_frames == Some(0) {
        return Err(Error::Asset("max_frames must be at least 1".into()));
    }

    let (format, mut frames) = decode_media(bytes)?;
    if frames.is_empty() {
        return Err(Error::Asset("media contains zero frames".into()));
    }

    let (source_width, source_height) = frames[0].rgba.dimensions();
    if source_width == 0 || source_height == 0 {
        return Err(Error::Asset("media has zero width or height".into()));
    }
    let source_frame_count = frames.len();

    if let Some(target) = options.max_frames
        && frames.len() > usize::from(target)
    {
        frames = reduce_frames(frames, usize::from(target));
    }

    let frame_count = u16::try_from(frames.len())
        .map_err(|_| Error::Asset(format!("media has {} frames (maximum {})", frames.len(), u16::MAX)))?;

    let mut frame_data = Vec::with_capacity(frames.len() * options.encoding.frame_bytes());
    let mut delays = Vec::with_capacity(frames.len());
    for frame in &frames {
        let rgb = composite_over_black(&frame.rgba);
        let scaled = scale_to_display(&rgb, options.scale_mode, options.filter);
        encode_frame(&scaled, options.encoding, &mut frame_data);
        delays.push(frame.delay_ms);
    }

    let (default_delay_ms, delays_ms) = if frame_count == 1 {
        (0, Vec::new())
    } else {
        for d in &mut delays {
            if *d == 0 {
                *d = DEFAULT_ANIMATION_DELAY_MS;
            }
        }
        let first = delays[0];
        if delays.iter().all(|&d| d == first) { (first, Vec::new()) } else { (first, delays) }
    };

    let flags = if options.reactive_speed && frame_count > 1 { FLAG_REACTIVE_SPEED } else { 0 };
    let slot = DisplaySlot {
        encoding: options.encoding,
        flags,
        frame_count,
        default_delay_ms,
        frame_data,
        frame_order: Vec::new(),
        delays_ms,
    };
    slot.validate(0)?;

    Ok(ImportedMedia { format, source_width, source_height, source_frame_count, slot })
}

fn decode_media(bytes: &[u8]) -> Result<(MediaFormat, Vec<DecodedFrame>)> {
    let format = image::guess_format(bytes)
        .map_err(|e| Error::Asset(format!("unsupported or unrecognized media format: {e}")))?;

    match format {
        ImageFormat::Png => decode_png_or_apng(bytes),
        ImageFormat::Gif => decode_gif(bytes),
        ImageFormat::Jpeg => decode_static(bytes, ImageFormat::Jpeg, MediaFormat::Jpeg),
        other => Err(Error::Asset(format!("unsupported media format {other:?} (supported: PNG, APNG, GIF, JPEG)"))),
    }
}

fn decode_png_or_apng(bytes: &[u8]) -> Result<(MediaFormat, Vec<DecodedFrame>)> {
    let decoder = PngDecoder::new(Cursor::new(bytes)).map_err(|e| Error::Asset(format!("decoding PNG: {e}")))?;
    if decoder.is_apng().map_err(|e| Error::Asset(format!("inspecting PNG animation: {e}")))? {
        let apng = decoder.apng().map_err(|e| Error::Asset(format!("decoding APNG: {e}")))?;
        let raw_frames =
            apng.into_frames().collect_frames().map_err(|e| Error::Asset(format!("decoding APNG frames: {e}")))?;
        let frames = raw_frames
            .into_iter()
            .map(|f| {
                let delay_ms = frame_delay_ms(f.delay());
                DecodedFrame { rgba: f.into_buffer(), delay_ms }
            })
            .collect();
        Ok((MediaFormat::Apng, frames))
    } else {
        let img = DynamicImage::from_decoder(decoder).map_err(|e| Error::Asset(format!("decoding PNG: {e}")))?;
        Ok((MediaFormat::Png, vec![DecodedFrame { rgba: img.to_rgba8(), delay_ms: 0 }]))
    }
}

fn decode_gif(bytes: &[u8]) -> Result<(MediaFormat, Vec<DecodedFrame>)> {
    let decoder = GifDecoder::new(Cursor::new(bytes)).map_err(|e| Error::Asset(format!("decoding GIF: {e}")))?;
    let raw_frames =
        decoder.into_frames().collect_frames().map_err(|e| Error::Asset(format!("decoding GIF frames: {e}")))?;
    let frames = raw_frames
        .into_iter()
        .map(|f| {
            let delay_ms = frame_delay_ms(f.delay());
            DecodedFrame { rgba: f.into_buffer(), delay_ms }
        })
        .collect();
    Ok((MediaFormat::Gif, frames))
}

fn decode_static(
    bytes: &[u8],
    img_fmt: ImageFormat,
    media_fmt: MediaFormat,
) -> Result<(MediaFormat, Vec<DecodedFrame>)> {
    let img = image::load_from_memory_with_format(bytes, img_fmt)
        .map_err(|e| Error::Asset(format!("decoding {media_fmt:?}: {e}")))?;
    Ok((media_fmt, vec![DecodedFrame { rgba: img.to_rgba8(), delay_ms: 0 }]))
}

fn frame_delay_ms(delay: image::Delay) -> u16 {
    let (numer, denom) = delay.numer_denom_ms();
    if denom == 0 || numer == 0 {
        return DEFAULT_ANIMATION_DELAY_MS;
    }
    let rounded = (u64::from(numer) + u64::from(denom) / 2) / u64::from(denom);
    let clamped = rounded.clamp(1, u64::from(u16::MAX));
    u16::try_from(clamped).expect("clamped to u16::MAX")
}

fn reduce_frames(frames: Vec<DecodedFrame>, target: usize) -> Vec<DecodedFrame> {
    let total = frames.len();
    debug_assert!(target >= 1 && target < total);

    let delays: Vec<u16> =
        frames.iter().map(|f| if f.delay_ms == 0 { DEFAULT_ANIMATION_DELAY_MS } else { f.delay_ms }).collect();

    let mut slots: Vec<Option<DecodedFrame>> = frames.into_iter().map(Some).collect();
    let mut reduced = Vec::with_capacity(target);

    for i in 0..target {
        let start = (i * total) / target;
        let end = ((i + 1) * total) / target;
        let sum_ms: u32 = delays[start..end].iter().map(|&d| u32::from(d)).sum();
        let delay_ms = if target == 1 {
            0
        } else {
            u16::try_from(sum_ms.clamp(1, u32::from(u16::MAX))).expect("clamped to u16::MAX")
        };
        let mut frame = slots[start].take().expect("distinct start indices when target < total");
        frame.delay_ms = delay_ms;
        reduced.push(frame);
    }

    reduced
}

/// Composites an RGBA frame over solid black (`#000000`, unlit LED) before scaling.
fn composite_over_black(rgba: &RgbaImage) -> RgbImage {
    let (width, height) = rgba.dimensions();
    let mut out = RgbImage::new(width, height);
    for (dst, src) in out.pixels_mut().zip(rgba.pixels()) {
        let [r, g, b, a] = src.0;
        if a == 255 {
            *dst = Rgb([r, g, b]);
        } else if a == 0 {
            *dst = Rgb([0, 0, 0]);
        } else {
            let alpha = u16::from(a);
            let cr = u8::try_from((u16::from(r) * alpha + 127) / 255).expect("<= 255");
            let cg = u8::try_from((u16::from(g) * alpha + 127) / 255).expect("<= 255");
            let cb = u8::try_from((u16::from(b) * alpha + 127) / 255).expect("<= 255");
            *dst = Rgb([cr, cg, cb]);
        }
    }
    out
}

fn scale_to_display(img: &RgbImage, mode: ScaleMode, filter: DownscaleFilter) -> RgbImage {
    let filter_type = match filter {
        DownscaleFilter::Nearest => FilterType::Nearest,
        DownscaleFilter::Smooth => FilterType::Triangle,
    };

    let (w, h) = img.dimensions();
    if w == TARGET_W && h == TARGET_H {
        return img.clone();
    }

    match mode {
        ScaleMode::Fit => {
            let (scaled_w, scaled_h) = if u64::from(w) * u64::from(TARGET_H) >= u64::from(h) * u64::from(TARGET_W) {
                let sh = ((u64::from(TARGET_W) * u64::from(h) + u64::from(w) / 2) / u64::from(w))
                    .clamp(1, u64::from(TARGET_H));
                (TARGET_W, u32::try_from(sh).expect("<= TARGET_H"))
            } else {
                let sw = ((u64::from(TARGET_H) * u64::from(w) + u64::from(h) / 2) / u64::from(h))
                    .clamp(1, u64::from(TARGET_W));
                (u32::try_from(sw).expect("<= TARGET_W"), TARGET_H)
            };

            let resized = imageops::resize(img, scaled_w, scaled_h, filter_type);
            if scaled_w == TARGET_W && scaled_h == TARGET_H {
                return resized;
            }
            let mut canvas = RgbImage::from_pixel(TARGET_W, TARGET_H, Rgb([0, 0, 0]));
            let off_x = i64::from((TARGET_W - scaled_w) / 2);
            let off_y = i64::from((TARGET_H - scaled_h) / 2);
            imageops::replace(&mut canvas, &resized, off_x, off_y);
            canvas
        }
        ScaleMode::CenterCrop => {
            let lhs = u64::from(w) * u64::from(TARGET_H);
            let rhs = u64::from(h) * u64::from(TARGET_W);
            let cropped = match lhs.cmp(&rhs) {
                Ordering::Greater => {
                    let crop_w = ((u64::from(h) * u64::from(TARGET_W) + u64::from(TARGET_H) / 2) / u64::from(TARGET_H))
                        .clamp(1, u64::from(w));
                    let crop_w = u32::try_from(crop_w).expect("<= w");
                    let x = (w - crop_w) / 2;
                    imageops::crop_imm(img, x, 0, crop_w, h).to_image()
                }
                Ordering::Less => {
                    let crop_h = ((u64::from(w) * u64::from(TARGET_H) + u64::from(TARGET_W) / 2) / u64::from(TARGET_W))
                        .clamp(1, u64::from(h));
                    let crop_h = u32::try_from(crop_h).expect("<= h");
                    let y = (h - crop_h) / 2;
                    imageops::crop_imm(img, 0, y, w, crop_h).to_image()
                }
                Ordering::Equal => img.clone(),
            };
            imageops::resize(&cropped, TARGET_W, TARGET_H, filter_type)
        }
    }
}

fn encode_frame(img: &RgbImage, encoding: SlotEncoding, out: &mut Vec<u8>) {
    debug_assert_eq!(img.dimensions(), (TARGET_W, TARGET_H));
    match encoding {
        SlotEncoding::Rgb565 => {
            for y in 0..TARGET_H {
                for x in 0..TARGET_W {
                    let [r, g, b] = img.get_pixel(x, y).0;
                    let v = (u16::from(r >> 3) << 11) | (u16::from(g >> 2) << 5) | u16::from(b >> 3);
                    out.extend_from_slice(&v.to_le_bytes());
                }
            }
        }
        SlotEncoding::Rgb888 => {
            for y in 0..TARGET_H {
                for x in 0..TARGET_W {
                    out.extend_from_slice(&img.get_pixel(x, y).0);
                }
            }
        }
        SlotEncoding::Mono => {
            for y in 0..TARGET_H {
                let mut row_bits = 0u16;
                for x in 0..TARGET_W {
                    let [r, g, b] = img.get_pixel(x, y).0;
                    let luma = (77 * u16::from(r) + 150 * u16::from(g) + 29 * u16::from(b)) >> 8;
                    if luma >= 128 {
                        row_bits |= 1u16 << x;
                    }
                }
                out.extend_from_slice(&row_bits.to_le_bytes());
            }
        }
    }
}
