//! Lighting tables, default settings, and (for flash dumps) saved user settings and custom key-lighting profiles
//! extracted from vendor fw 1.13 as JSON (`docs/lighting-fw113.md`).

use std::path::Path;

use serde::Serialize;

use crate::assets::display::{COLS, PIXEL_MAP, ROWS, WHEEL};
use crate::assets::{Fw113Source, SETTINGS_LEN, SETTINGS_SECTOR, last_record, write_file};
use crate::{Error, Result};

// Firmware lighting tables in fw 1.13's linked address space.
pub(crate) const GRID: u32 = 0x1304_8720; // 17 cols × 6 rows, LED index or 0xFF
pub(crate) const SERPENTINE: u32 = 0x1304_8884; // 6 lines × 17 slots
pub(crate) const BREATH: u32 = 0x1304_8964; // 128-byte triangle wave
pub(crate) const SERPENTINE_REV: u32 = 0x1304_89E4; // 6 lines × 17 slots (bottom-to-top)
const PICKER_PALETTE: u32 = 0x1304_8A4C; // 102 × RGB (17 × 6 grid cells)
pub(crate) const RINGS: u32 = 0x1304_8B80; // 9 rings × 12 slots
pub(crate) const SPOKES: u32 = 0x1304_8BEC; // 17 spokes × 12 slots
pub(crate) const RANDOM_ORDER: u32 = 0x1304_8CB8; // 102-entry permutation of 0..101
pub(crate) const TWO_FOUNTAINS: u32 = 0x1304_8D20; // 5 levels × 28 slots
const COLOURS: u32 = 0x1304_8FBC; // 8 × RGB colour-key table
const MATRIX_TO_LED: u32 = 0x1304_8FD8; // 96 entries (row * 16 + col -> LED 5..88 or 0xFF)
/// Default 64-byte general settings block in `.data` (`RAM 0x2000C1C4` -> file offset `0xA1C4`).
const DEFAULT_SETTINGS: u32 = 0x1300_C1C4;

// Custom key-lighting profiles (records 6–10) in flash sectors 0xF5000–0xF9000.
const CUSTOM_PROFILE_FIRST_SECTOR: usize = 0xF5000;
const CUSTOM_PROFILE_COUNT: usize = 5;
const CUSTOM_PROFILE_RECORD_LEN: usize = 0x180;
const CUSTOM_PROFILE_LED_START: usize = 15; // LED 5 starts at byte 15 (3 bytes per LED)
const KEY_LED_COUNT: usize = 84; // LEDs 5..=88

/// Settings for one lighting zone (backlight, logo, side light, or display).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ZoneSettings {
    /// Whether the zone is switched off (`0` = on, non-zero = off).
    pub off: bool,
    /// Active effect mode number.
    pub mode: u8,
    /// Brightness (`0..=80` in steps of 20 on key controls).
    pub brightness: u8,
    /// Speed value (`0` = fastest .. `4` = slowest).
    pub speed: u8,
    /// Colour mix (`false` = fixed colour, `true` = rainbow / hue wheel).
    pub rainbow: bool,
    /// Selected index into the 8-colour table (`0..=7`).
    pub colour_index: u8,
    /// Fixed `[R, G, B]` colour.
    pub fixed_rgb: [u8; 3],
}

/// Decoded 64-byte general settings record (`RAM 0x2000C1C4`, flash sector `0xF0000`).
#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct GeneralSettings {
    /// Key backlight zone (`C1C5..=C1CD`).
    pub backlight: ZoneSettings,
    /// Active custom key-lighting profile index (`0..=4`, `C1CE`).
    pub custom_index: u8,
    /// Logo zone (LEDs 0–4, `C1CF..=C1D7`).
    pub logo: ZoneSettings,
    /// Unused third ("side light") zone (`C1D8..=C1E0`).
    pub side_light: ZoneSettings,
    /// 16 × 12 display zone (`C1E1..=C1E9`).
    pub display: ZoneSettings,
    /// Mac layout mode (`false` = Windows, `true` = Mac, `C1EB`).
    pub mac_mode: bool,
    /// Windows key locked (`C1EC`).
    pub win_lock: bool,
    /// Debounce level (`C1EE`).
    pub debounce: u8,
    /// Wireless idle sleep timeout in seconds (`0` = never, `C1F2..=C1F4`).
    pub sleep_seconds: u32,
    /// Wireless deep-sleep timeout in seconds (`C1F5..=C1F7`).
    pub deep_sleep_seconds: u32,
    /// Number of GIF frames in display mode 5 (`C1FF`).
    pub gif_frame_count: u8,
    /// All keyboard lighting off (`C202`).
    pub all_off: bool,
    /// Key labels on display switched off (`C203`).
    pub key_labels_off: bool,
}

impl GeneralSettings {
    /// Decodes a 64-byte settings record (`C1C4..=C203`).
    #[must_use]
    pub fn from_bytes(rec: &[u8; SETTINGS_LEN]) -> Self {
        let zone = |base: usize| ZoneSettings {
            off: rec[base] != 0,
            mode: rec[base + 1],
            brightness: rec[base + 2],
            speed: rec[base + 3],
            rainbow: rec[base + 4] != 0,
            colour_index: rec[base + 5],
            fixed_rgb: [rec[base + 6], rec[base + 7], rec[base + 8]],
        };
        let u24 = |base: usize| u32::from_le_bytes([rec[base], rec[base + 1], rec[base + 2], 0]);
        Self {
            backlight: zone(1),
            custom_index: rec[10],
            logo: zone(11),
            side_light: zone(20),
            display: zone(29),
            mac_mode: rec[39] != 0,
            win_lock: rec[40] != 0,
            debounce: rec[42],
            sleep_seconds: u24(46),
            deep_sleep_seconds: u24(49),
            gif_frame_count: rec[59],
            all_off: rec[62] != 0,
            key_labels_off: rec[63] != 0,
        }
    }
}

/// One user custom key-lighting profile (records 6–10 at flash sectors `0xF5000`–`0xF9000`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CustomProfile {
    /// Profile slot (`0..=4`).
    pub index: u8,
    /// Per-key `[R, G, B]` for LEDs 5–88 (84 entries).
    pub key_rgb: Vec<[u8; 3]>,
}

/// All lighting tables from vendor fw 1.13 plus optional user settings/profiles from a flash dump.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LightingAssets {
    /// `12 × 16` display pixel map (`0x130482A0`): LED number on the WS2812 chain for pixel `(row, col)`.
    pub pixel_map: [[u16; COLS]; ROWS],
    /// 256-entry RGB hue wheel (`0x13048420`).
    pub hue_wheel: Vec<[u8; 3]>,
    /// 128-entry breathing triangle wave (`0x13048964`).
    pub breath_curve: Vec<u8>,
    /// 8-entry colour-key palette (`0x13048FBC`): red, orange, yellow, green, cyan, blue, purple, white.
    pub colour_table: [[u8; 3]; 8],
    /// `17 columns × 6 rows` key LED grid (`0x13048720`); `null` = no LED.
    pub grid: [[Option<u8>; 6]; 17],
    /// `6 lines × 17 slots` serpentine order (`0x13048884`, top-to-bottom); `null` = padding.
    pub serpentine: [[Option<u8>; 17]; 6],
    /// `6 lines × 17 slots` reverse serpentine order (`0x130489E4`, bottom-to-top); `null` = padding.
    pub serpentine_reverse: [[Option<u8>; 17]; 6],
    /// 102-entry permutation of `0..101` (`0x13048CB8`) into `serpentine`.
    pub random_order: Vec<u8>,
    /// `9 rings × 12 slots` concentric rings around U-I-J-K (`0x13048B80`).
    pub rings: [[Option<u8>; 12]; 9],
    /// `17 spokes × 12 slots` pinwheel spokes (`0x13048BEC`).
    pub spokes: [[Option<u8>; 12]; 17],
    /// `5 levels × 28 slots` two-fountain rings around R and `]` (`0x13048D20`).
    pub two_fountains: [[Option<u8>; 28]; 5],
    /// 102-entry RGB colour-picker palette (`0x13048A4C`, one per grid cell).
    pub colour_picker_palette: Vec<[u8; 3]>,
    /// 96-entry key-matrix index (`row * 16 + col`) -> LED number (`0x13048FD8`).
    pub matrix_to_led: Vec<Option<u8>>,
    /// Factory default settings from `.data` (`0x1300C1C4`).
    pub default_settings: GeneralSettings,
    /// User's saved settings from flash sector `0xF0000` (only present for a flash dump).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub saved_settings: Option<GeneralSettings>,
    /// User's custom key-lighting profiles from flash sectors `0xF5000`–`0xF9000` (only present for a flash dump).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub custom_profiles: Option<Vec<CustomProfile>>,
}

/// Extracts all lighting tables and settings from `fw`.
pub fn extract_lighting(fw: &Fw113Source<'_>) -> Result<LightingAssets> {
    let pixel_map_raw = fw.read(PIXEL_MAP, ROWS * COLS * 2)?;
    let mut pixel_map = [[0u16; COLS]; ROWS];
    for (r, row) in pixel_map.iter_mut().enumerate() {
        for (c, cell) in row.iter_mut().enumerate() {
            let off = 2 * (COLS * r + c);
            *cell = u16::from_le_bytes([pixel_map_raw[off], pixel_map_raw[off + 1]]);
        }
    }

    let hue_wheel = rgb_list(fw.read(WHEEL, 256 * 3)?);
    let breath_curve = fw.read(BREATH, 128)?.to_vec();
    let colour_list = rgb_list(fw.read(COLOURS, 8 * 3)?);
    let colour_table: [[u8; 3]; 8] = colour_list.try_into().expect("8 entries");

    let grid = opt_table::<17, 6>(fw.read(GRID, 17 * 6)?);
    let serpentine = opt_table::<6, 17>(fw.read(SERPENTINE, 6 * 17)?);
    let serpentine_reverse = opt_table::<6, 17>(fw.read(SERPENTINE_REV, 6 * 17)?);
    let random_order = fw.read(RANDOM_ORDER, 102)?.to_vec();
    let rings = opt_table::<9, 12>(fw.read(RINGS, 9 * 12)?);
    let spokes = opt_table::<17, 12>(fw.read(SPOKES, 17 * 12)?);
    let two_fountains = opt_table::<5, 28>(fw.read(TWO_FOUNTAINS, 5 * 28)?);
    let colour_picker_palette = rgb_list(fw.read(PICKER_PALETTE, 102 * 3)?);
    let matrix_to_led = fw.read(MATRIX_TO_LED, 96)?.iter().map(|&b| opt_led(b)).collect();

    let default_rec: [u8; SETTINGS_LEN] = fw.read(DEFAULT_SETTINGS, SETTINGS_LEN)?.try_into().expect("64 bytes");
    let default_settings = GeneralSettings::from_bytes(&default_rec);

    let (saved_settings, custom_profiles) = if let Some(flash) = fw.flash() {
        let saved = last_record(flash, SETTINGS_SECTOR, SETTINGS_LEN).map(|off| {
            let start = SETTINGS_SECTOR + off;
            let rec: [u8; SETTINGS_LEN] = flash[start..start + SETTINGS_LEN].try_into().expect("64 bytes");
            GeneralSettings::from_bytes(&rec)
        });

        let mut profiles = Vec::new();
        for idx in 0..CUSTOM_PROFILE_COUNT {
            let sector = CUSTOM_PROFILE_FIRST_SECTOR + idx * 0x1000;
            if let Some(off) = last_record(flash, sector, CUSTOM_PROFILE_RECORD_LEN) {
                let start = sector + off + CUSTOM_PROFILE_LED_START;
                let key_rgb = rgb_list(&flash[start..start + KEY_LED_COUNT * 3]);
                profiles.push(CustomProfile { index: u8::try_from(idx).expect("0..5 fits u8"), key_rgb });
            }
        }
        (saved, Some(profiles))
    } else {
        (None, None)
    };

    Ok(LightingAssets {
        pixel_map,
        hue_wheel,
        breath_curve,
        colour_table,
        grid,
        serpentine,
        serpentine_reverse,
        random_order,
        rings,
        spokes,
        two_fountains,
        colour_picker_palette,
        matrix_to_led,
        default_settings,
        saved_settings,
        custom_profiles,
    })
}

/// Extracts all lighting assets and writes them as pretty-printed JSON to `path`.
pub fn write_lighting_json(fw: &Fw113Source<'_>, path: &Path) -> Result<LightingAssets> {
    let assets = extract_lighting(fw)?;
    let mut json =
        serde_json::to_string_pretty(&assets).map_err(|e| Error::Asset(format!("JSON serialization: {e}")))?;
    json.push('\n');
    write_file(path, json.as_bytes())?;
    Ok(assets)
}

fn opt_led(b: u8) -> Option<u8> {
    if b == 0xFF { None } else { Some(b) }
}

fn rgb_list(bytes: &[u8]) -> Vec<[u8; 3]> {
    bytes.chunks_exact(3).map(|c| [c[0], c[1], c[2]]).collect()
}

fn opt_table<const OUTER: usize, const INNER: usize>(bytes: &[u8]) -> [[Option<u8>; INNER]; OUTER] {
    let mut out = [[None; INNER]; OUTER];
    for (i, row) in out.iter_mut().enumerate() {
        for (j, cell) in row.iter_mut().enumerate() {
            *cell = opt_led(bytes[i * INNER + j]);
        }
    }
    out
}
