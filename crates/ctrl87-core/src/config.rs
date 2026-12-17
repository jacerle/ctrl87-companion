//! Live keyboard configuration over the Ctrl87 CDC-ACM console.

use crate::device;
use crate::{Error, Result};

/// Minimum idle timeout (seconds) accepted by the Ctrl87 firmware for automatic deep sleep.
pub const DEEP_SLEEP_MIN_SECS: u16 = 10;
/// Maximum idle timeout (seconds) accepted by the Ctrl87 firmware for automatic deep sleep.
pub const DEEP_SLEEP_MAX_SECS: u16 = 3600;
/// Default idle timeout (seconds) offered when enabling automatic deep sleep.
pub const DEEP_SLEEP_DEFAULT_SECS: u16 = 600;

/// Automatic deep sleep configuration reported by or sent to the Ctrl87 firmware.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeepSleep {
    /// Automatic deep sleep is disabled (`deep=0s`).
    Off,
    /// Enter deep sleep after the given number of idle seconds (`10..=3600`).
    AfterSeconds(u16),
}

/// Live configuration read from a connected Ctrl87 keyboard.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyboardConfig {
    /// Whether pressed key labels are shown on the 16 × 12 dot-matrix display (`None` if not reported).
    pub display_key_labels: Option<bool>,
    /// Automatic deep sleep setting (`None` if not reported by this firmware).
    pub deep_sleep: Option<DeepSleep>,
}

/// Parses the `display:` response line from the Ctrl87 console for key label visibility.
///
/// Only matches lines whose trimmed text starts with `"display:"`, ignoring echoed commands such as
/// `"display labels on"`.
#[must_use]
pub fn parse_display_labels(text: &str) -> Option<bool> {
    for line in text.lines() {
        let trimmed = line.trim();
        if !trimmed.starts_with("display:") {
            continue;
        }
        if let Some((_, rest)) = trimmed.split_once(", labels ") {
            if let Some(after) = rest.strip_prefix("on")
                && is_label_boundary(after)
            {
                return Some(true);
            }
            if let Some(after) = rest.strip_prefix("off")
                && is_label_boundary(after)
            {
                return Some(false);
            }
        }
    }
    None
}

fn is_label_boundary(after: &str) -> bool {
    after.is_empty() || after.starts_with(|c: char| c.is_ascii_whitespace() || c == '(' || c == ',')
}

/// Parses the `power:` response line from the Ctrl87 console for the automatic deep sleep setting.
///
/// Only matches lines whose trimmed text starts with `"power:"`, ignoring echoed commands such as
/// `"power deep 300"`.
#[must_use]
pub fn parse_power_deep_sleep(text: &str) -> Option<DeepSleep> {
    for line in text.lines() {
        let trimmed = line.trim();
        if !trimmed.starts_with("power:") {
            continue;
        }
        for token in trimmed.split_whitespace() {
            if let Some(secs_str) = token.strip_prefix("deep=").and_then(|s| s.strip_suffix('s')) {
                let secs: u16 = secs_str.parse().ok()?;
                return match secs {
                    0 => Some(DeepSleep::Off),
                    DEEP_SLEEP_MIN_SECS..=DEEP_SLEEP_MAX_SECS => Some(DeepSleep::AfterSeconds(secs)),
                    _ => None,
                };
            }
        }
    }
    None
}

/// Reads the current live configuration from the connected Ctrl87 keyboard over its CDC-ACM console.
pub fn read_config() -> Result<KeyboardConfig> {
    let mut port = device::open_console()?;
    let display_key_labels = device::console_query(&mut *port, "display\r", parse_display_labels)?;
    let deep_sleep = device::console_query(&mut *port, "power\r", parse_power_deep_sleep)?;
    Ok(KeyboardConfig { display_key_labels, deep_sleep })
}

/// Enables or disables key labels on the 16 × 12 display and verifies the keyboard's confirmation line.
pub fn set_display_key_labels(enabled: bool) -> Result<bool> {
    let mut port = device::open_console()?;
    let cmd = if enabled { "display labels on\r" } else { "display labels off\r" };
    match device::console_query(&mut *port, cmd, parse_display_labels)? {
        Some(actual) if actual == enabled => Ok(actual),
        Some(actual) => Err(Error::Protocol(format!(
            "keyboard reported display key labels={}, expected {}",
            if actual { "on" } else { "off" },
            if enabled { "on" } else { "off" }
        ))),
        None => Err(Error::Protocol("keyboard did not confirm display key labels change".into())),
    }
}

/// Sets automatic deep sleep on the keyboard and verifies the keyboard's confirmation line.
pub fn set_deep_sleep(setting: DeepSleep) -> Result<DeepSleep> {
    let cmd = match setting {
        DeepSleep::Off => String::from("power deep off\r"),
        DeepSleep::AfterSeconds(secs) => {
            if !(DEEP_SLEEP_MIN_SECS..=DEEP_SLEEP_MAX_SECS).contains(&secs) {
                return Err(Error::Protocol(format!(
                    "deep sleep timeout {secs}s is outside {DEEP_SLEEP_MIN_SECS}..={DEEP_SLEEP_MAX_SECS}s"
                )));
            }
            format!("power deep {secs}\r")
        }
    };
    let mut port = device::open_console()?;
    match device::console_query(&mut *port, &cmd, parse_power_deep_sleep)? {
        Some(actual) if actual == setting => Ok(actual),
        Some(actual) => Err(Error::Protocol(format!("keyboard reported deep sleep {actual:?}, expected {setting:?}"))),
        None => Err(Error::Protocol("keyboard did not confirm deep sleep change".into())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_display_labels_handles_firmware_output_and_echoes() {
        let off = "display\r\ndisplay: on, slot 1 level 2 speed 2 colour rainbow, labels off (3 slot(s) in bank B)\r\n";
        assert_eq!(parse_display_labels(off), Some(false));

        let on = "display labels on\r\n[log] something else\r\ndisplay: on, slot 1 level 2 speed 2 colour rainbow, labels on (3 slot(s) in bank B)\r\n";
        assert_eq!(parse_display_labels(on), Some(true));

        let eol = "display: off, labels on\r\n";
        assert_eq!(parse_display_labels(eol), Some(true));

        let paren = "display: on, labels off(3)\r\n";
        assert_eq!(parse_display_labels(paren), Some(false));

        // Echoed command alone must never match.
        assert_eq!(parse_display_labels("display labels on\r\n"), None);
        assert_eq!(parse_display_labels("display labels off\r\n"), None);

        // Older firmware without labels field or unrelated log lines.
        assert_eq!(parse_display_labels("display: on, slot 1 level 2 speed 2 colour rainbow\r\n"), None);
        assert_eq!(parse_display_labels("lighting: mode 3, labels on\r\n"), None);
        assert_eq!(parse_display_labels("display: on, labels online\r\n"), None);
    }

    #[test]
    fn parse_power_deep_sleep_handles_firmware_output_and_bounds() {
        let off = "power\r\npower: auto slow=idle deep=0s sleeps=123\r\n";
        assert_eq!(parse_power_deep_sleep(off), Some(DeepSleep::Off));

        let min = "power deep 10\r\npower: auto slow=idle deep=10s sleeps=0\r\n";
        assert_eq!(parse_power_deep_sleep(min), Some(DeepSleep::AfterSeconds(10)));

        let max = "power: auto slow=idle deep=3600s sleeps=42\r\n";
        assert_eq!(parse_power_deep_sleep(max), Some(DeepSleep::AfterSeconds(3600)));

        // Echoed command alone must never match.
        assert_eq!(parse_power_deep_sleep("power deep 300\r\n"), None);

        // Older M3 firmware without deep= token.
        assert_eq!(parse_power_deep_sleep("power: auto slow=idle sleeps=5\r\n"), None);

        // Out-of-range values rejected.
        assert_eq!(parse_power_deep_sleep("power: auto slow=idle deep=5s sleeps=1\r\n"), None);
        assert_eq!(parse_power_deep_sleep("power: auto slow=idle deep=9999s sleeps=1\r\n"), None);
        assert_eq!(parse_power_deep_sleep("power: auto slow=idle deep=70000s sleeps=1\r\n"), None);
    }

    #[test]
    fn set_deep_sleep_validates_range_before_touching_hardware() {
        for invalid in [0, 9, 3601, u16::MAX] {
            let err = set_deep_sleep(DeepSleep::AfterSeconds(invalid)).unwrap_err();
            assert!(matches!(err, Error::Protocol(_)), "expected Protocol error for {invalid}s, got {err:?}");
        }
    }
}
