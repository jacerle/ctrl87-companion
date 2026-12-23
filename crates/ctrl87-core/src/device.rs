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
/// 2.4 GHz dongle's USB IDs (read/config-only over `AA C0`; never sent `0xF0` or flashed).
pub const DONGLE_IDS: (u16, u16) = (0x36B0, 0x2002);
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
const DONGLE_HID_INTERFACE: i32 = 1;
pub(crate) const DONGLE_REPORT_LEN: usize = 32;
pub(crate) const RF_VENDOR_MAGIC: u8 = 0xAA;
const RF_CMD_TUNNEL: u8 = 0xC0;
const RF_PAYLOAD_MAX: usize = 28;
const RF_LEN_MASK: u8 = 0x1F;
const RF_FLAG_END: u8 = 0x20;
const RF_FLAG_RESET: u8 = 0x40;
const RF_FLAG_ACK: u8 = 0x80;
const DONGLE_DETECT_REPLY: Duration = Duration::from_millis(1500);
const DONGLE_CONSOLE_REPLY: Duration = Duration::from_secs(4);
const DONGLE_RETRY_INTERVAL: Duration = Duration::from_millis(250);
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
    /// Ctrl87 firmware over USB, with its version as its console reports it (`M4 0.14 (RMK 0.9)`), if the console answered.
    Ctrl87 {
        /// The firmware version.
        version: Option<String>,
    },
    /// Ctrl87 firmware reachable wirelessly through the stock 2.4 GHz dongle (`36b0:2002`) via the `AA C0` tunnel.
    /// Live configuration and diagnostics work; flashing and ROM loader access still require USB.
    Ctrl87Dongle {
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
            Self::Ctrl87Dongle { version: Some(v) } => write!(f, "Ctrl87 firmware {v} (2.4 GHz dongle)"),
            Self::Ctrl87Dongle { version: None } => f.write_str("Ctrl87 firmware (2.4 GHz dongle)"),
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
    let dongles = devices.iter().filter(|d| ids(d) == DONGLE_IDS).count();
    match (loaders, vendor.as_slice(), ours.count()) {
        (0, [], 0) if dongles == 1 => match dongle_console_version() {
            Ok(Some(version)) => Ok(DeviceState::Ctrl87Dongle { version: Some(version) }),
            Err(e @ Error::UsbPermission(_)) => Err(e),
            Ok(None) | Err(_) => Ok(DeviceState::NotFound),
        },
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
        DeviceState::NotFound | DeviceState::Ctrl87Dongle { .. } => return Err(Error::ManualLoaderEntry),
        DeviceState::Vendor { .. } => vendor_enter_loader()?,
        DeviceState::Ctrl87 { .. } => {
            let mut port = open_serial_console()?;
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
        || ids == DONGLE_IDS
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

fn console_lock_path() -> std::path::PathBuf {
    std::env::var_os("XDG_RUNTIME_DIR")
        .filter(|v| !v.is_empty())
        .map_or_else(std::env::temp_dir, std::path::PathBuf::from)
        .join("ctrl87")
        .join("console.lock")
}

fn open_console_lock_file() -> Option<std::fs::File> {
    let path = console_lock_path();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    std::fs::OpenOptions::new().read(true).write(true).create(true).truncate(false).open(path).ok()
}

/// Cross-process advisory lock coordinating exclusive console queries (`AA C0` / CDC-ACM) with background
/// fire-and-forget spectrum streaming (`AA C1` / `display spec`).
pub(crate) struct ConsoleLock(Option<std::fs::File>);

impl ConsoleLock {
    /// Blocks until no spectrum frame or other console query is in flight, then holds an exclusive lock until dropped.
    pub(crate) fn acquire_exclusive() -> Self {
        let Some(file) = open_console_lock_file() else {
            return Self(None);
        };
        let _ = file.lock();
        Self(Some(file))
    }
}

impl Drop for ConsoleLock {
    fn drop(&mut self) {
        if let Some(file) = &self.0 {
            let _ = file.unlock();
        }
    }
}

/// Persistent lock handle used by `run_spectrum` to yield immediately whenever a console query holds [`ConsoleLock`].
pub(crate) struct SpectrumYieldLock(Option<std::fs::File>);

impl SpectrumYieldLock {
    pub(crate) fn open() -> Self {
        Self(open_console_lock_file())
    }

    /// Runs `f` while holding a shared lock, or returns `None` if an exclusive console query is active.
    pub(crate) fn with_shared<T>(&self, f: impl FnOnce() -> T) -> Option<T> {
        let Some(file) = &self.0 else {
            return Some(f());
        };
        if file.try_lock_shared().is_err() {
            return None;
        }
        let out = f();
        let _ = file.unlock();
        Some(out)
    }
}

/// Active console transport: either direct USB CDC-ACM or tunneled over the 2.4 GHz dongle's `AA C0` vendor HID channel.
///
/// Holds an exclusive [`ConsoleLock`] for its lifetime so background `ctrl87 spectrum` processes pause streaming while
/// console commands execute.
pub(crate) struct ConsoleTransport {
    kind: ConsoleTransportKind,
    _lock: ConsoleLock,
}

enum ConsoleTransportKind {
    Serial(Box<dyn serialport::SerialPort>),
    Dongle(DongleConsole),
}

pub(crate) struct DongleConsole {
    dev: hidapi::HidDevice,
}

impl DongleConsole {
    pub(crate) fn write_raw(&self, report: &[u8]) -> Result<()> {
        self.dev.write(report).map_err(|e| hid_dongle("writing 2.4 GHz dongle report", e))?;
        Ok(())
    }
}

fn hid_dongle(what: &str, e: hidapi::HidError) -> Error {
    match e {
        hidapi::HidError::IoError { error } if error.kind() == std::io::ErrorKind::PermissionDenied => {
            Error::UsbPermission(format!("{:04x}:{:04x} (2.4 GHz dongle HID)", DONGLE_IDS.0, DONGLE_IDS.1))
        }
        e => Error::Usb(format!("{what}: {e}")),
    }
}

pub(crate) fn open_dongle_console() -> Result<DongleConsole> {
    let api = hidapi::HidApi::new().map_err(|e| hid_dongle("HID", e))?;
    let found: Vec<_> = api
        .device_list()
        .filter(|d| (d.vendor_id(), d.product_id()) == DONGLE_IDS && d.interface_number() == DONGLE_HID_INTERFACE)
        .collect();
    let [info] = found.as_slice() else {
        return Err(if found.is_empty() {
            Error::Usb("2.4 GHz dongle HID interface is missing".into())
        } else {
            Error::SeveralDevices
        });
    };
    let dev = info.open_device(&api).map_err(|e| hid_dongle("opening the 2.4 GHz dongle HID interface", e))?;
    // Drain any stale unsolicited `AA D0` status reports sitting in the kernel hidraw queue.
    let mut stale = [0u8; DONGLE_REPORT_LEN];
    while matches!(dev.read_timeout(&mut stale, 0), Ok(n) if n > 0) {}
    Ok(DongleConsole { dev })
}

fn encode_rf_cmd_chunks(cmd: &str) -> Vec<[u8; DONGLE_REPORT_LEN + 1]> {
    let bytes = cmd.trim_end_matches(['\r', '\n']).as_bytes();
    let mut chunks = Vec::new();
    let total = bytes.len().div_ceil(RF_PAYLOAD_MAX).max(1);
    for idx in 0..total {
        let start = idx * RF_PAYLOAD_MAX;
        let end = (start + RF_PAYLOAD_MAX).min(bytes.len());
        let slice = &bytes[start..end];
        let mut report = [0u8; DONGLE_REPORT_LEN + 1];
        report[1] = RF_VENDOR_MAGIC;
        report[2] = RF_CMD_TUNNEL;
        report[3] = u8::try_from(idx & 0xFF).unwrap_or(0);
        let mut fl = u8::try_from(slice.len()).unwrap_or(0) & RF_LEN_MASK;
        if idx == 0 {
            fl |= RF_FLAG_RESET;
        }
        if idx + 1 == total {
            fl |= RF_FLAG_END;
        }
        report[4] = fl;
        report[5..5 + slice.len()].copy_from_slice(slice);
        chunks.push(report);
    }
    chunks
}

fn encode_rf_pull(seq: u8) -> [u8; DONGLE_REPORT_LEN + 1] {
    let mut report = [0u8; DONGLE_REPORT_LEN + 1];
    report[1] = RF_VENDOR_MAGIC;
    report[2] = RF_CMD_TUNNEL;
    report[3] = seq;
    report[4] = RF_FLAG_ACK;
    report
}

impl DongleConsole {
    fn write_and_wait(
        &self,
        report: &[u8; DONGLE_REPORT_LEN + 1],
        deadline: Instant,
        mut accept: impl FnMut(&[u8; DONGLE_REPORT_LEN]) -> bool,
    ) -> Result<Option<[u8; DONGLE_REPORT_LEN]>> {
        let debug = std::env::var_os("CTRL87_DONGLE_DEBUG").is_some();
        let mut buf = [0u8; DONGLE_REPORT_LEN];
        while Instant::now() < deadline {
            if debug {
                eprintln!("[dongle] TX {:02x?}", &report[1..9]);
            }
            self.dev.write(report).map_err(|e| hid_dongle("dongle console write", e))?;
            let retry_at = (Instant::now() + DONGLE_RETRY_INTERVAL).min(deadline);
            while Instant::now() < retry_at {
                let wait_ms = retry_at.saturating_duration_since(Instant::now()).as_millis().clamp(1, 50) as i32;
                match self.dev.read_timeout(&mut buf, wait_ms) {
                    Ok(n) if n >= 4 => {
                        if debug {
                            eprintln!("[dongle] RX ({n}B) {:02x?}", &buf[..n.min(12)]);
                        }
                        if buf[0] == RF_VENDOR_MAGIC && buf[1] == RF_CMD_TUNNEL && accept(&buf) {
                            return Ok(Some(buf));
                        }
                    }
                    Ok(_) => {}
                    Err(e) => return Err(hid_dongle("dongle console read", e)),
                }
            }
        }
        Ok(None)
    }

    fn query(&self, cmd: &str, timeout: Duration, early_stop: impl Fn(&str) -> bool) -> Result<String> {
        let deadline = Instant::now() + timeout;
        query_rf_with(cmd, early_stop, |report, accept| self.write_and_wait(report, deadline, accept))
    }
}

fn query_rf_with<F>(cmd: &str, early_stop: impl Fn(&str) -> bool, mut exchange: F) -> Result<String>
where
    F: FnMut(
        &[u8; DONGLE_REPORT_LEN + 1],
        &mut dyn FnMut(&[u8; DONGLE_REPORT_LEN]) -> bool,
    ) -> Result<Option<[u8; DONGLE_REPORT_LEN]>>,
{
    let chunks = encode_rf_cmd_chunks(cmd);
    let last_idx = chunks.len() - 1;

    for (idx, report) in chunks[..last_idx].iter().enumerate() {
        let expected_seq = u8::try_from(idx & 0xFF).unwrap_or(0);
        let mut accept = |pkt: &[u8; DONGLE_REPORT_LEN]| pkt[2] == expected_seq && (pkt[3] & RF_FLAG_ACK) != 0;
        if exchange(report, &mut accept)?.is_none() {
            return Ok(String::new());
        }
    }

    let mut accept_first = |pkt: &[u8; DONGLE_REPORT_LEN]| pkt[2] == 0 && (pkt[3] & RF_FLAG_ACK) == 0;
    let Some(first) = exchange(&chunks[last_idx], &mut accept_first)? else {
        return Ok(String::new());
    };

    let mut text = Vec::new();
    let mut cur = first;
    let mut seq: u8 = 0;
    loop {
        let fl = cur[3];
        let n = ((fl & RF_LEN_MASK) as usize).min(RF_PAYLOAD_MAX);
        text.extend_from_slice(&cur[4..4 + n]);
        if (fl & RF_FLAG_END) != 0 || early_stop(&String::from_utf8_lossy(&text)) {
            break;
        }
        seq = seq.wrapping_add(1);
        let pull = encode_rf_pull(seq);
        let mut accept_next = |pkt: &[u8; DONGLE_REPORT_LEN]| pkt[2] == seq && (pkt[3] & RF_FLAG_ACK) == 0;
        let Some(next) = exchange(&pull, &mut accept_next)? else {
            break;
        };
        cur = next;
    }
    Ok(String::from_utf8_lossy(&text).into_owned())
}

pub(crate) fn open_serial_console() -> Result<Box<dyn serialport::SerialPort>> {
    let port = console_port()?;
    serialport::new(&port, 115_200).timeout(Duration::from_millis(100)).open().map_err(|e| match e.kind {
        serialport::ErrorKind::Io(std::io::ErrorKind::PermissionDenied) => {
            Error::UsbPermission(format!("{port} (Ctrl87 console)"))
        }
        _ => Error::Usb(format!("{port}: {e}")),
    })
}

pub(crate) fn open_console() -> Result<ConsoleTransport> {
    let lock = ConsoleLock::acquire_exclusive();
    match open_serial_console() {
        Ok(port) => Ok(ConsoleTransport { kind: ConsoleTransportKind::Serial(port), _lock: lock }),
        Err(e @ (Error::UsbPermission(_) | Error::SeveralDevices)) => Err(e),
        Err(_) => Ok(ConsoleTransport { kind: ConsoleTransportKind::Dongle(open_dongle_console()?), _lock: lock }),
    }
}

pub(crate) fn console_query<T>(
    port: &mut ConsoleTransport,
    cmd: &str,
    parse: impl Fn(&str) -> Option<T>,
) -> Result<Option<T>> {
    match &mut port.kind {
        ConsoleTransportKind::Serial(serial) => {
            let _ = serial.clear(serialport::ClearBuffer::Input);
            serial.write_all(cmd.as_bytes()).map_err(|e| Error::Usb(format!("console: {e}")))?;
            let deadline = Instant::now() + CONSOLE_REPLY;
            let mut text = Vec::new();
            let mut buf = [0u8; 512];
            while Instant::now() < deadline {
                match serial.read(&mut buf) {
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
        ConsoleTransportKind::Dongle(dongle) => {
            let text = dongle.query(cmd, DONGLE_CONSOLE_REPLY, |_| false)?;
            Ok(parse(&text))
        }
    }
}

/// Sends a console command and collects its response text until `is_complete` returns `true`, the stream goes idle
/// for 200 ms after receiving output, or [`CONSOLE_REPLY`] elapses.
///
/// If the keyboard disconnects mid-reply (e.g. during `keymap reset` reboot), any text already received is returned
/// when `allow_disconnect` is `true`.
pub(crate) fn console_query_text(
    port: &mut ConsoleTransport,
    cmd: &str,
    is_complete: impl Fn(&str) -> bool,
    allow_disconnect: bool,
) -> Result<String> {
    match &mut port.kind {
        ConsoleTransportKind::Serial(serial) => {
            const IDLE_DONE: Duration = Duration::from_millis(200);
            let _ = serial.clear(serialport::ClearBuffer::Input);
            serial.write_all(cmd.as_bytes()).map_err(|e| Error::Usb(format!("console: {e}")))?;
            let _ = serial.flush();
            let deadline = Instant::now() + CONSOLE_REPLY;
            let mut last_rx: Option<Instant> = None;
            let mut text = Vec::new();
            let mut buf = [0u8; 512];
            while Instant::now() < deadline {
                match serial.read(&mut buf) {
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
        ConsoleTransportKind::Dongle(dongle) => dongle.query(cmd, DONGLE_CONSOLE_REPLY, |_| false),
    }
}

/// Asks the USB console's `info` for the version (its version line is `<version>; sysclk …` or `<version>; stack …`).
fn console_version() -> Result<Option<String>> {
    let lock = ConsoleLock::acquire_exclusive();
    let mut port = ConsoleTransport { kind: ConsoleTransportKind::Serial(open_serial_console()?), _lock: lock };
    console_query(&mut port, "info\r", parse_info_version)
}

/// Probes the 2.4 GHz dongle's `AA C0` tunnel with `info` to see if a paired Ctrl87 keyboard is reachable.
fn dongle_console_version() -> Result<Option<String>> {
    let _lock = ConsoleLock::acquire_exclusive();
    let dongle = open_dongle_console()?;
    let text = dongle.query("info\r", DONGLE_DETECT_REPLY, |s| s.contains('\n') && parse_info_version(s).is_some())?;
    Ok(parse_info_version(&text))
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

    #[test]
    fn rf_tunnel_encodes_single_and_multi_chunk_commands() {
        let short = encode_rf_cmd_chunks("info\r");
        assert_eq!(short.len(), 1);
        assert_eq!(short[0][0], 0);
        assert_eq!(short[0][1], RF_VENDOR_MAGIC);
        assert_eq!(short[0][2], RF_CMD_TUNNEL);
        assert_eq!(short[0][3], 0);
        assert_eq!(short[0][4], RF_FLAG_RESET | RF_FLAG_END | 4);
        assert_eq!(&short[0][5..9], b"info");

        let long_cmd = "backlight custom set 0 112233 445566 778899 aabbcc ddeeff\r";
        let chunks = encode_rf_cmd_chunks(long_cmd);
        assert_eq!(chunks.len(), 3);
        assert_eq!(chunks[0][4], RF_FLAG_RESET | 0x1C);
        assert_eq!(chunks[1][3], 1);
        assert_eq!(chunks[1][4], 28);
        assert_eq!(chunks[2][3], 2);
        assert_eq!(chunks[2][4], RF_FLAG_END | 1);
        assert_eq!(chunks[2][5], b'f');

        let pull = encode_rf_pull(3);
        assert_eq!(&pull[1..5], &[RF_VENDOR_MAGIC, RF_CMD_TUNNEL, 3, RF_FLAG_ACK]);
    }

    #[test]
    fn rf_tunnel_reassembles_multi_chunk_display_reply_and_ignores_aa_d0() {
        let full = "display: on, slot 1 level 2 speed 2 colour 0, labels on (5 slot(s) in bank B)\r\n";
        let chunks: Vec<&[u8]> = full.as_bytes().chunks(RF_PAYLOAD_MAX).collect();
        assert_eq!(chunks.len(), 3);

        let mut sent_seqs = Vec::new();
        let reply = query_rf_with(
            "display colour 0\r",
            |_| false,
            |report, accept| {
                let seq = report[3];
                let is_pull = (report[4] & RF_FLAG_ACK) != 0;
                sent_seqs.push((seq, is_pull));

                // Simulate an unsolicited AA D0 status report before the actual chunk.
                let mut d0 = [0u8; DONGLE_REPORT_LEN];
                d0[0] = RF_VENDOR_MAGIC;
                d0[1] = 0xD0;
                assert!(!(d0[0] == RF_VENDOR_MAGIC && d0[1] == RF_CMD_TUNNEL && accept(&d0)));

                let idx = usize::from(seq);
                let slice = chunks[idx];
                let mut pkt = [0u8; DONGLE_REPORT_LEN];
                pkt[0] = RF_VENDOR_MAGIC;
                pkt[1] = RF_CMD_TUNNEL;
                pkt[2] = seq;
                let mut fl = u8::try_from(slice.len()).unwrap();
                if idx + 1 == chunks.len() {
                    fl |= RF_FLAG_END;
                }
                pkt[3] = fl;
                pkt[4..4 + slice.len()].copy_from_slice(slice);
                assert!(accept(&pkt));
                Ok(Some(pkt))
            },
        )
        .unwrap();

        assert_eq!(reply, full);
        assert_eq!(sent_seqs, vec![(0, false), (1, true), (2, true)]);
        let parsed = crate::config::parse_display_config(&reply).unwrap();
        assert_eq!(parsed.slot_count, 5);
    }
}
