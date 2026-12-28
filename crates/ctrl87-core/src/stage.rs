//! The two-stage RAM loader the X-Loader runs to read and write flash, packed in a `toob` container.
//!
//! The only known loader is NationalChip's, embedded in their public flash tool `bootx` v1.13.9. It has no
//! redistribution grant, so it is never shipped: [`NationalChipDownload`] fetches `bootx` from NationalChip and
//! extracts it, [`BootxZip`] extracts it from a copy the user provides. Both pin it by SHA-256 and cache it.
//! A future open-source loader is one more [`StageSource`].

use std::fmt::Write as _;
use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::{Error, Result};

/// The container magic (`0x626F6F74` little-endian).
pub const MAGIC: [u8; 4] = *b"toob";
const HEADER_LEN: usize = 32;

/// NationalChip's `bootx` v1.13.9.
pub const BOOTX_URL: &str =
    "http://yun.nationalchip.com:10081/v2/delivery/data/a4362858e3184d6fa48f303a1262de74/bootx_v1.13.9.zip";
/// SHA-256 of the `bootx` zip. The URL is plain HTTP; this pin is the integrity check.
pub const BOOTX_ZIP_SHA256: &str = "f7343264fbb5406f9e54a88c43f62c52efc64ddbbb48720e8ffd100bd5a54ca9";
const BOOTX_EXE: &str = "bootx_v1.13.9/bootx.exe";
/// SHA-256 of NationalChip's Sagitta loader container, as embedded in `bootx.exe`.
pub const NATIONALCHIP_LOADER_SHA256: &str = "f3ba1845cd21fcb6f881fd41c6f745bdfa60646c38116af5df365146d5fd7fde";
const CACHE_FILE: &str = "sagitta_boot.bin";
const DOWNLOAD_LIMIT: u64 = 256 << 20;

/// A checked loader container: a 32-byte header, stage 1, stage 2.
#[derive(Clone, PartialEq, Eq)]
pub struct Container {
    bytes: Vec<u8>,
}

impl std::fmt::Debug for Container {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Container").field("len", &self.bytes.len()).field("sha256", &self.sha256()).finish()
    }
}

impl Container {
    /// Checks the magic, the lengths, stage 1's CRC-32 and stage 2's byte sum.
    pub fn parse(bytes: Vec<u8>) -> Result<Self> {
        let bad = |why: &str| Err(Error::StageLoader(format!("not a loader container: {why}")));
        if bytes.len() < HEADER_LEN || bytes[..4] != MAGIC {
            return bad("no toob header");
        }
        let c = Self { bytes };
        if HEADER_LEN + c.stage1_len() as usize + c.stage2_len() as usize != c.bytes.len() {
            return bad("lengths do not match the header");
        }
        if crc32fast::hash(c.stage1()) != c.word(0x18) {
            return bad("stage-1 CRC-32 mismatch");
        }
        if byte_sum(c.stage2()) != c.word(0x1C) {
            return bad("stage-2 byte sum mismatch");
        }
        Ok(c)
    }

    fn word(&self, off: usize) -> u32 {
        u32::from_le_bytes([self.bytes[off], self.bytes[off + 1], self.bytes[off + 2], self.bytes[off + 3]])
    }

    /// Stage 1's length.
    #[must_use]
    pub fn stage1_len(&self) -> u32 {
        self.word(0x08)
    }

    /// Stage 2's SRAM load address.
    #[must_use]
    pub fn stage2_load(&self) -> u32 {
        self.word(0x10)
    }

    /// Stage 2's length.
    #[must_use]
    pub fn stage2_len(&self) -> u32 {
        self.word(0x14)
    }

    /// Stage 2's byte sum (wrapping), which stage 1 checks.
    #[must_use]
    pub fn stage2_sum(&self) -> u32 {
        self.word(0x1C)
    }

    /// What the ROM's `START` takes: stage-1 length, load address and CRC-32.
    #[must_use]
    pub fn start_info(&self) -> [u8; 12] {
        let mut info = [0; 12];
        info[..8].copy_from_slice(&self.bytes[0x08..0x10]);
        info[8..].copy_from_slice(&self.bytes[0x18..0x1C]);
        info
    }

    /// Stage 1, which the ROM runs.
    #[must_use]
    pub fn stage1(&self) -> &[u8] {
        &self.bytes[HEADER_LEN..HEADER_LEN + self.stage1_len() as usize]
    }

    /// Stage 2, the `boot>` shell with `dump` and `download`, which stage 1 loads.
    #[must_use]
    pub fn stage2(&self) -> &[u8] {
        &self.bytes[HEADER_LEN + self.stage1_len() as usize..]
    }

    /// The whole container.
    #[must_use]
    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// The container's SHA-256, lowercase hex.
    #[must_use]
    pub fn sha256(&self) -> String {
        sha256_hex(&self.bytes)
    }
}

/// The wrapping sum of all bytes, as stage 1 computes it.
#[must_use]
pub fn byte_sum(data: &[u8]) -> u32 {
    data.iter().fold(0u32, |sum, &b| sum.wrapping_add(u32::from(b)))
}

/// Lowercase hex SHA-256 of `data`.
#[must_use]
pub fn sha256_hex(data: &[u8]) -> String {
    Sha256::digest(data).iter().fold(String::with_capacity(64), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}

/// Every self-consistent container embedded in `data` (an executable).
#[must_use]
pub fn find_containers(data: &[u8]) -> Vec<Container> {
    let mut found = Vec::new();
    for pos in 0..data.len().saturating_sub(HEADER_LEN) {
        if data[pos..pos + 4] != MAGIC {
            continue;
        }
        let word =
            |off: usize| u32::from_le_bytes(data[pos + off..pos + off + 4].try_into().expect("4 bytes")) as usize;
        let (s1, s2) = (word(0x08), word(0x14));
        if s1 == 0 || s2 == 0 || s1 >= 0x10_0000 || s2 >= 0x10_0000 {
            continue;
        }
        if let Some(bytes) = data.get(pos..pos + HEADER_LEN + s1 + s2)
            && let Ok(c) = Container::parse(bytes.to_vec())
        {
            found.push(c);
        }
    }
    found
}

/// Extracts NationalChip's loader from the `bootx_v1.13.9.zip` file, checking both pins.
pub fn extract_from_bootx_zip(zip: &[u8]) -> Result<Container> {
    if sha256_hex(zip) != BOOTX_ZIP_SHA256 {
        return Err(Error::StageLoader("this is not bootx_v1.13.9.zip (SHA-256 mismatch)".into()));
    }
    let mut archive =
        zip::ZipArchive::new(Cursor::new(zip)).map_err(|e| Error::StageLoader(format!("reading the zip: {e}")))?;
    let mut exe = Vec::new();
    archive
        .by_name(BOOTX_EXE)
        .map_err(|e| Error::StageLoader(format!("{BOOTX_EXE} in the zip: {e}")))?
        .read_to_end(&mut exe)
        .map_err(|e| Error::StageLoader(format!("unpacking {BOOTX_EXE}: {e}")))?;
    find_containers(&exe)
        .into_iter()
        .find(|c| c.sha256() == NATIONALCHIP_LOADER_SHA256)
        .ok_or_else(|| Error::StageLoader(format!("the pinned Sagitta loader is not in {BOOTX_EXE}")))
}

/// Where an extracted loader is kept, so the download happens once.
#[derive(Debug, Clone)]
pub struct Cache {
    dir: PathBuf,
}

impl Cache {
    /// A cache in `dir`.
    #[must_use]
    pub fn new(dir: PathBuf) -> Self {
        Self { dir }
    }

    /// The per-user data directory: `$XDG_DATA_HOME/ctrl87-companion` (the app's own directory inside a flatpak),
    /// `~/.local/share/ctrl87-companion`, or `%LOCALAPPDATA%\ctrl87-companion`.
    #[must_use]
    pub fn default_location() -> Option<Self> {
        let env = |key| std::env::var_os(key).filter(|v| !v.is_empty()).map(PathBuf::from);
        let base = env("XDG_DATA_HOME")
            .or_else(|| env("HOME").map(|h| h.join(".local/share")))
            .or_else(|| env("LOCALAPPDATA"))?;
        Some(Self::new(base.join("ctrl87-companion")))
    }

    fn path(&self) -> PathBuf {
        self.dir.join(CACHE_FILE)
    }

    /// The cached NationalChip loader, if present and intact.
    #[must_use]
    pub fn load(&self) -> Option<Container> {
        let c = Container::parse(std::fs::read(self.path()).ok()?).ok()?;
        (c.sha256() == NATIONALCHIP_LOADER_SHA256).then_some(c)
    }

    /// Stores a loader.
    pub fn store(&self, c: &Container) -> Result<()> {
        let io = |context: String| move |source| Error::Io { context, source };
        std::fs::create_dir_all(&self.dir).map_err(io(format!("creating {}", self.dir.display())))?;
        let path = self.path();
        std::fs::write(&path, c.as_bytes()).map_err(io(format!("writing {}", path.display())))
    }
}

/// Provides the stage loader.
pub trait StageSource {
    /// Returns the loader, fetching or extracting it if needed.
    fn load(&self) -> Result<Container>;
}

/// An already obtained loader, e.g. fetched before the keyboard is touched.
impl StageSource for Container {
    fn load(&self) -> Result<Container> {
        Ok(self.clone())
    }
}

/// NationalChip's loader: from the cache, else downloaded from NationalChip, extracted, and cached.
#[derive(Debug, Clone)]
pub struct NationalChipDownload {
    /// Where the extracted loader is kept.
    pub cache: Cache,
}

impl StageSource for NationalChipDownload {
    fn load(&self) -> Result<Container> {
        if let Some(c) = self.cache.load() {
            return Ok(c);
        }
        let failed = |e: ureq::Error| Error::StageLoader(format!("downloading {BOOTX_URL}: {e}"));
        let zip = ureq::get(BOOTX_URL)
            .call()
            .map_err(failed)?
            .body_mut()
            .with_config()
            .limit(DOWNLOAD_LIMIT)
            .read_to_vec()
            .map_err(failed)?;
        let c = extract_from_bootx_zip(&zip)?;
        self.cache.store(&c)?;
        Ok(c)
    }
}

/// NationalChip's loader, extracted from a `bootx_v1.13.9.zip` the user provides, and cached.
#[derive(Debug, Clone)]
pub struct BootxZip {
    /// The zip file.
    pub path: PathBuf,
    /// Where the extracted loader is kept.
    pub cache: Cache,
}

impl BootxZip {
    /// A source reading `path`.
    #[must_use]
    pub fn new(path: &Path, cache: Cache) -> Self {
        Self { path: path.to_owned(), cache }
    }
}

impl StageSource for BootxZip {
    fn load(&self) -> Result<Container> {
        let zip = std::fs::read(&self.path)
            .map_err(|source| Error::Io { context: format!("reading {}", self.path.display()), source })?;
        let c = extract_from_bootx_zip(&zip)?;
        self.cache.store(&c)?;
        Ok(c)
    }
}

/// A valid container with patterned stages, for tests.
#[cfg(test)]
pub(crate) fn synthetic() -> Container {
    let stage1: Vec<u8> = (0..0x2800u32).map(|i| u8::try_from(i % 251).unwrap()).collect();
    let stage2: Vec<u8> = (0..0x1_2345u32).map(|i| u8::try_from(i % 241).unwrap()).collect();
    let mut bytes = Vec::new();
    for w in [
        u32::from_le_bytes(MAGIC),
        0x8020_0100,
        0x2800,
        0x2000_0000,
        0x2000_2800,
        u32::try_from(stage2.len()).unwrap(),
        crc32fast::hash(&stage1),
        byte_sum(&stage2),
    ] {
        bytes.extend_from_slice(&w.to_le_bytes());
    }
    bytes.extend_from_slice(&stage1);
    bytes.extend_from_slice(&stage2);
    Container::parse(bytes).unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_containers_inside_other_data() {
        let c = synthetic();
        let mut exe = vec![0u8; 0x300];
        exe.extend_from_slice(b"toob junk that is not a container");
        exe.extend_from_slice(c.as_bytes());
        exe.extend_from_slice(&[0xCC; 0x100]);
        assert_eq!(find_containers(&exe), vec![c]);
    }

    #[test]
    fn rejects_corrupt_stages() {
        let good = synthetic().as_bytes().to_vec();
        let mut bad = good.clone();
        bad[HEADER_LEN + 3] ^= 1;
        assert!(Container::parse(bad).is_err(), "stage 1 CRC");
        let mut bad = good.clone();
        *bad.last_mut().unwrap() ^= 1;
        assert!(Container::parse(bad).is_err(), "stage 2 sum");
        assert!(Container::parse(good[..good.len() - 1].to_vec()).is_err(), "length");
    }

    #[test]
    fn cache_only_returns_the_pinned_loader() {
        let dir = std::env::temp_dir().join(format!("ctrl87-stage-test-{}", std::process::id()));
        let cache = Cache::new(dir.clone());
        assert!(cache.load().is_none());
        cache.store(&synthetic()).unwrap();
        assert!(cache.load().is_none(), "a valid but unpinned container is not NationalChip's");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn zip_must_be_the_pinned_bootx() {
        assert!(matches!(extract_from_bootx_zip(b"PK\x03\x04 not bootx"), Err(Error::StageLoader(_))));
    }
}
