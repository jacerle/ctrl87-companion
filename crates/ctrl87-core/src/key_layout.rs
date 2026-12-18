//! Physical 84-key CTRL87 TKL geometry and firmware 8-colour preset table.
//!
//! Coordinates match `docs/layout.md` and `firmware/src/led.rs` (`KEY_LEDS`, LEDs `5..=88` = custom indices `0..=83`).

/// Total number of per-key RGB LEDs on the CTRL87 (`LED 5..=88`).
pub const CTRL87_KEY_COUNT: usize = 84;
/// Total physical keyboard width in key units (`1u`).
pub const CTRL87_LAYOUT_WIDTH: f32 = 18.5;
/// Total physical keyboard height in key units (`1u`), including the `0.25u` gap below the function row.
pub const CTRL87_LAYOUT_HEIGHT: f32 = 6.25;

/// One of the 8 fixed preset colours used by the Ctrl87 firmware for display and Esc logo LEDs (`0..=7`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PresetColour {
    /// Firmware colour index (`0..=7`).
    pub index: u8,
    /// Human-readable colour name.
    pub name: &'static str,
    /// Approximate sRGB `[R, G, B]` value matching firmware `effects::COLOURS`.
    pub rgb: [u8; 3],
}

/// The 8 firmware preset colours (`effects::COLOURS` in `ctrl87-rmk`).
pub const PRESET_COLOURS: [PresetColour; 8] = [
    PresetColour { index: 0, name: "Red", rgb: [0xFF, 0x00, 0x00] },
    PresetColour { index: 1, name: "Orange", rgb: [0xFF, 0x80, 0x00] },
    PresetColour { index: 2, name: "Yellow", rgb: [0xFF, 0xFF, 0x00] },
    PresetColour { index: 3, name: "Green", rgb: [0x00, 0xFF, 0x00] },
    PresetColour { index: 4, name: "Cyan", rgb: [0x00, 0xFF, 0xFF] },
    PresetColour { index: 5, name: "Blue", rgb: [0x00, 0x00, 0xFF] },
    PresetColour { index: 6, name: "Purple", rgb: [0x80, 0x00, 0xFF] },
    PresetColour { index: 7, name: "White", rgb: [0xD0, 0xD0, 0xD0] },
];

/// Physical keycap geometry and LED mapping for one key on the CTRL87.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct KeyGeometry {
    /// Custom per-key colour index (`0..=83`, corresponding to LED `index + 5`).
    pub index: u8,
    /// Hardware LED index (`5..=88`).
    pub led: u8,
    /// Physical visual row (`0..=5`, top to bottom).
    pub row: u8,
    /// Keycap legend shown in the visual colour editor.
    pub label: &'static str,
    /// Left edge in key units (`1u`).
    pub x: f32,
    /// Top edge in key units (`1u`).
    pub y: f32,
    /// Width in key units (`1u`).
    pub w: f32,
}

const fn k(index: u8, row: u8, label: &'static str, x: f32, y: f32, w: f32) -> KeyGeometry {
    KeyGeometry { index, led: index + 5, row, label, x, y, w }
}

/// All 84 physical keys of the CTRL87 ordered by custom per-key index `0..=83` (`LED 5..=88`).
pub const CTRL87_KEYS: [KeyGeometry; CTRL87_KEY_COUNT] = [
    // Row 0 (Function + Nav top)
    k(0, 0, "Esc", 0.0, 0.0, 1.0),
    k(1, 0, "F1", 2.0, 0.0, 1.0),
    k(2, 0, "F2", 3.0, 0.0, 1.0),
    k(3, 0, "F3", 4.0, 0.0, 1.0),
    k(4, 0, "F4", 5.0, 0.0, 1.0),
    k(5, 0, "F5", 6.5, 0.0, 1.0),
    k(6, 0, "F6", 7.5, 0.0, 1.0),
    k(7, 0, "F7", 8.5, 0.0, 1.0),
    k(8, 0, "F8", 9.5, 0.0, 1.0),
    k(9, 0, "F9", 11.0, 0.0, 1.0),
    k(10, 0, "F10", 12.0, 0.0, 1.0),
    k(11, 0, "F11", 13.0, 0.0, 1.0),
    k(12, 0, "F12", 14.0, 0.0, 1.0),
    k(13, 0, "Ins", 15.5, 0.0, 1.0),
    k(14, 0, "Home", 16.5, 0.0, 1.0),
    k(15, 0, "PgUp", 17.5, 0.0, 1.0),
    // Row 1 (Number row + Del/End/PgDn)
    k(16, 1, "`", 0.0, 1.25, 1.0),
    k(17, 1, "1", 1.0, 1.25, 1.0),
    k(18, 1, "2", 2.0, 1.25, 1.0),
    k(19, 1, "3", 3.0, 1.25, 1.0),
    k(20, 1, "4", 4.0, 1.25, 1.0),
    k(21, 1, "5", 5.0, 1.25, 1.0),
    k(22, 1, "6", 6.0, 1.25, 1.0),
    k(23, 1, "7", 7.0, 1.25, 1.0),
    k(24, 1, "8", 8.0, 1.25, 1.0),
    k(25, 1, "9", 9.0, 1.25, 1.0),
    k(26, 1, "0", 10.0, 1.25, 1.0),
    k(27, 1, "-", 11.0, 1.25, 1.0),
    k(28, 1, "=", 12.0, 1.25, 1.0),
    k(29, 1, "Bksp", 13.0, 1.25, 2.0),
    k(30, 1, "Del", 15.5, 1.25, 1.0),
    k(31, 1, "End", 16.5, 1.25, 1.0),
    k(32, 1, "PgDn", 17.5, 1.25, 1.0),
    // Row 2 (QWERTY; display occupies x=15.5..18.5 on rows 2–3)
    k(33, 2, "Tab", 0.0, 2.25, 1.5),
    k(34, 2, "Q", 1.5, 2.25, 1.0),
    k(35, 2, "W", 2.5, 2.25, 1.0),
    k(36, 2, "E", 3.5, 2.25, 1.0),
    k(37, 2, "R", 4.5, 2.25, 1.0),
    k(38, 2, "T", 5.5, 2.25, 1.0),
    k(39, 2, "Y", 6.5, 2.25, 1.0),
    k(40, 2, "U", 7.5, 2.25, 1.0),
    k(41, 2, "I", 8.5, 2.25, 1.0),
    k(42, 2, "O", 9.5, 2.25, 1.0),
    k(43, 2, "P", 10.5, 2.25, 1.0),
    k(44, 2, "[", 11.5, 2.25, 1.0),
    k(45, 2, "]", 12.5, 2.25, 1.0),
    k(46, 2, "\\", 13.5, 2.25, 1.5),
    // Row 3 (ASDF)
    k(47, 3, "Caps", 0.0, 3.25, 1.75),
    k(48, 3, "A", 1.75, 3.25, 1.0),
    k(49, 3, "S", 2.75, 3.25, 1.0),
    k(50, 3, "D", 3.75, 3.25, 1.0),
    k(51, 3, "F", 4.75, 3.25, 1.0),
    k(52, 3, "G", 5.75, 3.25, 1.0),
    k(53, 3, "H", 6.75, 3.25, 1.0),
    k(54, 3, "J", 7.75, 3.25, 1.0),
    k(55, 3, "K", 8.75, 3.25, 1.0),
    k(56, 3, "L", 9.75, 3.25, 1.0),
    k(57, 3, ";", 10.75, 3.25, 1.0),
    k(58, 3, "'", 11.75, 3.25, 1.0),
    k(59, 3, "Enter", 12.75, 3.25, 2.25),
    // Row 4 (ZXCV + Up)
    k(60, 4, "LShift", 0.0, 4.25, 2.25),
    k(61, 4, "Z", 2.25, 4.25, 1.0),
    k(62, 4, "X", 3.25, 4.25, 1.0),
    k(63, 4, "C", 4.25, 4.25, 1.0),
    k(64, 4, "V", 5.25, 4.25, 1.0),
    k(65, 4, "B", 6.25, 4.25, 1.0),
    k(66, 4, "N", 7.25, 4.25, 1.0),
    k(67, 4, "M", 8.25, 4.25, 1.0),
    k(68, 4, ",", 9.25, 4.25, 1.0),
    k(69, 4, ".", 10.25, 4.25, 1.0),
    k(70, 4, "/", 11.25, 4.25, 1.0),
    k(71, 4, "RShift", 12.25, 4.25, 2.75),
    k(72, 4, "Up", 16.5, 4.25, 1.0),
    // Row 5 (Bottom modifiers + Arrows)
    k(73, 5, "LCtrl", 0.0, 5.25, 1.25),
    k(74, 5, "Win", 1.25, 5.25, 1.25),
    k(75, 5, "LAlt", 2.5, 5.25, 1.25),
    k(76, 5, "Space", 3.75, 5.25, 6.25),
    k(77, 5, "RAlt", 10.0, 5.25, 1.25),
    k(78, 5, "Fn", 11.25, 5.25, 1.25),
    k(79, 5, "App", 12.5, 5.25, 1.25),
    k(80, 5, "RCtrl", 13.75, 5.25, 1.25),
    k(81, 5, "Left", 15.5, 5.25, 1.0),
    k(82, 5, "Down", 16.5, 5.25, 1.0),
    k(83, 5, "Right", 17.5, 5.25, 1.0),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_geometry_indices_and_bounds_are_valid() {
        assert_eq!(CTRL87_KEYS.len(), CTRL87_KEY_COUNT);
        for (i, key) in CTRL87_KEYS.iter().enumerate() {
            assert_eq!(usize::from(key.index), i);
            assert_eq!(usize::from(key.led), i + 5);
            assert!(key.x >= 0.0 && key.x + key.w <= CTRL87_LAYOUT_WIDTH + 1e-4);
            assert!(key.y >= 0.0 && key.y + 1.0 <= CTRL87_LAYOUT_HEIGHT + 1e-4);
            assert!(key.w >= 1.0);
        }
        // Verify no two keys overlap.
        for (i, &a) in CTRL87_KEYS.iter().enumerate() {
            for &b in CTRL87_KEYS.iter().skip(i + 1) {
                let x_overlap = a.x < b.x + b.w - 1e-4 && b.x < a.x + a.w - 1e-4;
                let y_overlap = a.y < b.y + 1.0 - 1e-4 && b.y < a.y + 1.0 - 1e-4;
                assert!(!(x_overlap && y_overlap), "keys {} and {} overlap", a.label, b.label);
            }
        }
    }

    #[test]
    fn preset_colours_are_indexed_sequentially() {
        for (i, c) in PRESET_COLOURS.iter().enumerate() {
            assert_eq!(usize::from(c.index), i);
            assert!(!c.name.is_empty());
        }
    }
}
