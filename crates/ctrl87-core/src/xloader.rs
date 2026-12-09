//! The NationalChip Sagitta USB boot ROM ("X-Loader", `a700:0002`) and the stage-2 shell it runs.
//!
//! A session: handshake with the ROM, upload stage 1, let stage 1 load stage 2, then run stage-2 `dump` and
//! `download` commands. The ROM answers one handshake per start, so one [`XLoader`] is one loader entry. Protocol per
//! the Ctrl87 research repo's `docs/xloader-protocol.md`; this is a port of its `tools/xloader.py`.

use std::time::{Duration, Instant};

use nusb::MaybeFuture;
use nusb::descriptors::TransferType;
use nusb::transfer::{Buffer, Bulk, In, Out, TransferError};

use crate::api::Transport;
use crate::flashmap::{self, FLASH_SIZE};
use crate::stage::Container;
use crate::{Error, Result};

/// The ROM loader's USB vendor ID.
pub const VID: u16 = 0xA700;
/// The ROM loader's USB product ID.
pub const PID: u16 = 0x0002;
const CHIP: &str = "Sagitta";
/// Stage-2 transfer block size for `dump` and `download`.
const BLOCK: usize = 0x2000;
const STAGE2_CHUNK: u32 = 0x10000;
const MAX_LINE: usize = 64;
const SPL_CONFIG_BAUD: u32 = 115_200;
const T_REPLY: Duration = Duration::from_secs(10);
const T_REASON: Duration = Duration::from_secs(1);
const T_SEND: Duration = Duration::from_secs(10);
const T_HANDSHAKE: Duration = Duration::from_secs(10);
/// `download` erases the whole range before it answers `READY`.
const T_ERASE: Duration = Duration::from_secs(120);

/// A raw bulk pipe. Each `send` is exactly one bulk OUT transfer: the ROM and stage 1 rely on transfer boundaries.
pub trait Pipe {
    /// Sends `data` as one transfer. Fails with [`Error::Timeout`] if the device does not take it in time.
    fn send(&mut self, data: &[u8], timeout: Duration) -> Result<()>;

    /// Waits up to `timeout` for one IN transfer and appends what arrived. Appending nothing is not an error.
    fn receive(&mut self, into: &mut Vec<u8>, timeout: Duration) -> Result<()>;
}

/// A running stage-2 session: a [`Transport`] to the keyboard's flash.
pub struct XLoader<P: Pipe> {
    pipe: P,
    rx: Vec<u8>,
    boot_mode_cleared: bool,
}

impl<P: Pipe> XLoader<P> {
    /// Handshakes with the ROM, checks that it is a Sagitta, and brings up `loader`'s stage 2.
    pub fn start(pipe: P, loader: &Container) -> Result<Self> {
        let mut x = Self { pipe, rx: Vec::new(), boot_mode_cleared: false };
        x.handshake()?;
        x.rom_info()?;
        let chip = x.rom_id()?;
        if chip != CHIP {
            return Err(Error::Protocol(format!("the ROM reports chip {chip:?}, not {CHIP:?}")));
        }
        x.start_stage1(loader)?;
        x.download_stage2(loader)?;
        x.wait_for(b"BOOT", T_REPLY)?;
        x.send(b"ACK")?;
        Ok(x)
    }

    /// Whether a `download` succeeded in this session. Stage 2 then cleared boot mode 3, so the next reset boots the
    /// firmware instead of the loader.
    #[must_use]
    pub fn boot_mode_cleared(&self) -> bool {
        self.boot_mode_cleared
    }

    /// Resets the chip through stage 2's `reboot` (a watchdog reset). The chip resets without answering.
    pub fn reboot(mut self) -> Result<()> {
        self.stage2_command("reboot")
    }

    fn send(&mut self, data: &[u8]) -> Result<()> {
        self.pipe.send(data, T_SEND)
    }

    fn fill(&mut self, n: usize, timeout: Duration, what: &str) -> Result<()> {
        let deadline = Instant::now() + timeout;
        while self.rx.len() < n {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(Error::Timeout(format!("{what} (received {})", show(&self.rx))));
            }
            self.pipe.receive(&mut self.rx, left)?;
        }
        Ok(())
    }

    fn read(&mut self, n: usize, timeout: Duration, what: &str) -> Result<Vec<u8>> {
        self.fill(n, timeout, what)?;
        Ok(self.rx.drain(..n).collect())
    }

    fn read_into(&mut self, buf: &mut [u8], timeout: Duration) -> Result<()> {
        self.fill(buf.len(), timeout, "data")?;
        buf.copy_from_slice(&self.rx[..buf.len()]);
        self.rx.drain(..buf.len());
        Ok(())
    }

    fn expect(&mut self, token: &[u8], timeout: Duration) -> Result<()> {
        let got = self.read(token.len(), timeout, &show(token))?;
        if got != token {
            return Err(Error::Protocol(format!("expected {}, got {}", show(token), show(&got))));
        }
        Ok(())
    }

    /// Skips bytes until `token` arrives.
    fn wait_for(&mut self, token: &[u8], timeout: Duration) -> Result<()> {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(i) = self.rx.windows(token.len()).position(|w| w == token) {
                self.rx.drain(..i + token.len());
                return Ok(());
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(Error::Timeout(format!("{} (received {})", show(token), show(&self.rx))));
            }
            self.pipe.receive(&mut self.rx, left)?;
        }
    }

    /// The error for a 4-byte result that is not `SUCC`; reads `FAIL`'s reason.
    fn failure(&mut self, got: &[u8]) -> Error {
        if got != b"FAIL" {
            return Error::Protocol(format!("expected SUCC, got {}", show(got)));
        }
        let reason = self
            .read(1, T_REASON, "failure reason")
            .and_then(|n| self.read(n[0].into(), T_REASON, "failure reason"))
            .map(|r| String::from_utf8_lossy(&r).into_owned());
        Error::DeviceFailed(reason.unwrap_or_else(|_| "no reason given".into()))
    }

    fn result(&mut self, timeout: Duration) -> Result<()> {
        let got = self.read(4, timeout, "SUCC")?;
        if got == b"SUCC" { Ok(()) } else { Err(self.failure(&got)) }
    }

    /// A 5-byte stage-2 token (`READY`, `START`, `FINSH`); `FAIL` or `ERROR` in its place is the device's failure.
    fn expect_token(&mut self, token: &[u8], timeout: Duration) -> Result<()> {
        let mut got = self.read(4, timeout, &show(token))?;
        if got == b"FAIL" {
            return Err(self.failure(&got));
        }
        got.extend(self.read(1, timeout, &show(token))?);
        if got == b"ERROR" {
            // Programming failed; the FAIL result with the reason follows.
            self.result(timeout)?;
        }
        if got != token {
            return Err(Error::Protocol(format!("expected {}, got {}", show(token), show(&got))));
        }
        Ok(())
    }

    /// ROM and stage-1 command: length byte, name, `ACK`.
    fn command(&mut self, name: &str) -> Result<()> {
        self.send(&[u8::try_from(name.len()).expect("short command name")])?;
        self.send(name.as_bytes())?;
        self.expect(b"ACK", T_REPLY)
    }

    /// Stage-2 command line: length byte and text, no `ACK`.
    fn stage2_command(&mut self, line: &str) -> Result<()> {
        assert!(line.len() <= MAX_LINE, "stage-2 line too long: {line}");
        self.send(&[u8::try_from(line.len()).expect("checked above")])?;
        self.send(line.as_bytes())
    }

    /// `HELLO` about every 10 ms until the ROM answers `HI`, then `GO`.
    fn handshake(&mut self) -> Result<()> {
        let deadline = Instant::now() + T_HANDSHAKE;
        let mut seen_h = false;
        while Instant::now() < deadline {
            match self.pipe.send(b"HELLO", Duration::from_secs(1)) {
                Ok(()) | Err(Error::Timeout(_)) => {}
                Err(e) => return Err(e),
            }
            let mut got = Vec::new();
            self.pipe.receive(&mut got, Duration::from_millis(500))?;
            for b in got {
                if seen_h && b == b'I' {
                    return self.send(b"GO");
                }
                seen_h = b == b'H';
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        Err(Error::Timeout("HI from the ROM".into()))
    }

    fn rom_info(&mut self) -> Result<()> {
        self.command("INFO")?;
        if self.read(1, T_REPLY, "INFO length")? != [4] {
            return Err(Error::Protocol("unexpected INFO length".into()));
        }
        self.read(4, T_REPLY, "INFO")?;
        self.result(T_REPLY)
    }

    fn rom_id(&mut self) -> Result<String> {
        self.command("ID")?;
        let n = self.read(1, T_REPLY, "ID length")?[0];
        let name = self.read(n.into(), T_REPLY, "ID")?;
        self.result(T_REPLY)?;
        Ok(String::from_utf8_lossy(&name).trim_end_matches('\0').to_owned())
    }

    fn start_stage1(&mut self, loader: &Container) -> Result<()> {
        self.command("START")?;
        self.send(&[1, 0, 0, 0, 12, 0, 0, 0])?;
        self.expect(b"HEAD", T_REPLY)?;
        self.send(&loader.start_info())?;
        self.expect(b"BODY", T_REPLY)?;
        self.send(loader.stage1())?;
        self.result(T_REPLY)?;

        self.command("BOOT")?;
        // bootx ignores BOOT's result; stage 1 announces itself with SPL either way.
        match self.result(T_REPLY) {
            Ok(()) | Err(Error::DeviceFailed(_) | Error::Protocol(_) | Error::Timeout(_)) => {}
            Err(e) => return Err(e),
        }
        self.wait_for(b"SPL", T_REPLY)?;
        self.send(b"ACK")?;

        self.command("GET_VERSION")?;
        if self.read(1, T_REPLY, "GET_VERSION length")? != [4] {
            return Err(Error::Protocol("unexpected GET_VERSION length".into()));
        }
        self.read(4, T_REPLY, "GET_VERSION")?;
        self.result(T_REPLY)?;

        // The UART baud rate; irrelevant over USB, but stage 1 expects the exchange.
        self.command("SPL_CONFIG")?;
        self.send(&[16])?;
        let mut config = [0u8; 16];
        config[..4].copy_from_slice(&SPL_CONFIG_BAUD.to_le_bytes());
        self.send(&config)?;
        self.wait_for(b"CONFIG", T_REPLY)?;
        self.send(b"OK")?;
        self.wait_for(b"DONE", T_REPLY)?;
        self.result(T_REPLY)
    }

    fn download_stage2(&mut self, loader: &Container) -> Result<()> {
        self.command("DOWNLOAD_STAGE2")?;
        let mut header = Vec::with_capacity(16);
        for w in [loader.stage2_load(), loader.stage2_len(), loader.stage2_sum(), STAGE2_CHUNK] {
            header.extend_from_slice(&w.to_le_bytes());
        }
        self.send(&header)?;
        for chunk in loader.stage2().chunks(STAGE2_CHUNK as usize) {
            self.expect(b"GOON", T_REPLY)?;
            self.send(chunk)?;
        }
        self.result(T_REPLY)
    }
}

impl<P: Pipe> Transport for XLoader<P> {
    fn flash_size(&self) -> u32 {
        FLASH_SIZE
    }

    fn dump(&mut self, offset: u32, buf: &mut [u8]) -> Result<()> {
        let range = span(offset, buf.len())?;
        flashmap::check_in_flash(&range, FLASH_SIZE)?;
        if buf.is_empty() {
            return Ok(());
        }
        self.stage2_command(&format!("dump {offset} {} {BLOCK}", buf.len()))?;
        self.expect_token(b"READY", T_REPLY)?;
        let mut crc = crc32fast::Hasher::new();
        for block in buf.chunks_mut(BLOCK) {
            self.expect_token(b"START", T_REPLY)?;
            self.read_into(block, T_REPLY)?;
            self.expect_token(b"FINSH", T_REPLY)?;
            crc.update(block);
        }
        self.send(&crc.finalize().to_le_bytes())?;
        self.result(T_REPLY)
    }

    fn download(&mut self, offset: u32, data: &[u8]) -> Result<()> {
        let range = span(offset, data.len())?;
        flashmap::check_in_flash(&range, FLASH_SIZE)?;
        flashmap::check_aligned(&range)?;
        if data.is_empty() {
            return Ok(());
        }
        self.stage2_command(&format!("download {offset} {} {BLOCK}", data.len()))?;
        self.expect_token(b"READY", T_ERASE)?;
        let mut crc = crc32fast::Hasher::new();
        for block in data.chunks(BLOCK) {
            self.expect_token(b"START", T_REPLY)?;
            self.send(block)?;
            self.expect_token(b"FINSH", T_REPLY)?;
            crc.update(block);
        }
        self.send(&crc.finalize().to_le_bytes())?;
        self.result(T_REPLY)?;
        self.boot_mode_cleared = true;
        Ok(())
    }
}

fn span(offset: u32, len: usize) -> Result<std::ops::Range<u32>> {
    let end = u32::try_from(len).ok().and_then(|len| offset.checked_add(len));
    end.map(|end| offset..end).ok_or(Error::OutOfFlash { range: offset..u32::MAX, size: FLASH_SIZE })
}

/// Bytes for error messages: printable ASCII as text, the rest as hex, long data cut.
fn show(data: &[u8]) -> String {
    const LIMIT: usize = 32;
    let cut = &data[..data.len().min(LIMIT)];
    let text = if cut.iter().all(u8::is_ascii_graphic) {
        String::from_utf8_lossy(cut).into_owned()
    } else {
        cut.iter().map(|b| format!("{b:02x}")).collect::<Vec<_>>().join(" ")
    };
    if data.is_empty() {
        "nothing".into()
    } else if data.len() > LIMIT {
        format!("{text} … ({} bytes)", data.len())
    } else {
        text
    }
}

/// The X-Loader over USB, through `nusb`.
pub struct UsbPipe {
    out: nusb::Endpoint<Bulk, Out>,
    inp: nusb::Endpoint<Bulk, In>,
}

impl UsbPipe {
    /// IN transfer size: a multiple of every packet size, and more than one stage-2 block.
    const RX_LEN: usize = 0x8000;

    /// Opens the first connected X-Loader and claims its interface.
    pub fn open() -> Result<Self> {
        let usb = |e: nusb::Error| Error::Usb(e.to_string());
        let info = nusb::list_devices()
            .wait()
            .map_err(usb)?
            .find(|d| d.vendor_id() == VID && d.product_id() == PID)
            .ok_or(Error::NoLoader)?;
        let device = info.open().wait().map_err(|e| match e.kind() {
            nusb::ErrorKind::PermissionDenied => Error::UsbPermission(format!("{VID:04x}:{PID:04x}")),
            _ => usb(e),
        })?;
        let interface = device.claim_interface(0).wait().map_err(usb)?;
        let desc = interface.descriptor().ok_or_else(|| Error::Usb("the loader has no interface 0".into()))?;
        let bulk = |dir_in: bool| {
            desc.endpoints()
                .find(|ep| ep.transfer_type() == TransferType::Bulk && (ep.address() & 0x80 != 0) == dir_in)
                .map(|ep| ep.address())
                .ok_or_else(|| Error::Usb("the loader has no bulk endpoints".into()))
        };
        let (out_addr, in_addr) = (bulk(false)?, bulk(true)?);
        Ok(Self {
            out: interface.endpoint::<Bulk, Out>(out_addr).map_err(usb)?,
            inp: interface.endpoint::<Bulk, In>(in_addr).map_err(usb)?,
        })
    }
}

impl Pipe for UsbPipe {
    fn send(&mut self, data: &[u8], timeout: Duration) -> Result<()> {
        let done = self.out.transfer_blocking(Buffer::from(data), timeout);
        match done.status {
            Ok(()) if done.actual_len == data.len() => Ok(()),
            Ok(()) => Err(Error::Usb(format!("short write: {} of {} bytes", done.actual_len, data.len()))),
            Err(TransferError::Cancelled) => Err(Error::Timeout("the loader to take data".into())),
            Err(e) => Err(Error::Usb(e.to_string())),
        }
    }

    fn receive(&mut self, into: &mut Vec<u8>, timeout: Duration) -> Result<()> {
        let done = self.inp.transfer_blocking(Buffer::new(Self::RX_LEN), timeout);
        into.extend_from_slice(&done.buffer[..done.actual_len.min(done.buffer.len())]);
        match done.status {
            Ok(()) | Err(TransferError::Cancelled) => Ok(()),
            Err(e) => Err(Error::Usb(e.to_string())),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stage;

    /// The ROM, stage 1 and stage 2 as documented, message by message (every host `send` is one transfer).
    /// Programming can only clear bits, as on NOR flash.
    struct FakeDevice {
        chip: &'static str,
        loader: Container,
        flash: Vec<u8>,
        fail_unlock: bool,
        out: Vec<u8>,
        state: State,
        stage1_running: bool,
        stage2: Vec<u8>,
        lines: Vec<String>,
    }

    enum State {
        Hello,
        Go,
        CmdLen,
        Cmd(usize),
        StartHeader,
        StartInfo,
        Stage1,
        SplAck,
        SplLen,
        SplBody,
        ConfigOk,
        Stage2Header,
        Stage2Chunk { len: usize, sum: u32 },
        Stage2Ack,
        LineLen,
        Line(usize),
        DumpCrc(u32),
        Program { pos: usize, end: usize, crc: crc32fast::Hasher },
        ProgramCrc(u32),
        Reset,
    }

    impl FakeDevice {
        fn new(flash: Vec<u8>) -> Self {
            Self {
                chip: "Sagitta",
                loader: stage::synthetic(),
                flash,
                fail_unlock: false,
                out: Vec::new(),
                state: State::Hello,
                stage1_running: false,
                stage2: Vec::new(),
                lines: Vec::new(),
            }
        }

        fn ok(&mut self, payload: &[u8]) {
            self.out.extend_from_slice(b"ACK");
            self.out.extend_from_slice(payload);
            self.out.extend_from_slice(b"SUCC");
        }

        fn fail(&mut self, reason: &[u8]) {
            self.out.extend_from_slice(b"FAIL");
            self.out.push(u8::try_from(reason.len()).unwrap());
            self.out.extend_from_slice(reason);
        }

        fn handle(&mut self, msg: &[u8]) -> State {
            match std::mem::replace(&mut self.state, State::Reset) {
                State::Hello if msg == b"HELLO" => {
                    self.out.extend_from_slice(b"\x00junkHI");
                    State::Go
                }
                State::Hello => State::Hello,
                State::Go if msg == b"GO" => State::CmdLen,
                State::CmdLen => State::Cmd(msg[0].into()),
                State::Cmd(n) => {
                    assert_eq!(msg.len(), n);
                    self.command(std::str::from_utf8(msg).unwrap())
                }
                State::StartHeader => {
                    assert_eq!(msg, [1, 0, 0, 0, 12, 0, 0, 0]);
                    self.out.extend_from_slice(b"HEAD");
                    State::StartInfo
                }
                State::StartInfo => {
                    assert_eq!(msg, self.loader.start_info());
                    self.out.extend_from_slice(b"BODY");
                    State::Stage1
                }
                State::Stage1 => {
                    assert_eq!(msg, self.loader.stage1());
                    self.out.extend_from_slice(b"SUCC");
                    State::CmdLen
                }
                State::SplAck if msg == b"ACK" => {
                    self.stage1_running = true;
                    State::CmdLen
                }
                State::SplLen if msg == [16] => State::SplBody,
                State::SplBody if msg.len() == 16 => {
                    self.out.extend_from_slice(b"CONFIG");
                    State::ConfigOk
                }
                State::ConfigOk if msg == b"OK" => {
                    self.out.extend_from_slice(b"DONESUCC");
                    State::CmdLen
                }
                State::Stage2Header => {
                    let w = |i: usize| u32::from_le_bytes(msg[i * 4..i * 4 + 4].try_into().unwrap());
                    assert_eq!((w(0), w(3)), (self.loader.stage2_load(), 0x10000));
                    self.out.extend_from_slice(b"GOON");
                    State::Stage2Chunk { len: w(1) as usize, sum: w(2) }
                }
                State::Stage2Chunk { len, sum } => {
                    self.stage2.extend_from_slice(msg);
                    if self.stage2.len() < len {
                        self.out.extend_from_slice(b"GOON");
                        return State::Stage2Chunk { len, sum };
                    }
                    assert_eq!(stage::byte_sum(&self.stage2), sum);
                    self.out.extend_from_slice(b"SUCCBOOT");
                    State::Stage2Ack
                }
                State::Stage2Ack if msg == b"ACK" => State::LineLen,
                State::LineLen => State::Line(msg[0].into()),
                State::Line(n) => {
                    assert_eq!(msg.len(), n);
                    self.line(std::str::from_utf8(msg).unwrap())
                }
                State::DumpCrc(crc) => {
                    if msg == crc.to_le_bytes() {
                        self.out.extend_from_slice(b"SUCC");
                    } else {
                        self.fail(b"data crc failed!");
                    }
                    State::LineLen
                }
                State::Program { pos, end, mut crc } => {
                    assert_eq!(msg.len(), (end - pos).min(BLOCK));
                    for (f, b) in self.flash[pos..].iter_mut().zip(msg) {
                        *f &= b;
                    }
                    crc.update(msg);
                    self.out.extend_from_slice(b"FINSH");
                    let pos = pos + msg.len();
                    if pos == end {
                        return State::ProgramCrc(crc.finalize());
                    }
                    self.out.extend_from_slice(b"START");
                    State::Program { pos, end, crc }
                }
                State::ProgramCrc(crc) => {
                    if msg == crc.to_le_bytes() {
                        self.out.extend_from_slice(b"SUCC");
                    } else {
                        self.fail(b"check crc failed");
                    }
                    State::LineLen
                }
                State::Reset => State::Reset,
                _ => panic!("unexpected message {}", show(msg)),
            }
        }

        fn command(&mut self, name: &str) -> State {
            match (self.stage1_running, name) {
                (false, "INFO") => self.ok(&[4, 1, 2, 3, 4]),
                (false, "ID") => {
                    let mut id = vec![u8::try_from(self.chip.len() + 1).unwrap()];
                    id.extend_from_slice(self.chip.as_bytes());
                    id.push(0);
                    self.ok(&id);
                }
                (false, "START") => {
                    self.out.extend_from_slice(b"ACK");
                    return State::StartHeader;
                }
                (false, "BOOT") => {
                    self.ok(b"");
                    self.out.extend_from_slice(b"SPL");
                    return State::SplAck;
                }
                (true, "GET_VERSION") => self.ok(&[4, 0, 1, 0, 0]),
                (true, "SPL_CONFIG") => {
                    self.out.extend_from_slice(b"ACK");
                    return State::SplLen;
                }
                (true, "DOWNLOAD_STAGE2") => {
                    self.out.extend_from_slice(b"ACK");
                    return State::Stage2Header;
                }
                _ => panic!("unexpected command {name}"),
            }
            State::CmdLen
        }

        fn line(&mut self, line: &str) -> State {
            self.lines.push(line.to_owned());
            let args: Vec<&str> = line.split(' ').collect();
            let num = |i: usize| args[i].parse::<usize>().unwrap();
            match args[0] {
                "dump" => {
                    let (off, len, each) = (num(1), num(2), num(3));
                    self.out.extend_from_slice(b"READY");
                    let mut crc = crc32fast::Hasher::new();
                    for block in self.flash[off..off + len].chunks(each) {
                        self.out.extend_from_slice(b"START");
                        self.out.extend_from_slice(block);
                        self.out.extend_from_slice(b"FINSH");
                        crc.update(block);
                    }
                    State::DumpCrc(crc.finalize())
                }
                "download" => {
                    let (off, len) = (num(1), num(2));
                    if self.fail_unlock {
                        self.fail(b"unlock write protect error!");
                        return State::LineLen;
                    }
                    let erase = off / 0x1000 * 0x1000..(off + len).div_ceil(0x1000) * 0x1000;
                    self.flash[erase].fill(0xFF);
                    self.out.extend_from_slice(b"READYSTART");
                    State::Program { pos: off, end: off + len, crc: crc32fast::Hasher::new() }
                }
                "reboot" => State::Reset,
                _ => panic!("unknown stage-2 command {line}"),
            }
        }
    }

    impl Pipe for &mut FakeDevice {
        fn send(&mut self, data: &[u8], _: Duration) -> Result<()> {
            self.state = self.handle(data);
            Ok(())
        }

        fn receive(&mut self, into: &mut Vec<u8>, _: Duration) -> Result<()> {
            into.append(&mut self.out);
            Ok(())
        }
    }

    fn flash() -> Vec<u8> {
        (0..FLASH_SIZE).map(|i| u8::try_from((i * 13 + i / 4096) % 256).unwrap()).collect()
    }

    #[test]
    fn session_dumps_and_downloads() {
        let mut dev = FakeDevice::new(flash());
        let loader = dev.loader.clone();
        let mut x = XLoader::start(&mut dev, &loader).unwrap();

        let mut all = vec![0; FLASH_SIZE as usize];
        x.dump(0, &mut all).unwrap();
        assert_eq!(all, flash());

        let mut short = [0u8; 0x123];
        x.dump(0x7_0001, &mut short).unwrap();
        assert_eq!(short, flash()[0x7_0001..0x7_0124]);

        assert!(!x.boot_mode_cleared());
        let pattern: Vec<u8> = (0..0x3000u32).map(|i| u8::try_from(i % 256).unwrap()).collect();
        x.download(0xD0000, &pattern).unwrap();
        assert!(x.boot_mode_cleared());
        x.reboot().unwrap();

        let mut want = flash();
        want[0xD0000..0xD3000].copy_from_slice(&pattern);
        assert_eq!(dev.flash, want);
        assert_eq!(dev.stage2, loader.stage2());
        assert_eq!(dev.lines, ["dump 0 1048576 8192", "dump 458753 291 8192", "download 851968 12288 8192", "reboot"]);
    }

    #[test]
    fn device_failure_reason_is_reported() {
        let mut dev = FakeDevice::new(flash());
        dev.fail_unlock = true;
        let loader = dev.loader.clone();
        let mut x = XLoader::start(&mut dev, &loader).unwrap();
        let err = x.download(0xD0000, &[0; 0x1000]).unwrap_err();
        assert!(matches!(&err, Error::DeviceFailed(r) if r == "unlock write protect error!"), "{err}");
        assert!(!x.boot_mode_cleared());
        assert_eq!(dev.flash, flash());
    }

    #[test]
    fn refuses_other_chips_before_uploading() {
        let mut dev = FakeDevice::new(flash());
        dev.chip = "Lynx";
        let loader = dev.loader.clone();
        assert!(matches!(XLoader::start(&mut dev, &loader), Err(Error::Protocol(_))));
        assert!(!dev.stage1_running);
    }

    #[test]
    fn rejects_unaligned_download_and_reads_past_the_end() {
        let mut dev = FakeDevice::new(flash());
        let loader = dev.loader.clone();
        let mut x = XLoader::start(&mut dev, &loader).unwrap();
        assert!(matches!(x.download(0xD0000, &[0; 0x800]), Err(Error::Unaligned(_))));
        assert!(matches!(x.dump(0xFF000, &mut [0; 0x2000]), Err(Error::OutOfFlash { .. })));
        drop(x);
        assert_eq!(dev.lines, Vec::<String>::new());
    }
}
