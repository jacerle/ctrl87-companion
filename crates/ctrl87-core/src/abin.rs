//! The vendor's `ABIN` firmware image: a 64-byte little-endian header, then the payload.
//!
//! The bootloader checks only the magic, the header CRC-32 and the payload CRC-32; there is no signature. [`parse`]
//! applies the same checks, so an image it accepts is one the bootloader boots. Field meanings follow the Ctrl87
//! research repo's `docs/firmware-image.md`.

/// The header length; the payload follows it.
pub const HEADER_LEN: usize = 0x40;
/// The header magic.
pub const MAGIC: [u8; 4] = *b"ABIN";

const OFF_HEADER_VERSION: usize = 0x04;
const OFF_BUILD_STAMP: usize = 0x08;
const OFF_PAYLOAD_LEN: usize = 0x0C;
const OFF_PAYLOAD_CRC: usize = 0x10;
const OFF_ENTRY: usize = 0x14;
const OFF_COPY_OFFSET: usize = 0x18;
const OFF_COPY_LEN: usize = 0x1C;
const OFF_LOAD_ADDR: usize = 0x20;
const OFF_BOOT_VER: usize = 0x24;
const OFF_BANK_OFFSET: usize = 0x38;
const OFF_HEADER_CRC: usize = 0x3C;

/// Why the bootloader would refuse an image. Checked in this order; the first failure wins.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AbinError {
    /// Fewer than [`HEADER_LEN`] bytes.
    #[error("shorter than the 64-byte header")]
    TooShort,
    /// The first four bytes are not `ABIN`.
    #[error("magic is not ABIN")]
    BadMagic,
    /// The CRC-32 of header bytes `0x00..0x3C` does not match the word at `0x3C`.
    #[error("header CRC-32 mismatch")]
    HeaderCrc,
    /// The header's payload length runs past the end of the data.
    #[error("payload length {payload_len:#x} runs past the end ({available:#x} bytes after the header)")]
    Truncated {
        /// The payload length from the header.
        payload_len: u32,
        /// Bytes present after the header.
        available: usize,
    },
    /// The CRC-32 of the payload does not match the header.
    #[error("payload CRC-32 mismatch")]
    PayloadCrc,
}

/// A validated `ABIN` header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Header {
    /// Header format version (`1` in every known image).
    pub header_version: u32,
    /// Probably the Unix build time.
    pub build_stamp: u32,
    /// Payload length in bytes.
    pub payload_len: u32,
    /// CRC-32 (IEEE) of the payload.
    pub payload_crc: u32,
    /// The reset handler the bootloader jumps to.
    pub entry: u32,
    /// Offset from the bank start of the bytes the bootloader copies into SRAM.
    pub copy_offset: u32,
    /// Number of bytes the bootloader copies into SRAM.
    pub copy_len: u32,
    /// SRAM address of the copy, header included.
    pub load_addr: u32,
    /// `bin_boot_ver`: the bootloader boots the valid bank with the higher value, bank A on a tie.
    pub boot_ver: u32,
    /// The bank's flash offset, written by the bootloader into its SRAM copy (zero in update files).
    pub bank_offset: u32,
}

impl Header {
    /// The whole image's length: header plus payload. Trailing bytes after it (flash padding) are not part of it.
    #[must_use]
    pub fn image_len(&self) -> usize {
        HEADER_LEN + self.payload_len as usize
    }
}

/// Validates `img` the way the bootloader does and returns its header. `img` may be longer than the image (a whole
/// bank cut from a flash dump); only the header and `payload_len` bytes after it are checked.
pub fn parse(img: &[u8]) -> Result<Header, AbinError> {
    if img.len() < HEADER_LEN {
        return Err(AbinError::TooShort);
    }
    if img[..4] != MAGIC {
        return Err(AbinError::BadMagic);
    }
    if crc32fast::hash(&img[..OFF_HEADER_CRC]) != word(img, OFF_HEADER_CRC) {
        return Err(AbinError::HeaderCrc);
    }
    let payload_len = word(img, OFF_PAYLOAD_LEN);
    let available = img.len() - HEADER_LEN;
    let Some(payload) = img[HEADER_LEN..].get(..payload_len as usize) else {
        return Err(AbinError::Truncated { payload_len, available });
    };
    if crc32fast::hash(payload) != word(img, OFF_PAYLOAD_CRC) {
        return Err(AbinError::PayloadCrc);
    }
    Ok(Header {
        header_version: word(img, OFF_HEADER_VERSION),
        build_stamp: word(img, OFF_BUILD_STAMP),
        payload_len,
        payload_crc: word(img, OFF_PAYLOAD_CRC),
        entry: word(img, OFF_ENTRY),
        copy_offset: word(img, OFF_COPY_OFFSET),
        copy_len: word(img, OFF_COPY_LEN),
        load_addr: word(img, OFF_LOAD_ADDR),
        boot_ver: word(img, OFF_BOOT_VER),
        bank_offset: word(img, OFF_BANK_OFFSET),
    })
}

/// Sets `bin_boot_ver` and reseals the header. The vendor's own update path does the same when it stores an image in
/// the inactive bank.
///
/// # Panics
/// If `img` is shorter than the header plus the header's payload length.
pub fn set_boot_ver(img: &mut [u8], boot_ver: u32) {
    img[OFF_BOOT_VER..OFF_BOOT_VER + 4].copy_from_slice(&boot_ver.to_le_bytes());
    seal(img);
}

/// Recomputes the payload CRC, then the header CRC, in place.
///
/// # Panics
/// If `img` is shorter than the header plus the header's payload length.
pub fn seal(img: &mut [u8]) {
    let payload_len = word(img, OFF_PAYLOAD_LEN) as usize;
    let payload_crc = crc32fast::hash(&img[HEADER_LEN..HEADER_LEN + payload_len]);
    img[OFF_PAYLOAD_CRC..OFF_PAYLOAD_CRC + 4].copy_from_slice(&payload_crc.to_le_bytes());
    let header_crc = crc32fast::hash(&img[..OFF_HEADER_CRC]);
    img[OFF_HEADER_CRC..OFF_HEADER_CRC + 4].copy_from_slice(&header_crc.to_le_bytes());
}

fn word(buf: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([buf[off], buf[off + 1], buf[off + 2], buf[off + 3]])
}

/// A sealed image with a patterned payload, for tests.
#[cfg(test)]
pub(crate) fn synthetic(payload_len: u32, boot_ver: u32) -> Vec<u8> {
    let mut img = vec![0u8; HEADER_LEN + payload_len as usize];
    img[..4].copy_from_slice(&MAGIC);
    let mut put = |off: usize, v: u32| img[off..off + 4].copy_from_slice(&v.to_le_bytes());
    put(OFF_HEADER_VERSION, 1);
    put(OFF_PAYLOAD_LEN, payload_len);
    put(OFF_ENTRY, 0x1000_2180);
    put(OFF_LOAD_ADDR, 0x1000_2000);
    put(OFF_BOOT_VER, boot_ver);
    for (i, b) in img[HEADER_LEN..].iter_mut().enumerate() {
        *b = u8::try_from((i * 7 + 3) % 256).unwrap();
    }
    seal(&mut img);
    img
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_sealed_image_and_reads_fields() {
        let img = synthetic(0x1234, 7);
        let h = parse(&img).unwrap();
        assert_eq!(h.payload_len, 0x1234);
        assert_eq!(h.boot_ver, 7);
        assert_eq!(h.entry, 0x1000_2180);
        assert_eq!(h.image_len(), img.len());
    }

    #[test]
    fn ignores_padding_after_the_image() {
        let mut img = synthetic(0x100, 1);
        img.resize(0x1000, 0xFF);
        assert_eq!(parse(&img).unwrap().image_len(), HEADER_LEN + 0x100);
    }

    #[test]
    fn rejects_like_the_bootloader() {
        let good = synthetic(0x100, 1);
        assert_eq!(parse(&good[..0x3F]), Err(AbinError::TooShort));

        let mut bad = good.clone();
        bad[0] = b'X';
        assert_eq!(parse(&bad), Err(AbinError::BadMagic));

        let mut bad = good.clone();
        bad[OFF_BOOT_VER] ^= 1;
        assert_eq!(parse(&bad), Err(AbinError::HeaderCrc));

        let mut bad = good.clone();
        bad[HEADER_LEN + 5] ^= 0xFF;
        assert_eq!(parse(&bad), Err(AbinError::PayloadCrc));

        assert_eq!(
            parse(&good[..HEADER_LEN + 0xFF]),
            Err(AbinError::Truncated { payload_len: 0x100, available: 0xFF })
        );
    }
}
