//! Finding the CTRL87 on USB, telling which firmware runs, and restarting it into the ROM loader.
//!
//! - Vendor firmware (`36b0:2009`): HID command `0xF0` on its vendor interface (interface 1, usage page `0xFF60`). The
//!   firmware writes boot mode 3 and resets; the ROM then starts the loader. Tested on fw 1.13.
//! - Ctrl87 firmware (`1209:0001`): the `loader` command on its CDC-ACM console does the same.
//! - Anything else: the user enters the loader by hand ([`MANUAL_ENTRY`]).
//!
//! The 2.4 GHz dongle (`36b0:2002`) is never touched: a bad write there cannot be recovered.

use std::fmt;
use std::io::Write;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll, Wake, Waker};
use std::thread::{self, Thread};
use std::time::{Duration, Instant};

use futures_core::Stream;
use nusb::MaybeFuture;

use crate::xloader;
use crate::{Error, Result};

/// Vendor firmware's USB IDs.
pub const VENDOR_IDS: (u16, u16) = (0x36B0, 0x2009);
/// Ctrl87 firmware's USB IDs (pid.codes test IDs, shared with other test devices; the product string tells them
/// apart).
pub const CTRL87_IDS: (u16, u16) = (0x1209, 0x0001);
const CTRL87_PRODUCT_PREFIX: &str = "CTRL87";
/// The RAM probe of the Ctrl87 research tools uses the same IDs with this serial.
const PROBE_SERIAL: &str = "probe";
const VENDOR_HID_INTERFACE: i32 = 1;
/// Vendor fw 1.13's interface 1: usage page `0xFF60`, usage `0x61`, 64-byte input and output reports, no report IDs.
const VENDOR_REPORT_DESCRIPTOR: [u8; 34] = [
    0x06, 0x60, 0xff, 0x09, 0x61, 0xa1, 0x01, 0x09, 0x62, 0x15, 0x00, 0x26, 0xff, 0x00, 0x95, 0x40, 0x75, 0x08, 0x81,
    0x02, 0x09, 0x63, 0x15, 0x00, 0x26, 0xff, 0x00, 0x95, 0x40, 0x75, 0x08, 0x91, 0x02, 0xc0,
];
const VENDOR_ENTER_LOADER: u8 = 0xF0;
const VENDOR_REPORT_LEN: usize = 64;
const LOADER_APPEARS: Duration = Duration::from_secs(5);
pub(crate) const CONSOLE_REPLY: Duration = Duration::from_millis(1500);

/// How to enter the loader by hand.
pub const MANUAL_ENTRY: &str = "Unplug the keyboard and switch it off. Then hold Esc while plugging it in (Ctrl87 \
firmware). If that does not work, connect the JP1 BOOT pad to GND and tap RST.";

/// What is connected.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeviceState {
    /// No CTRL87.
    NotFound,
    /// Vendor firmware, with its version from the USB device release number (`1.13`).
    Vendor {
        /// The firmware version.
        version: String,
    },
    /// Ctrl87 firmware, with its version as its console reports it (`M4 0.14 (RMK 0.9)`), if the console answered.
    Ctrl87 {
        /// The firmware version.
        version: Option<String>,
    },
    /// The ROM loader (`a700:0002`), ready for a session.
    InLoader,
}

impl fmt::Display for DeviceState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotFound => f.write_str("no CTRL87 found"),
            Self::Vendor { version } => write!(f, "vendor firmware {version}"),
            Self::Ctrl87 { version: Some(v) } => write!(f, "Ctrl87 firmware {v}"),
            Self::Ctrl87 { version: None } => f.write_str("Ctrl87 firmware"),
            Self::InLoader => f.write_str("in loader mode"),
        }
    }
}

/// Finds the connected CTRL87. More than one (of any kind) is an error, so that nothing reaches the wrong keyboard.
pub fn detect() -> Result<DeviceState> {
    let devices: Vec<nusb::DeviceInfo> = nusb::list_devices().wait().map_err(usb)?.collect();
    let ids = |d: &nusb::DeviceInfo| (d.vendor_id(), d.product_id());
    let loaders = devices.iter().filter(|d| ids(d) == (xloader::VID, xloader::PID)).count();
    let vendor: Vec<_> = devices.iter().filter(|d| ids(d) == VENDOR_IDS).collect();
    let ours = devices.iter().filter(|d| ids(d) == CTRL87_IDS && is_ctrl87(d.product_string(), d.serial_number()));
    match (loaders, vendor.as_slice(), ours.count()) {
        (0, [], 0) => Ok(DeviceState::NotFound),
        (1, [], 0) => Ok(DeviceState::InLoader),
        (0, [d], 0) => Ok(DeviceState::Vendor { version: bcd_version(d.device_version()) }),
        (0, [], 1) => {
            // The version is informational; only missing permissions matter here (loader entry needs them too).
            let version = match console_version() {
                Ok(v) => v,
                Err(e @ Error::UsbPermission(_)) => return Err(e),
                Err(_) => None,
            };
            Ok(DeviceState::Ctrl87 { version })
        }
        _ => Err(Error::SeveralDevices),
    }
}

/// Restarts the keyboard into the ROM loader and waits for the loader to appear. A no-op if it is already there.
pub fn enter_loader(state: &DeviceState) -> Result<()> {
    match state {
        DeviceState::InLoader => return Ok(()),
        DeviceState::NotFound => return Err(Error::ManualLoaderEntry),
        DeviceState::Vendor { .. } => vendor_enter_loader()?,
        DeviceState::Ctrl87 { .. } => {
            let mut port = open_console()?;
            port.write_all(b"loader\r").map_err(|e| Error::Usb(format!("console: {e}")))?;
            // The firmware resets right away; a failed flush only means it is already gone.
            let _ = port.flush();
        }
    }
    wait_for_loader(LOADER_APPEARS)
}

/// Waits until the ROM loader is connected and openable.
///
/// On Linux, a newly enumerated USB device appears in sysfs slightly before `udev` finishes applying `uaccess` ACLs,
/// so `PermissionDenied` is retried briefly before failing with [`Error::UsbPermission`].
pub fn wait_for_loader(timeout: Duration) -> Result<()> {
    const UDEV_GRACE: Duration = Duration::from_secs(2);
    let deadline = Instant::now() + timeout;
    let mut perm_deadline: Option<Instant> = None;
    loop {
        let info = nusb::list_devices()
            .wait()
            .map_err(usb)?
            .find(|d| (d.vendor_id(), d.product_id()) == (xloader::VID, xloader::PID));
        if let Some(info) = info {
            match info.open().wait() {
                Ok(_) => return Ok(()),
                Err(e) if e.kind() == nusb::ErrorKind::PermissionDenied => {
                    let pd = *perm_deadline.get_or_insert_with(|| (Instant::now() + UDEV_GRACE).min(deadline));
                    if Instant::now() >= pd {
                        return Err(Error::UsbPermission(format!("{:04x}:{:04x}", xloader::VID, xloader::PID)));
                    }
                }
                Err(e) if matches!(e.kind(), nusb::ErrorKind::NotFound | nusb::ErrorKind::Disconnected) => {}
                Err(e) => return Err(usb(e)),
            }
        }
        if Instant::now() >= deadline {
            return Err(Error::Timeout("the loader (a700:0002) to appear".into()));
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn is_ctrl87(product: Option<&str>, serial: Option<&str>) -> bool {
    product.is_some_and(|p| p.starts_with(CTRL87_PRODUCT_PREFIX)) && serial != Some(PROBE_SERIAL)
}

fn is_matching_device(d: &nusb::DeviceInfo) -> bool {
    let ids = (d.vendor_id(), d.product_id());
    ids == (xloader::VID, xloader::PID)
        || ids == VENDOR_IDS
        || (ids == CTRL87_IDS && is_ctrl87(d.product_string(), d.serial_number()))
}

struct ThreadWaker(Thread);

impl Wake for ThreadWaker {
    fn wake(self: Arc<Self>) {
        self.0.unpark();
    }

    fn wake_by_ref(self: &Arc<Self>) {
        self.0.unpark();
    }
}

/// Watches OS USB hotplug events (Linux udev/netlink via `nusb`) and invokes `on_change` whenever a matching
/// CTRL87 keyboard (Ctrl87 firmware, vendor firmware, or ROM loader) connects (`true`) or disconnects (`false`).
///
/// Unrelated USB devices are ignored. Blocks the calling thread until the OS watch stream ends.
pub fn watch_hotplug(mut on_change: impl FnMut(bool)) -> Result<()> {
    let mut tracked: Vec<nusb::DeviceId> =
        nusb::list_devices().wait().map_err(usb)?.filter(is_matching_device).map(|d| d.id()).collect();
    let mut watch = nusb::watch_devices().map_err(usb)?;
    let waker = Waker::from(Arc::new(ThreadWaker(thread::current())));
    let mut cx = Context::from_waker(&waker);

    loop {
        match Pin::new(&mut watch).poll_next(&mut cx) {
            Poll::Ready(Some(nusb::hotplug::HotplugEvent::Connected(info))) => {
                if is_matching_device(&info) {
                    let id = info.id();
                    if !tracked.contains(&id) {
                        tracked.push(id);
                    }
                    on_change(true);
                }
            }
            Poll::Ready(Some(nusb::hotplug::HotplugEvent::Disconnected(id))) => {
                if let Some(pos) = tracked.iter().position(|&d| d == id) {
                    tracked.swap_remove(pos);
                    on_change(false);
                }
            }
            Poll::Ready(None) => return Ok(()),
            Poll::Pending => thread::park(),
        }
    }
}

/// `0x0113` → `1.13`.
fn bcd_version(bcd: u16) -> String {
    format!("{:x}.{:02x}", bcd >> 8, bcd & 0xFF)
}

#[allow(clippy::needless_pass_by_value)] // used as `map_err(usb)`
fn usb(e: nusb::Error) -> Error {
    Error::Usb(e.to_string())
}

fn hid(what: &str, e: hidapi::HidError) -> Error {
    match e {
        hidapi::HidError::IoError { error } if error.kind() == std::io::ErrorKind::PermissionDenied => {
            Error::UsbPermission(format!("{:04x}:{:04x} (HID)", VENDOR_IDS.0, VENDOR_IDS.1))
        }
        e => Error::Usb(format!("{what}: {e}")),
    }
}

fn vendor_enter_loader() -> Result<()> {
    let api = hidapi::HidApi::new().map_err(|e| hid("HID", e))?;
    let found: Vec<_> = api
        .device_list()
        .filter(|d| (d.vendor_id(), d.product_id()) == VENDOR_IDS && d.interface_number() == VENDOR_HID_INTERFACE)
        .collect();
    let [info] = found.as_slice() else {
        return Err(if found.is_empty() {
            Error::Usb("the vendor firmware's HID interface is missing".into())
        } else {
            Error::SeveralDevices
        });
    };
    let dev = info.open_device(&api).map_err(|e| hid("opening the vendor HID interface", e))?;
    let mut desc = [0u8; 4096];
    let n = dev.get_report_descriptor(&mut desc).map_err(|e| hid("reading the report descriptor", e))?;
    if desc[..n] != VENDOR_REPORT_DESCRIPTOR {
        return Err(Error::Protocol("the vendor HID interface is not the known one; nothing sent".into()));
    }
    // Report ID 0 ("no report IDs") is not sent; the device gets F0 00 … (64 bytes).
    let mut report = [0u8; VENDOR_REPORT_LEN + 1];
    report[1] = VENDOR_ENTER_LOADER;
    dev.write(&report).map_err(|e| hid("sending 0xF0", e))?;
    Ok(())
}

fn console_port() -> Result<String> {
    let ports = serialport::available_ports().map_err(|e| Error::Usb(format!("listing serial ports: {e}")))?;
    let found: Vec<String> = ports
        .into_iter()
        .filter(|p| match &p.port_type {
            serialport::SerialPortType::UsbPort(u) => {
                (u.vid, u.pid) == CTRL87_IDS && is_ctrl87(u.product.as_deref(), u.serial_number.as_deref())
            }
            _ => false,
        })
        .map(|p| p.port_name)
        .collect();
    match <[String; 1]>::try_from(found) {
        Ok([port]) => Ok(port),
        Err(found) if found.is_empty() => Err(Error::Usb("Ctrl87 firmware has no console port".into())),
        Err(_) => Err(Error::SeveralDevices),
    }
}

pub(crate) fn open_console() -> Result<Box<dyn serialport::SerialPort>> {
    let port = console_port()?;
    serialport::new(&port, 115_200).timeout(Duration::from_millis(100)).open().map_err(|e| match e.kind {
        serialport::ErrorKind::Io(std::io::ErrorKind::PermissionDenied) => {
            Error::UsbPermission(format!("{port} (Ctrl87 console)"))
        }
        _ => Error::Usb(format!("{port}: {e}")),
    })
}

pub(crate) fn console_query<T>(
    port: &mut dyn serialport::SerialPort,
    cmd: &str,
    parse: impl Fn(&str) -> Option<T>,
) -> Result<Option<T>> {
    let _ = port.clear(serialport::ClearBuffer::Input);
    port.write_all(cmd.as_bytes()).map_err(|e| Error::Usb(format!("console: {e}")))?;
    let deadline = Instant::now() + CONSOLE_REPLY;
    let mut text = Vec::new();
    let mut buf = [0u8; 512];
    while Instant::now() < deadline {
        match port.read(&mut buf) {
            Ok(n) => text.extend_from_slice(&buf[..n]),
            Err(e) if e.kind() == std::io::ErrorKind::TimedOut => {}
            Err(e) => return Err(Error::Usb(format!("console: {e}"))),
        }
        if let Some(v) = parse(&String::from_utf8_lossy(&text)) {
            return Ok(Some(v));
        }
    }
    Ok(None)
}

/// Sends a console command and collects its response text until `is_complete` returns `true`, the stream goes idle
/// for 200 ms after receiving output, or [`CONSOLE_REPLY`] elapses.
///
/// If the keyboard disconnects mid-reply (e.g. during `keymap reset` reboot), any text already received is returned
/// when `allow_disconnect` is `true`.
pub(crate) fn console_query_text(
    port: &mut dyn serialport::SerialPort,
    cmd: &str,
    is_complete: impl Fn(&str) -> bool,
    allow_disconnect: bool,
) -> Result<String> {
    const IDLE_DONE: Duration = Duration::from_millis(200);
    let _ = port.clear(serialport::ClearBuffer::Input);
    port.write_all(cmd.as_bytes()).map_err(|e| Error::Usb(format!("console: {e}")))?;
    let _ = port.flush();
    let deadline = Instant::now() + CONSOLE_REPLY;
    let mut last_rx: Option<Instant> = None;
    let mut text = Vec::new();
    let mut buf = [0u8; 512];
    while Instant::now() < deadline {
        match port.read(&mut buf) {
            Ok(0) => {}
            Ok(n) => {
                text.extend_from_slice(&buf[..n]);
                last_rx = Some(Instant::now());
                let s = String::from_utf8_lossy(&text);
                if is_complete(&s) {
                    return Ok(s.into_owned());
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::TimedOut => {
                if let Some(t) = last_rx
                    && t.elapsed() >= IDLE_DONE
                {
                    break;
                }
            }
            Err(_) if allow_disconnect && !text.is_empty() => break,
            Err(e) => return Err(Error::Usb(format!("console: {e}"))),
        }
    }
    Ok(String::from_utf8_lossy(&text).into_owned())
}

/// Asks the console's `info` for the version (its version line is `<version>; sysclk …` or `<version>; stack …`).
fn console_version() -> Result<Option<String>> {
    let mut port = open_console()?;
    console_query(&mut *port, "info\r", parse_info_version)
}

fn parse_info_version(text: &str) -> Option<String> {
    text.lines()
        .find_map(|l| l.split_once("; sysclk").or_else(|| l.split_once("; stack")).map(|(v, _)| v.trim().to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions() {
        assert_eq!(bcd_version(0x0113), "1.13");
        assert_eq!(bcd_version(0x0205), "2.05");
        let reply = "info\r\nlighting: mode 3\r\nM4 0.14 (RMK 0.9); sysclk 160000000 Hz; mtime …\r\nstack: …";
        assert_eq!(parse_info_version(reply).as_deref(), Some("M4 0.14 (RMK 0.9)"));
        let trimmed = "info\r\nM4 0.56.0 (RMK 0.9 + BLE); stack 15276/57916 free\r\nusb: Configured\r\n";
        assert_eq!(parse_info_version(trimmed).as_deref(), Some("M4 0.56.0 (RMK 0.9 + BLE)"));
        assert_eq!(parse_info_version("info\r\nM4 0.14 (RMK"), None, "an incomplete line");
    }

    #[test]
    fn the_research_ram_probe_is_not_the_keyboard() {
        assert!(is_ctrl87(Some("CTRL87 RMK (test)"), None));
        assert!(!is_ctrl87(Some("CTRL87 probe"), Some("probe")));
        assert!(!is_ctrl87(Some("Some other pid.codes test device"), None));
    }
}
