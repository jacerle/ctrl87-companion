//! Display picture and animation extraction for vendor fw 1.13 (`16 × 12` RGB LED matrix).
//!
//! Decodes all picture groups documented in `docs/display-fw113.md` and matches `tools/c87-display-images.py` pixel
//! for pixel.

use std::fmt;
use std::path::Path;

use crate::Result;
use crate::assets::encode::{RasterImage, encode_gif, encode_png};
use crate::assets::{Fw113Source, SETTINGS_LEN, SETTINGS_SECTOR, last_record, write_file};

/// Display matrix height in LEDs.
pub const ROWS: usize = 12;
/// Display matrix width in LEDs.
pub const COLS: usize = 16;
/// Length of a 1-bit monochrome display image (`12 rows × 2 bytes`).
pub const MONO_LEN: usize = 24;
/// Length of a BGR display frame (`192 × 3 bytes`).
pub const BGR_LEN: usize = ROWS * COLS * 3;
/// Length of an RGB565 display frame (`192 × 2 bytes`).
pub const RGB565_LEN: usize = ROWS * COLS * 2;

// Addresses in fw 1.13's linked view (LINK_BASE + image offset).
pub(crate) const PIXEL_MAP: u32 = 0x1304_82A0;
pub(crate) const WHEEL: u32 = 0x1304_8420;
pub(crate) const KEY_LABELS: u32 = 0x1305_0BA8;
const KEY_LABEL_SLOTS: usize = 96;
pub(crate) const EYES_SEQ: u32 = 0x1304_52C4;
pub(crate) const EYES_SEQ_LEN: usize = 13;
pub(crate) const EYES: u32 = 0x1304_8E3C;
pub(crate) const DINO_PTRS: u32 = 0x1304_8EE4;
pub(crate) const DINO_FRAMES: usize = 24;
pub(crate) const RAIN_PTRS: u32 = 0x1304_8F44;
pub(crate) const RAIN_FRAMES: usize = 30;
const CUSTOM_DEFAULT: u32 = 0x1300_D05C;
const GIF_DEFAULT: u32 = 0x1300_D1DC;

// User-uploaded display data in a 1 MiB flash dump.
const GIF_COUNT_OFF: usize = 59;
pub(crate) const CUSTOM_SECTOR: usize = 0xFC000;
pub(crate) const GIF_FRAMES: usize = 0xFD000;
const GIF_MAX: usize = 32;

/// Default display tick in ms (`max(speed, 1)` at default display speed `2`).
const TICK_MS: u16 = 2;

/// Status pictures: `(fw_address, name, raw_led_rgb)`.
pub const STATUS_PICTURES: [(u32, &str, [u8; 3]); 11] = [
    (0x1304_88EC, "conn-usb", [0x14, 0x14, 0x14]),
    (0x1304_8904, "conn-24g", [0x00, 0x28, 0x00]),
    (0x1304_891C, "battery-low", [0x28, 0x00, 0x00]),
    (0x1304_8934, "battery-mid", [0x28, 0x28, 0x00]),
    (0x1304_894C, "battery-high", [0x00, 0x28, 0x00]),
    (0x1304_8DAC, "power-on", [0x28, 0x28, 0x28]),
    (0x1304_8DC4, "popup-1", [0x14, 0x1E, 0x28]),
    (0x1304_8DDC, "popup-2", [0x14, 0x1E, 0x28]),
    (0x1304_8DF4, "conn-bt1", [0x00, 0x00, 0x28]),
    (0x1304_8E0C, "conn-bt2", [0x00, 0x00, 0x28]),
    (0x1304_8E24, "conn-bt3", [0x00, 0x00, 0x28]),
];

/// A single `16 × 12` RGB display frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    /// Row-major `pixels[row][col]` as `[R, G, B]`.
    pub pixels: [[[u8; 3]; COLS]; ROWS],
}

impl Frame {
    /// Number of non-black pixels in this frame.
    #[must_use]
    pub fn lit_pixels(&self) -> usize {
        self.pixels.iter().flatten().filter(|&&p| p != [0, 0, 0]).count()
    }
}

/// Source pixel encoding inside fw 1.13 / flash.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PixelFormat {
    /// 1-bit monochrome, 24 bytes (12 × u16 LE).
    Mono,
    /// 24-bit BGR, 576 bytes.
    Bgr,
    /// 16-bit RGB565 LE, 384 bytes.
    Rgb565,
}

impl fmt::Display for PixelFormat {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Mono => f.write_str("mono"),
            Self::Bgr => f.write_str("bgr"),
            Self::Rgb565 => f.write_str("rgb565"),
        }
    }
}

/// A named group of display pictures extracted from fw 1.13 (or the flash settings area).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Group {
    /// Short identifier used for output filenames (`key-labels`, `status`, `mode2-dino`, …).
    pub name: &'static str,
    /// Native format in firmware/flash.
    pub format: PixelFormat,
    /// Human-readable description of where the images came from.
    pub location: String,
    /// Decoded `16 × 12` frames.
    pub frames: Vec<Frame>,
}

/// A display animation with per-frame delays in milliseconds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Animation {
    /// Short identifier (`mode1-eyes`, `mode2-dino`, `mode3-rain`, `mode5-gif`).
    pub name: &'static str,
    /// Frames in playback order.
    pub frames: Vec<Frame>,
    /// Delay per frame in milliseconds.
    pub delays_ms: Vec<u16>,
}

/// Options for rendering display assets to disk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RenderOptions {
    /// Pixels per LED cell (default `24`, matching `c87-display-images.py`).
    pub scale: u32,
    /// Whether to write animated GIFs (`*-anim.gif`) alongside APNGs (`*-anim.png`).
    pub write_gif: bool,
}

impl Default for RenderOptions {
    fn default() -> Self {
        Self { scale: 24, write_gif: true }
    }
}

/// Summary of extracted display files.
#[derive(Debug, Clone)]
pub struct DisplayReport {
    /// Names of the extracted picture groups.
    pub groups: Vec<&'static str>,
    /// Names of the extracted animations.
    pub animations: Vec<&'static str>,
    /// Total number of files written.
    pub files_written: usize,
}

/// Decodes a 24-byte monochrome image with `colour` for lit pixels and black for unlit pixels.
#[must_use]
pub fn decode_mono(raw: &[u8], colour: [u8; 3]) -> Frame {
    let mut pixels = [[[0u8; 3]; COLS]; ROWS];
    for (r, row) in pixels.iter_mut().enumerate() {
        let bits = u16::from_le_bytes([raw[2 * r], raw[2 * r + 1]]);
        for (c, px) in row.iter_mut().enumerate() {
            if (bits >> c) & 1 != 0 {
                *px = colour;
            }
        }
    }
    Frame { pixels }
}

/// Scales a dim LED colour (such as status icons' `0x14..0x28`) up to full brightness for screen rendering.
#[must_use]
pub fn full_brightness(colour: [u8; 3]) -> [u8; 3] {
    let top = colour[0].max(colour[1]).max(colour[2]);
    if top == 0 {
        return colour;
    }
    let scale = |v: u8| -> u8 {
        let scaled = u16::from(v) * 255 / u16::from(top);
        u8::try_from(scaled).expect("scaled <= 255")
    };
    [scale(colour[0]), scale(colour[1]), scale(colour[2])]
}

/// Decodes a 576-byte BGR frame (`192 × [B, G, R]`).
#[must_use]
pub fn decode_bgr(raw: &[u8]) -> Frame {
    let mut pixels = [[[0u8; 3]; COLS]; ROWS];
    for (r, row) in pixels.iter_mut().enumerate() {
        for (c, px) in row.iter_mut().enumerate() {
            let base = 3 * (COLS * r + c);
            *px = [raw[base + 2], raw[base + 1], raw[base]];
        }
    }
    Frame { pixels }
}

/// Decodes a 576-byte RGB888 frame (`192 × [R, G, B]`).
#[must_use]
pub fn decode_rgb888(raw: &[u8]) -> Frame {
    let mut pixels = [[[0u8; 3]; COLS]; ROWS];
    for (r, row) in pixels.iter_mut().enumerate() {
        for (c, px) in row.iter_mut().enumerate() {
            let base = 3 * (COLS * r + c);
            *px = [raw[base], raw[base + 1], raw[base + 2]];
        }
    }
    Frame { pixels }
}

/// Decodes a 384-byte little-endian RGB565 frame the way fw 1.13 expands it:
/// `R = (v >> 8) & 0xF8`, `G = ((v >> 5) << 2) & 0xFF`, `B = (v << 3) & 0xFF`.
#[must_use]
pub fn decode_rgb565(raw: &[u8]) -> Frame {
    let mut pixels = [[[0u8; 3]; COLS]; ROWS];
    for (r, row) in pixels.iter_mut().enumerate() {
        for (c, px) in row.iter_mut().enumerate() {
            let off = 2 * (COLS * r + c);
            let v = u16::from_le_bytes([raw[off], raw[off + 1]]);
            let red = u8::try_from((v >> 8) & 0xF8).expect("masked to u8");
            let green = u8::try_from(((v >> 5) << 2) & 0xFF).expect("masked to u8");
            let blue = u8::try_from((v << 3) & 0xFF).expect("masked to u8");
            *px = [red, green, blue];
        }
    }
    Frame { pixels }
}

/// Verifies that fw 1.13's display pixel map (`0x130482A0`) equals `89 + 16 * r + c` for all 192 pixels.
pub fn check_pixel_map(fw: &Fw113Source<'_>) -> Result<bool> {
    let raw = fw.read(PIXEL_MAP, ROWS * COLS * 2)?;
    for (i, chunk) in raw.chunks_exact(2).enumerate() {
        let got = u16::from_le_bytes([chunk[0], chunk[1]]);
        let want = u16::try_from(89 + i).expect("89 + 191 fits in u16");
        if got != want {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Extracts all display picture groups from `fw` (including user custom picture and GIF frames when `fw` is a dump).
pub fn extract_groups(fw: &Fw113Source<'_>) -> Result<Vec<Group>> {
    let mut groups = Vec::new();

    // 1. Key labels (96 mono images).
    let mut labels = Vec::with_capacity(KEY_LABEL_SLOTS);
    for n in 0..KEY_LABEL_SLOTS {
        let addr = KEY_LABELS + u32::try_from(MONO_LEN * n).expect("fits u32");
        labels.push(decode_mono(fw.read(addr, MONO_LEN)?, [255, 255, 255]));
    }
    groups.push(Group {
        name: "key-labels",
        format: PixelFormat::Mono,
        location: format!("{KEY_LABELS:#010X} + 24 n, n = key index (row x 16 + column)"),
        frames: labels,
    });

    // 2. Status pictures (11 mono images in full-brightness status colours).
    let mut status_frames = Vec::with_capacity(STATUS_PICTURES.len());
    for (addr, _, col) in STATUS_PICTURES {
        status_frames.push(decode_mono(fw.read(addr, MONO_LEN)?, full_brightness(col)));
    }
    let status_addrs = STATUS_PICTURES.iter().map(|(a, _, _)| format!("{a:#010X}")).collect::<Vec<_>>().join(", ");
    groups.push(Group { name: "status", format: PixelFormat::Mono, location: status_addrs, frames: status_frames });

    // 3. Mode 1 ("blinking eyes"): mono frames indexed by 13-byte sequence.
    let seq = fw.read(EYES_SEQ, EYES_SEQ_LEN)?;
    let eye_count = usize::from(seq.iter().copied().max().unwrap_or(0)) + 1;
    let mut eyes = Vec::with_capacity(eye_count);
    for n in 0..eye_count {
        let addr = EYES + u32::try_from(MONO_LEN * n).expect("fits u32");
        eyes.push(decode_mono(fw.read(addr, MONO_LEN)?, [255, 255, 255]));
    }
    groups.push(Group {
        name: "mode1-eyes",
        format: PixelFormat::Mono,
        location: format!("{EYES:#010X} + 24 n, order {EYES_SEQ:#010X} = {seq:?}"),
        frames: eyes,
    });

    // 4 & 5. Mode 2 ("dinosaur breathing fire") and Mode 3 ("hacker code rain"): BGR pointer tables.
    for (name, ptrs, count) in [("mode2-dino", DINO_PTRS, DINO_FRAMES), ("mode3-rain", RAIN_PTRS, RAIN_FRAMES)] {
        let addrs = fw.u32s(ptrs, count)?;
        let mut frames = Vec::with_capacity(count);
        for &a in &addrs {
            frames.push(decode_bgr(fw.read(a, BGR_LEN)?));
        }
        let first = addrs.first().copied().unwrap_or(0);
        let last = addrs.last().copied().unwrap_or(0);
        groups.push(Group {
            name,
            format: PixelFormat::Bgr,
            location: format!("pointers {ptrs:#010X}: {first:#010X} ... {last:#010X}"),
            frames,
        });
    }

    // 6 & 7. Default custom picture (red heart) and default GIF frame (pink) in .data.
    groups.push(Group {
        name: "mode4-default",
        format: PixelFormat::Rgb565,
        location: format!("{CUSTOM_DEFAULT:#010X} (.data, RAM 0x2000D05C)"),
        frames: vec![decode_rgb565(fw.read(CUSTOM_DEFAULT, RGB565_LEN)?)],
    });
    groups.push(Group {
        name: "mode5-default",
        format: PixelFormat::Rgb565,
        location: format!("{GIF_DEFAULT:#010X} (.data, RAM 0x2000D1DC)"),
        frames: vec![decode_rgb565(fw.read(GIF_DEFAULT, RGB565_LEN)?)],
    });

    // 8 & 9. User's custom picture and GIF frames from flash settings area (dump only).
    if let Some(flash) = fw.flash() {
        if let Some(custom_off) = last_record(flash, CUSTOM_SECTOR, RGB565_LEN) {
            let start = CUSTOM_SECTOR + custom_off;
            groups.push(Group {
                name: "mode4-custom",
                format: PixelFormat::Rgb565,
                location: format!("flash {start:#07X}"),
                frames: vec![decode_rgb565(&flash[start..start + RGB565_LEN])],
            });
        }
        let count = gif_frame_count(flash);
        if count > 0 {
            let mut frames = Vec::with_capacity(count);
            for n in 0..count {
                let start = GIF_FRAMES + RGB565_LEN * n;
                frames.push(decode_rgb565(&flash[start..start + RGB565_LEN]));
            }
            groups.push(Group {
                name: "mode5-gif",
                format: PixelFormat::Rgb565,
                location: format!("flash {GIF_FRAMES:#07X} + 0x180 n, {count} frames"),
                frames,
            });
        }
    }

    Ok(groups)
}

/// Extracts all display animations (`mode1-eyes`, `mode2-dino`, `mode3-rain`, and `mode5-gif` if multi-frame).
pub fn extract_animations(fw: &Fw113Source<'_>, groups: &[Group]) -> Result<Vec<Animation>> {
    let mut anims = Vec::new();
    anims.push(eyes_animation(fw)?);

    // Mode 2: 30 ticks (60 ms). Mode 3: 140 ms idle. Mode 5: 30 ticks (60 ms).
    for (name, delay) in [("mode2-dino", 30 * TICK_MS), ("mode3-rain", 140), ("mode5-gif", 30 * TICK_MS)] {
        if let Some(group) = groups.iter().find(|g| g.name == name)
            && group.frames.len() > 1
        {
            anims.push(Animation { name, delays_ms: vec![delay; group.frames.len()], frames: group.frames.clone() });
        }
    }
    Ok(anims)
}

/// Builds display mode 1 ("blinking eyes") with the default hue-wheel rainbow scrolling across rows.
fn eyes_animation(fw: &Fw113Source<'_>) -> Result<Animation> {
    let seq = fw.read(EYES_SEQ, EYES_SEQ_LEN)?;
    let wheel_raw = fw.read(WHEEL, 256 * 3)?;
    let wheel: Vec<[u8; 3]> = wheel_raw.chunks_exact(3).map(|c| [c[0], c[1], c[2]]).collect();

    let mut frames = Vec::with_capacity(EYES_SEQ_LEN * 10);
    let mut phase: u8 = 0;
    for &idx in seq {
        let addr = EYES + u32::from(idx) * u32::try_from(MONO_LEN).expect("fits u32");
        let base = decode_mono(fw.read(addr, MONO_LEN)?, [255, 255, 255]);
        for _ in 0..10 {
            phase = phase.wrapping_sub(1);
            let mut pixels = [[[0u8; 3]; COLS]; ROWS];
            for (r, (out_row, base_row)) in pixels.iter_mut().zip(base.pixels.iter()).enumerate() {
                let row_shift = u8::try_from(8 * r).expect("8 * 11 fits u8");
                let colour = wheel[usize::from(phase.wrapping_add(row_shift))];
                for (out_px, &base_px) in out_row.iter_mut().zip(base_row.iter()) {
                    if base_px != [0, 0, 0] {
                        *out_px = colour;
                    }
                }
            }
            frames.push(Frame { pixels });
        }
    }
    let delays_ms = vec![6 * TICK_MS; frames.len()];
    Ok(Animation { name: "mode1-eyes", frames, delays_ms })
}

/// Number of user GIF frames recorded in `C1FF` (byte 59 of the last settings record at `0xF0000`), capped at 32.
#[must_use]
pub fn gif_frame_count(flash: &[u8]) -> usize {
    let Some(off) = last_record(flash, SETTINGS_SECTOR, SETTINGS_LEN) else {
        return 0;
    };
    let n = flash[SETTINGS_SECTOR + off + GIF_COUNT_OFF];
    if n == 0xFF { 0 } else { usize::from(n).min(GIF_MAX) }
}

/// Rasterizes one `16 × 12` frame as an LED matrix: each LED is a `scale × scale` cell with a `gap`-pixel dark
/// border, and unlit LEDs are drawn in dark grey so the grid remains visible.
#[must_use]
pub fn raster(frame: &Frame, scale: u32, gap: u32) -> RasterImage {
    const BG: [u8; 3] = [24, 24, 24];
    const OFF: [u8; 3] = [40, 40, 40];

    let cols = u32::try_from(COLS).expect("16 fits u32");
    let rows = u32::try_from(ROWS).expect("12 fits u32");
    let mut out = RasterImage::filled(cols * scale, rows * scale, BG);
    for r in 0..ROWS {
        let r_u32 = u32::try_from(r).expect("fits u32");
        for c in 0..COLS {
            let c_u32 = u32::try_from(c).expect("fits u32");
            let p = frame.pixels[r][c];
            let q = if p == [0, 0, 0] { OFF } else { p };
            for y in (r_u32 * scale + gap)..((r_u32 + 1) * scale - gap) {
                for x in (c_u32 * scale + gap)..((c_u32 + 1) * scale - gap) {
                    out.set(x, y, q);
                }
            }
        }
    }
    out
}

/// Renders a contact sheet grid of `frames`, `per_row` tiles wide, with `pad` black pixels between tiles.
#[must_use]
pub fn contact_sheet(frames: &[Frame], per_row: usize, scale: u32, gap: u32, pad: u32) -> RasterImage {
    let cols = u32::try_from(COLS).expect("16 fits u32");
    let rows = u32::try_from(ROWS).expect("12 fits u32");
    let cell_w = cols * scale + pad;
    let cell_h = rows * scale + pad;
    let n_rows = frames.len().div_ceil(per_row);
    let width = u32::try_from(per_row).expect("fits u32") * cell_w;
    let height = u32::try_from(n_rows).expect("fits u32") * cell_h;
    let mut out = RasterImage::filled(width, height, [0, 0, 0]);
    for (i, frame) in frames.iter().enumerate() {
        let tile = raster(frame, scale, gap);
        let y0 = u32::try_from(i / per_row).expect("fits u32") * cell_h;
        let x0 = u32::try_from(i % per_row).expect("fits u32") * cell_w;
        for y in 0..tile.height {
            for x in 0..tile.width {
                out.set(x0 + x, y0 + y, tile.get(x, y));
            }
        }
    }
    out
}

/// Extracts and writes all display PNGs (individual frames + contact sheets), APNGs, and optionally animated GIFs
/// into `out_dir`.
pub fn write_display_assets(fw: &Fw113Source<'_>, out_dir: &Path, options: RenderOptions) -> Result<DisplayReport> {
    let scale = options.scale.max(4);
    let gap = (scale / 8).max(1);
    let groups = extract_groups(fw)?;
    let animations = extract_animations(fw, &groups)?;
    let mut files_written = 0;

    for group in &groups {
        let per_row = group.frames.len().clamp(1, 16);
        let sheet_img = contact_sheet(&group.frames, per_row, scale, gap, 6);
        let sheet_png = encode_png(&[&sheet_img], None)?;
        write_file(&out_dir.join(format!("{}.png", group.name)), &sheet_png)?;
        files_written += 1;

        let group_dir = out_dir.join(group.name);
        for (i, frame) in group.frames.iter().enumerate() {
            let img = raster(frame, scale, gap);
            let png = encode_png(&[&img], None)?;
            write_file(&group_dir.join(format!("{i:03}.png")), &png)?;
            files_written += 1;
        }
    }

    for anim in &animations {
        let rasters: Vec<RasterImage> = anim.frames.iter().map(|f| raster(f, scale, gap)).collect();
        let refs: Vec<&RasterImage> = rasters.iter().collect();

        let apng = encode_png(&refs, Some(&anim.delays_ms))?;
        write_file(&out_dir.join(format!("{}-anim.png", anim.name)), &apng)?;
        files_written += 1;

        if options.write_gif {
            let gif_bytes = encode_gif(&refs, &anim.delays_ms)?;
            write_file(&out_dir.join(format!("{}-anim.gif", anim.name)), &gif_bytes)?;
            files_written += 1;
        }
    }

    Ok(DisplayReport {
        groups: groups.iter().map(|g| g.name).collect(),
        animations: animations.iter().map(|a| a.name).collect(),
        files_written,
    })
}
